use crate::{
    config::Limits,
    error::{DisconnectReason, Error},
    metrics::Metrics,
    protocol::SourceMetadata,
    ring::{Cursor, Read, Ring},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Streaming,
}
impl Admission {
    /// Whether `generation` is still what listeners of this mount are served from.
    fn serves(&self, generation: &Arc<Generation>) -> bool {
        !generation.cancelled.is_cancelled()
            && (self.active.as_ref().is_some_and(|(phase, active)| {
                *phase == Phase::Streaming && Arc::ptr_eq(active, generation)
            }) || self
                .silence
                .as_ref()
                .is_some_and(|silence| Arc::ptr_eq(silence, generation)))
    }
}
struct Admission {
    next: u64,
    active: Option<(Phase, Arc<Generation>)>,
    /// Generated silence that listeners hear while no source is streaming.
    silence: Option<Arc<Generation>>,
    closed: bool,
    last_disconnect_reason: Option<DisconnectReason>,
}

pub(crate) struct Mount {
    pub path: String,
    dynamic: Option<std::sync::Weak<DynamicMounts>>,
    dynamic_budget: Option<Arc<OwnedSemaphorePermit>>,
    lifecycle: Arc<crate::lifecycle::Lifecycle>,
    #[cfg(test)]
    admission_pause: Mutex<Option<AdmissionPause>>,
    admission: Mutex<Admission>,
    generations: Arc<Semaphore>,
    listeners: Arc<Semaphore>,
    limits: Limits,
    metrics: Arc<Metrics>,
    records: Mutex<BTreeMap<String, Arc<ListenerRecord>>>,
    pub(crate) bytes_ingested: Arc<AtomicU64>,
    generations_started: AtomicU64,
    listeners_accepted: AtomicU64,
    source_disconnects: crate::observability::Disconnects,
    listener_disconnects: crate::observability::Disconnects,
    pub(crate) bytes_served: Arc<AtomicU64>,
    pub(crate) history: crate::history::History,
    /// The silence this mount plays while it has no source; `None` when it plays none.
    silence_format: Mutex<Option<crate::silence::Setting>>,
    /// The format of the last source heard here, which silence copies so players hear no change.
    heard_format: Mutex<Option<crate::silence::Format>>,
}

/// Short registry operations serialize identity creation/cleanup. Streaming never holds it.
/// Every identity reserves two generation slots from the leftover validated audio budget.
pub(crate) struct DynamicMounts {
    mounts: Mutex<BTreeMap<String, Arc<Mount>>>,
    capacity: Arc<Semaphore>,
    /// Permits `capacity` was sized to; only changed by `commit`, under the `mounts` lock.
    total: AtomicUsize,
    next_generation: AtomicU64,
}
impl DynamicMounts {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            mounts: Mutex::new(BTreeMap::new()),
            capacity: Arc::new(Semaphore::new(capacity)),
            total: AtomicUsize::new(capacity),
            next_generation: AtomicU64::new(0),
        }
    }
    pub(crate) fn get(&self, path: &str) -> Result<Option<Arc<Mount>>, Error> {
        Ok(self
            .mounts
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .get(path)
            .cloned())
    }
    pub(crate) fn all(&self) -> Result<Vec<Arc<Mount>>, Error> {
        Ok(self
            .mounts
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .values()
            .cloned()
            .collect())
    }
    /// Resize the pool to `capacity` and run `publish`, as one step with respect to `claim`.
    /// Refused, with nothing changed, when a new configured path is already held by an
    /// encoder-created mount or the pool cannot shrink below what is in use.
    pub(crate) fn commit(
        &self,
        added: &[String],
        capacity: usize,
        publish: impl FnOnce(),
    ) -> Result<(), Error> {
        let mounts = self.mounts.lock().map_err(|_| Error::StateUnavailable)?;
        if added.iter().any(|path| mounts.contains_key(path)) {
            return Err(Error::Configuration(
                "mounts: a new mount path is in use by a live encoder-created mount",
            ));
        }
        let total = self.total.load(Ordering::Relaxed);
        if capacity < total {
            let shrink = total - capacity;
            if self.capacity.available_permits() < shrink
                || self.capacity.forget_permits(shrink) != shrink
            {
                return Err(Error::Configuration(
                    "mounts: the added mounts would shrink the encoder-created mount capacity below the number in use",
                ));
            }
        } else {
            self.capacity.add_permits(capacity - total);
        }
        self.total.store(capacity, Ordering::Relaxed);
        publish();
        Ok(())
    }
    pub(crate) fn claim(
        self: &Arc<Self>,
        path: &str,
        metadata: SourceMetadata,
        runtime: &crate::server::Runtime,
    ) -> Result<SourceLease, Error> {
        let mut mounts = self.mounts.lock().map_err(|_| Error::StateUnavailable)?;
        // A reload publishes under this lock, so a configured path is never also created here.
        if runtime.config.load().static_mounts.contains_key(path) {
            return Err(Error::NotFound);
        }
        if let Some(mount) = mounts.get(path) {
            return mount.claim(metadata);
        }
        let reservation = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let mut mount = Mount::new(
            path.to_owned(),
            runtime.limits.clone(),
            runtime.metrics.clone(),
            runtime.lifecycle.clone(),
        );
        mount.dynamic = Some(Arc::downgrade(self));
        mount.dynamic_budget = Some(Arc::new(reservation));
        let mount = Arc::new(mount);
        let lease = mount.claim(metadata)?;
        mounts.insert(path.to_owned(), mount);
        Ok(lease)
    }
}

pub(crate) struct Generation {
    pub id: u64,
    pub metadata: SourceMetadata,
    title: Mutex<(u64, bytes::Bytes)>,
    ring: Mutex<Ring>,
    changed: watch::Sender<()>,
    pub cancelled: CancellationToken,
    administrative: AtomicBool,
    connected_at: u64,
    start: Instant,
    bytes_received: AtomicU64,
    mount_received: Arc<AtomicU64>,
    active_since: Mutex<Option<(u64, Instant)>>,
    listeners_accepted: AtomicU64,
    codec: AtomicU8,
    audio_properties: Mutex<Option<crate::media::flac::StreamInfo>>,
    /// Generated silence, not a source. It takes no generation slot, so it never delays a real one.
    pub(crate) silent: bool,
    _reservation: Option<OwnedSemaphorePermit>,
    _dynamic_budget: Option<Arc<OwnedSemaphorePermit>>,
}

impl Mount {
    pub(crate) fn new(
        path: String,
        limits: Limits,
        metrics: Arc<Metrics>,
        lifecycle: Arc<crate::lifecycle::Lifecycle>,
    ) -> Self {
        Self {
            path,
            dynamic: None,
            dynamic_budget: None,
            lifecycle,
            #[cfg(test)]
            admission_pause: Mutex::new(None),
            admission: Mutex::new(Admission {
                next: 0,
                active: None,
                silence: None,
                closed: false,
                last_disconnect_reason: None,
            }),
            generations: Arc::new(Semaphore::new(2)),
            listeners: Arc::new(Semaphore::new(if limits.listeners_per_mount == 0 {
                limits.max_listeners
            } else {
                limits.listeners_per_mount
            })),
            limits,
            metrics,
            records: Mutex::new(BTreeMap::new()),
            bytes_ingested: Arc::new(AtomicU64::new(0)),
            generations_started: AtomicU64::new(0),
            listeners_accepted: AtomicU64::new(0),
            source_disconnects: Default::default(),
            listener_disconnects: Default::default(),
            bytes_served: Arc::new(AtomicU64::new(0)),
            history: Default::default(),
            silence_format: Mutex::new(None),
            heard_format: Mutex::new(None),
        }
    }
    fn cleanup_dynamic(&self) {
        let Some(registry) = self.dynamic.as_ref().and_then(|r| r.upgrade()) else {
            return;
        };
        // Registry -> admission -> records is also the creation/inspection lock order.
        if let Ok(mut mounts) = registry.mounts.lock()
            && let Ok(state) = self.admission.lock()
            && state.active.is_none()
            && let Ok(records) = self.records.lock()
            && records.is_empty()
            && mounts
                .get(&self.path)
                .is_some_and(|m| std::ptr::eq(m.as_ref(), self))
        {
            mounts.remove(&self.path);
        }
    }
    pub(crate) fn claim(self: &Arc<Self>, metadata: SourceMetadata) -> Result<SourceLease, Error> {
        self.lifecycle.admit()?;
        let mut state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        if state.active.is_some() {
            return Err(Error::DuplicateSource);
        }
        let reservation = self
            .generations
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let id = if let Some(registry) = &self.dynamic {
            // A scalar daemon-wide sequence prevents stale management generation
            // guards from matching a recreated identity, without retaining paths.
            registry
                .upgrade()
                .ok_or(Error::StateUnavailable)?
                .next_generation
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .map(|id| id + 1)
                .map_err(|_| Error::SequenceExhausted)?
        } else {
            state.next.checked_add(1).ok_or(Error::SequenceExhausted)?
        };
        let media = metadata.media;
        let ogg = if media.is_ogg() {
            Some(crate::media::Ogg::new()?)
        } else {
            None
        };
        let flac = if media == crate::media::Media::Flac {
            Some(crate::media::flac::Flac::new(
                self.limits.flac_initialization_bytes,
                self.limits.flac_frame_bytes,
            )?)
        } else {
            None
        };
        let generation = Arc::new(Generation {
            id,
            metadata,
            title: Mutex::new((0, crate::icy::empty_block())),
            ring: Mutex::new(
                Ring::new(self.limits.ring_bytes, self.limits.ring_entries)?.format(media),
            ),
            changed: watch::channel(()).0,
            cancelled: CancellationToken::new(),
            administrative: AtomicBool::new(false),
            connected_at: crate::management::unix_ms(),
            start: Instant::now(),
            bytes_received: AtomicU64::new(0),
            mount_received: self.bytes_ingested.clone(),
            active_since: Mutex::new(None),
            listeners_accepted: AtomicU64::new(0),
            codec: AtomicU8::new(0),
            audio_properties: Mutex::new(None),
            silent: false,
            _reservation: Some(reservation),
            _dynamic_budget: self.dynamic_budget.clone(),
        });
        #[cfg(test)]
        self.pause_admission();
        self.lifecycle.admit()?;
        state.next = id;
        state.active = Some((Phase::Connecting, generation.clone()));
        Ok(SourceLease {
            mount: self.clone(),
            generation,
            ogg,
            flac,
            started: false,
            reason: DisconnectReason::SourceDisconnected,
            start: Instant::now(),
        })
    }
    #[cfg(test)]
    pub(crate) fn listener(
        self: &Arc<Self>,
        global: &Arc<Semaphore>,
    ) -> Result<ListenerLease, Error> {
        self.listener_with_context(
            global,
            crate::client::ConnectionInfo::default(),
            Arc::new(AtomicU64::new(0)),
            false,
            &self.path,
        )
    }
    pub(crate) fn listener_with_context(
        self: &Arc<Self>,
        global: &Arc<Semaphore>,
        connection: crate::client::ConnectionInfo,
        bytes: Arc<AtomicU64>,
        icy: bool,
        requested_mount: &str,
    ) -> Result<ListenerLease, Error> {
        self.admit_listener(global, connection, bytes, icy, requested_mount, false)
    }
    /// With `silence`, a mount that has no streaming source admits the listener to its silence.
    pub(crate) fn admit_listener(
        self: &Arc<Self>,
        global: &Arc<Semaphore>,
        connection: crate::client::ConnectionInfo,
        bytes: Arc<AtomicU64>,
        icy: bool,
        requested_mount: &str,
        silence: bool,
    ) -> Result<ListenerLease, Error> {
        self.lifecycle.admit()?;
        let generation = {
            let mut state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
            if state.closed {
                return Err(Error::ShuttingDown);
            }
            match &state.active {
                Some((Phase::Streaming, generation)) if !generation.cancelled.is_cancelled() => {
                    generation.clone()
                }
                _ if silence => self.silence_locked(&mut state).ok_or(Error::NotFound)?,
                _ => return Err(Error::NotFound),
            }
        };
        let (cursor, initialization) = generation.join(self.limits.join_bytes)?;
        let global = global
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let local = self
            .listeners
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::ListenerLimitReached)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| Error::StateUnavailable)?;
        let opaque_id: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let record = Arc::new(ListenerRecord {
            id: opaque_id.clone(),
            requested_mount: requested_mount.to_owned(),
            generation: AtomicU64::new(generation.id),
            connected_at: crate::management::unix_ms(),
            start: Instant::now(),
            connection,
            bytes,
            icy: icy && generation.metadata.media.supports_icy(),
            cancelled: CancellationToken::new(),
            reason: Arc::new(AtomicU8::new(DisconnectReason::ClientDisconnected as u8)),
            route: Mutex::new(requested_mount.to_owned()),
            order: Mutex::default(),
            client: std::sync::OnceLock::new(),
        });
        #[cfg(test)]
        self.pause_admission();
        {
            // Admission -> records matches snapshot lock order. Source close and
            // replacement cannot invalidate the selected generation during commit.
            let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
            if state.closed {
                return Err(Error::ShuttingDown);
            }
            if !state.serves(&generation) {
                return Err(Error::NotFound);
            }
            let mut records = self.records.lock().map_err(|_| Error::StateUnavailable)?;
            if records.contains_key(&opaque_id) {
                return Err(Error::SequenceExhausted);
            }
            self.lifecycle.admit()?;
            self.metrics
                .listeners_connected
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| Error::SequenceExhausted)?;
            records.insert(opaque_id, record.clone());
            let client = record
                .connection
                .client_ip
                .or(record.connection.remote_address.map(|a| a.ip()));
            self.history.start(client);
            self.metrics.history.start(client);
            crate::observability::add(&self.listeners_accepted, 1);
            crate::observability::add(&generation.listeners_accepted, 1);
            if requested_mount != self.path {
                crate::observability::add(&self.metrics.fallback_listener_admissions, 1);
                tracing::info!(requested_mount, serving_mount=%self.path, generation=generation.id,
                    "fallback listener admitted");
            }
        }
        self.metrics
            .active_listeners
            .fetch_add(1, Ordering::Relaxed);
        tracing::debug!(listener_id=%record.id, requested_mount, serving_mount=%self.path, generation=generation.id, "listener admitted");
        self.metrics
            .events
            .emit("listener.connected", || ListenerConnected {
                id: &record.id,
                mount: &self.path,
                requested_mount,
                ip: record
                    .connection
                    .client_ip
                    .or(record.connection.remote_address.map(|a| a.ip())),
                user_agent: record.connection.user_agent.as_deref(),
                connected_at: record.connected_at,
            });
        Ok(ListenerLease {
            route: requested_mount.to_owned(),
            generation,
            cursor,
            initialization,
            position: Arc::new(AtomicU64::new(cursor.sequence)),
            reason: record.reason.clone(),
            record,
            owner: self.clone(),
            _global: global,
            _local: local,
            metrics: self.metrics.clone(),
            mount: self.path.clone(),
            start: Instant::now(),
        })
    }
    pub(crate) fn snapshot(&self) -> Result<crate::management::MountInfo, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        let source = match &state.active {
            Some((phase, generation)) => {
                Some(generation.snapshot(if *phase == Phase::Connecting {
                    "connecting"
                } else {
                    "streaming"
                })?)
            }
            None => None,
        };
        Ok(crate::management::MountInfo {
            path: self.path.clone(),
            dynamic: self.dynamic.is_some(),
            listener_auth: crate::listener_auth::Info::None,
            fallback: None,
            access: crate::access::Policy::default().info(),
            source_access: crate::source_access::SourcePolicy::default().info(),
            source,
            active_listeners: self
                .records
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .len(),
            listener_limit: if self.limits.listeners_per_mount == 0 {
                None
            } else {
                Some(self.limits.listeners_per_mount)
            },
            effective_listener_limit: if self.limits.listeners_per_mount == 0 {
                self.limits.max_listeners
            } else {
                self.limits.listeners_per_mount
            },
            remaining_listener_capacity: self.listeners.available_permits(),
            source_generations_started_total: self.generations_started.load(Ordering::Relaxed),
            listeners_accepted_total: self.listeners_accepted.load(Ordering::Relaxed),
            listeners_accepted_current_generation: state
                .active
                .as_ref()
                .map_or(0, |(_, g)| g.listeners_accepted.load(Ordering::Relaxed)),
            last_source_disconnect_reason: state
                .last_disconnect_reason
                .map(DisconnectReason::label),
            source_disconnects_total: self.source_disconnects.snapshot(),
            listener_disconnects_total: self.listener_disconnects.snapshot(),
            slow_consumer_disconnects_total: self.listener_disconnects.snapshot()["slow_consumer"],
            relay: None,
            bytes_ingested: self.bytes_ingested.load(Ordering::Relaxed),
            bytes_served: self.bytes_served.load(Ordering::Relaxed),
            state: if state.closed {
                "closed"
            } else if self.lifecycle.is_draining() {
                "draining"
            } else {
                "accepting"
            },
        })
    }
    pub(crate) fn source_target(&self) -> Result<Option<Arc<Generation>>, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        Ok(state.active.as_ref().map(|(_, g)| g.clone()))
    }
    pub(crate) fn disconnect_source(&self, target: &Arc<Generation>) -> Result<bool, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state
            .active
            .as_ref()
            .is_none_or(|(_, g)| !Arc::ptr_eq(g, target))
        {
            return Ok(false);
        }
        target.administrative.store(true, Ordering::Release);
        target.close();
        tracing::info!(mount=%self.path, generation=target.id, result="cancelled", disconnect_reason="administrative_disconnect", "source disconnected administratively");
        Ok(true)
    }
    pub(crate) fn listener_count(&self) -> usize {
        self.records.lock().map_or(0, |records| records.len())
    }
    /// The format of the source streaming here now.
    pub(crate) fn streaming_media(&self) -> Result<Option<crate::media::Media>, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        Ok(match &state.active {
            Some((Phase::Streaming, generation)) => Some(generation.metadata.media),
            _ => None,
        })
    }
    /// Ask every listener here to move to `target` at its next frame boundary. Returns how
    /// many were asked, and how many cannot change stream.
    pub(crate) fn order_move(&self, target: &Arc<Mount>) -> Result<(usize, usize), Error> {
        let records = self.records.lock().map_err(|_| Error::StateUnavailable)?;
        let mut stuck = 0;
        for record in records.values() {
            let mut order = record.order.lock().map_err(|_| Error::StateUnavailable)?;
            match *order {
                Order::Refused => stuck += 1,
                _ => *order = Order::To(target.clone()),
            }
        }
        let count = (records.len() - stuck, stuck);
        // Admission is never taken while records are held.
        drop(records);
        self.wake_listeners();
        Ok(count)
    }
    /// Make waiting listeners look at their routing again.
    pub(crate) fn wake_listeners(&self) {
        if let Ok(state) = self.admission.lock() {
            let active = state.active.iter().map(|(_, generation)| generation);
            for generation in active.chain(state.silence.iter()) {
                generation.changed.send_replace(());
            }
        }
    }
    /// Listeners on this mount that asked for `requested` (fallback listeners included).
    pub(crate) fn listeners_requesting(&self, requested: &str) -> usize {
        self.records.lock().map_or(0, |records| {
            records
                .values()
                .filter(|record| record.route.lock().is_ok_and(|route| *route == requested))
                .count()
        })
    }
    pub(crate) fn listener_detail(
        &self,
        id: &str,
    ) -> Result<Option<crate::management::ListenerInfo>, Error> {
        let records = self.records.lock().map_err(|_| Error::StateUnavailable)?;
        records
            .get(id)
            .map(|record| record.snapshot(&self.path))
            .transpose()
    }
    pub(crate) fn listener_page(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<crate::management::ListenerPage, Error> {
        use std::ops::Bound::{Excluded, Unbounded};
        let records = self.records.lock().map_err(|_| Error::StateUnavailable)?;
        let start = after.map_or(Unbounded, |id| Excluded(id.to_owned()));
        let mut range = records.range((start, Unbounded));
        let items: Vec<_> = range
            .by_ref()
            .take(limit)
            .map(|(_, r)| r.snapshot(&self.path))
            .collect::<Result<_, _>>()?;
        let next_after = if range.next().is_some() {
            items.last().map(|r| r.id.clone())
        } else {
            None
        };
        Ok(crate::management::ListenerPage { items, next_after })
    }
    /// Lock the serving registries in the same order as migration. An ID lookup
    /// cannot miss a session moving from a later mount to an already scanned one.
    pub(crate) fn disconnect_listener_any(
        mut mounts: Vec<Arc<Mount>>,
        id: &str,
    ) -> Result<bool, Error> {
        mounts.sort_by(|a, b| a.path.cmp(&b.path));
        let records = mounts
            .iter()
            .map(|mount| mount.records.lock().map_err(|_| Error::StateUnavailable))
            .collect::<Result<Vec<_>, _>>()?;
        for (mount, records) in mounts.iter().zip(&records) {
            if let Some(record) = records.get(id) {
                record.reason.store(
                    DisconnectReason::AdministrativeDisconnect as u8,
                    Ordering::Release,
                );
                record.cancelled.cancel();
                tracing::info!(mount=%mount.path,listener_id=%id,result="cancelled",disconnect_reason="administrative_disconnect","listener disconnected administratively");
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Cancel every listener whose address is inside `network`; returns how many.
    pub(crate) fn disconnect_listeners_from(&self, network: &crate::client::Network) -> usize {
        let Ok(records) = self.records.lock() else {
            return 0;
        };
        let mut count = 0;
        for record in records.values() {
            let ip = record
                .connection
                .client_ip
                .or(record.connection.remote_address.map(|a| a.ip()));
            if ip.is_some_and(|ip| network.contains(crate::client::canonical_ip(ip))) {
                record.reason.store(
                    DisconnectReason::AdministrativeDisconnect as u8,
                    Ordering::Release,
                );
                record.cancelled.cancel();
                count += 1;
            }
        }
        if count > 0 {
            tracing::info!(mount=%self.path,listeners=count,disconnect_reason="administrative_disconnect","listeners disconnected by address");
        }
        count
    }
    #[cfg(test)]
    pub(crate) fn disconnect_listener(&self, id: &str) -> Result<bool, Error> {
        let records = self.records.lock().map_err(|_| Error::StateUnavailable)?;
        let Some(record) = records.get(id) else {
            return Ok(false);
        };
        record.reason.store(
            DisconnectReason::AdministrativeDisconnect as u8,
            Ordering::Release,
        );
        record.cancelled.cancel();
        tracing::info!(mount=%self.path,listener_id=%id,result="cancelled",disconnect_reason="administrative_disconnect","listener disconnected administratively");
        Ok(true)
    }
    pub(crate) fn metadata(&self) -> Result<http::HeaderMap, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        match &state.active {
            Some((Phase::Streaming, generation)) if !generation.cancelled.is_cancelled() => {
                generation
                    .ring
                    .lock()
                    .map_err(|_| Error::StateUnavailable)?
                    .initialization()?;
                let mut headers = generation.metadata.headers.clone();
                headers.insert(
                    "content-type",
                    http::HeaderValue::from_static(generation.metadata.media.content_type()),
                );
                Ok(headers)
            }
            _ => Err(Error::NotFound),
        }
    }
    /// Response headers for a listener that would hear silence.
    pub(crate) fn silence_metadata(&self) -> Result<http::HeaderMap, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        let (format, _) = self.silence_plan().ok_or(Error::NotFound)?;
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "content-type",
            http::HeaderValue::from_static(format.media.content_type()),
        );
        Ok(headers)
    }
    pub(crate) fn update_title(&self, block: bytes::Bytes) -> Result<(), Error> {
        // Admission and title commit are synchronous: reconnect cannot redirect this update.
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        let Some((Phase::Streaming, generation)) = &state.active else {
            return Err(Error::NotFound);
        };
        let mut title = generation
            .title
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if title.1 != block {
            title.0 = title.0.checked_add(1).ok_or(Error::SequenceExhausted)?;
            title.1 = block;
            crate::observability::add(&self.metrics.metadata_updates, 1);
        }
        Ok(())
    }
    pub(crate) fn shutdown(&self) {
        let (generation, silence) = self
            .admission
            .lock()
            .ok()
            .map(|mut state| {
                state.closed = true;
                (
                    state
                        .active
                        .as_ref()
                        .map(|(_, generation)| generation.clone()),
                    state.silence.take(),
                )
            })
            .unwrap_or_default();
        if let Some(generation) = generation {
            generation.close();
        }
        if let Some(silence) = silence {
            silence.close();
        }
    }
}

impl Generation {
    fn received(&self, bytes: u64) {
        crate::observability::add(&self.bytes_received, bytes);
        crate::observability::add(&self.mount_received, bytes);
    }
    pub(crate) fn administratively_cancelled(&self) -> bool {
        self.administrative.load(Ordering::Acquire)
    }
    pub(crate) fn set_relay_title(
        &self,
        block: bytes::Bytes,
        metrics: &Metrics,
    ) -> Result<(), Error> {
        if self.cancelled.is_cancelled() {
            return Err(Error::ClientDisconnected);
        }
        let mut title = self.title.lock().map_err(|_| Error::StateUnavailable)?;
        if title.1 != block {
            title.0 = title.0.checked_add(1).ok_or(Error::SequenceExhausted)?;
            title.1 = block;
            crate::observability::add(&metrics.metadata_updates, 1);
        }
        Ok(())
    }

    pub(crate) fn snapshot(
        &self,
        phase: &'static str,
    ) -> Result<crate::management::SourceInfo, Error> {
        let title = self.title()?;
        let audio = *self
            .audio_properties
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        let text = std::str::from_utf8(&title.1[1..])
            .ok()
            .map(|s| s.trim_end_matches('\0'))
            .and_then(|s| s.strip_prefix("StreamTitle='"))
            .and_then(|s| s.strip_suffix("';"))
            .unwrap_or("")
            .to_owned();
        let active_since = *self
            .active_since
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        let ring = self
            .ring
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .snapshot();
        Ok(crate::management::SourceInfo {
            generation: self.id,
            connected_at: self.connected_at,
            connected_since: active_since.map(|(ms, _)| crate::observability::timestamp(ms)),
            generation_age_ms: active_since.map(|(_, start)| start.elapsed().as_millis() as u64),
            ring,
            age_ms: self.start.elapsed().as_millis() as u64,
            connection: self.metadata.connection.clone(),
            content_type: self.metadata.media.content_type(),
            format: self.metadata.media.codec(),
            codec: if self.metadata.media.is_ogg() {
                match self.codec.load(Ordering::Relaxed) {
                    1 => Some("vorbis"),
                    2 => Some("opus"),
                    3 => Some("flac"),
                    _ => None,
                }
            } else {
                Some(if self.metadata.media == crate::media::Media::Flac {
                    "flac"
                } else if self.metadata.media == crate::media::Media::Mp3 {
                    "mp3"
                } else {
                    "aac"
                })
            },
            sample_rate_hz: audio.map(|a| a.sample_rate_hz),
            channels: audio.map(|a| a.channels),
            bits_per_sample: audio.map(|a| a.bits_per_sample),
            source_metadata: self.metadata.station(),
            track: crate::management::TrackInfo {
                revision: title.0,
                title: text,
            },
            bytes_received: self.bytes_received.load(Ordering::Relaxed),
            state: if self.cancelled.is_cancelled() {
                "disconnecting"
            } else {
                phase
            },
        })
    }

    pub(crate) fn title(&self) -> Result<(u64, bytes::Bytes), Error> {
        Ok(self
            .title
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .clone())
    }

    pub(crate) fn append(&self, data: &[u8], metrics: &Arc<Metrics>) -> Result<(), Error> {
        {
            let mut ring = self.ring.lock().map_err(|_| Error::StateUnavailable)?;
            ring.append(data, metrics)?;
            self.received(data.len() as u64);
        }
        self.changed.send_replace(());
        Ok(())
    }
    pub(crate) fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
    pub(crate) fn join(&self, window: usize) -> Result<(Cursor, bytes::Bytes), Error> {
        let ring = self.ring.lock().map_err(|_| Error::StateUnavailable)?;
        Ok((ring.join(window), ring.initialization()?))
    }
    fn ogg_page(
        &self,
        page: crate::media::ogg::Page<'_>,
        metrics: &Arc<Metrics>,
    ) -> Result<(), Error> {
        let mut ring = self.ring.lock().map_err(|_| Error::StateUnavailable)?;
        let before = ring.accepted_bytes();
        let result = ring.ogg_page(page, metrics);
        self.received(ring.accepted_bytes().saturating_sub(before));
        result?;
        self.changed.send_replace(());
        Ok(())
    }
    fn flac_unit(
        &self,
        unit: crate::media::flac::Unit<'_>,
        metrics: &Arc<Metrics>,
    ) -> Result<(), Error> {
        if let crate::media::flac::Unit::Initialization(_, info) = &unit {
            *self
                .audio_properties
                .lock()
                .map_err(|_| Error::StateUnavailable)? = Some(*info);
        }
        let mut ring = self.ring.lock().map_err(|_| Error::StateUnavailable)?;
        let before = ring.accepted_bytes();
        let result = ring.flac_unit(unit, metrics);
        self.received(ring.accepted_bytes().saturating_sub(before));
        result?;
        self.changed.send_replace(());
        Ok(())
    }
    pub(crate) fn read(&self, cursor: &mut Cursor) -> Result<Read, Error> {
        Ok(self
            .ring
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .read(cursor))
    }
    pub(crate) fn lagged(&self, position: u64) -> Result<bool, Error> {
        Ok(position
            < self
                .ring
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .floor())
    }
    fn close(&self) {
        self.cancelled.cancel();
        if let Ok(mut ring) = self.ring.lock() {
            ring.close();
        }
        self.changed.send_replace(());
    }
}

/// How often the silence is topped up.
const SILENCE_TICK: std::time::Duration = std::time::Duration::from_millis(100);
/// How far ahead of real time the silence is kept.
const SILENCE_LEAD: std::time::Duration = std::time::Duration::from_millis(500);
/// How long silence plays on with nobody listening before it stops.
const SILENCE_IDLE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(300)
} else {
    std::time::Duration::from_secs(5)
};
/// How long silence plays on once a source is streaming, so listeners can move across.
/// Whoever cannot move by then (a different format, say) is disconnected.
const SILENCE_HANDOVER: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(600)
} else {
    std::time::Duration::from_secs(10)
};
/// Room for several seconds of even a high-bitrate file, so a listener can find a frame to join at.
const SILENCE_RING_BYTES: usize = 256 * 1024;
const SILENCE_RING_ENTRIES: usize = 64;

impl Mount {
    /// Set the silence this mount plays while it has no source; `None` turns it off.
    pub(crate) fn set_silence(&self, setting: Option<crate::silence::Setting>) {
        let Ok(mut current) = self.silence_format.lock() else {
            return;
        };
        let off = setting.is_none();
        *current = setting;
        drop(current);
        if off
            && let Some(silence) = self
                .admission
                .lock()
                .ok()
                .and_then(|mut state| state.silence.take())
        {
            silence.close();
        }
    }
    pub(crate) fn silence_enabled(&self) -> bool {
        self.silence_format
            .lock()
            .is_ok_and(|format| format.is_some())
    }
    /// What this mount would play right now. A configured file is used only while its format
    /// can stand in for the stream (the same kind of audio as the last source heard here); else
    /// silence in the format of that source, or in the configured one until one has been heard.
    fn silence_plan(&self) -> Option<(crate::silence::Format, Option<Arc<crate::silence::Track>>)> {
        let setting = self.silence_format.lock().ok()?.clone()?;
        let heard = self.heard_format.lock().ok().and_then(|format| *format);
        if let Some(track) = &setting.track
            && heard.is_none_or(|heard| heard.media == track.format.media)
        {
            return Some((track.format, Some(track.clone())));
        }
        Some((heard.unwrap_or(setting.format), None))
    }
    /// This mount's silence, started if it is enabled and nothing is streaming. Needs a running
    /// Tokio runtime, since silence is made as time passes.
    fn silence_locked(self: &Arc<Self>, state: &mut Admission) -> Option<Arc<Generation>> {
        if state.closed || self.lifecycle.is_draining() {
            return None;
        }
        if let Some(silence) = &state.silence
            && !silence.cancelled.is_cancelled()
        {
            // Silence made for an earlier stream is no use once another kind has been heard.
            if self
                .silence_plan()
                .is_none_or(|(format, _)| format.media == silence.metadata.media)
            {
                return Some(silence.clone());
            }
            if let Some(stale) = state.silence.take() {
                stale.close();
            }
        }
        if state
            .active
            .as_ref()
            .is_some_and(|(phase, g)| *phase == Phase::Streaming && !g.cancelled.is_cancelled())
        {
            return None;
        }
        let (format, track) = self.silence_plan()?;
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let mut generator = match track {
            Some(track) => crate::silence::Generator::looping(track),
            None => crate::silence::Generator::new(format).ok()?,
        };
        let mut clock = crate::silence::Clock::new(format);
        let ring = Ring::new(SILENCE_RING_BYTES, SILENCE_RING_ENTRIES)
            .ok()?
            .format(format.media)
            .generated();
        state.next = state.next.checked_add(1)?;
        let generation = Arc::new(Generation {
            id: state.next,
            metadata: SourceMetadata {
                media: format.media,
                ..SourceMetadata::default()
            },
            title: Mutex::new((0, crate::icy::empty_block())),
            ring: Mutex::new(ring),
            changed: watch::channel(()).0,
            cancelled: CancellationToken::new(),
            administrative: AtomicBool::new(false),
            connected_at: crate::management::unix_ms(),
            start: Instant::now(),
            bytes_received: AtomicU64::new(0),
            mount_received: Arc::new(AtomicU64::new(0)),
            active_since: Mutex::new(None),
            listeners_accepted: AtomicU64::new(0),
            codec: AtomicU8::new(0),
            audio_properties: Mutex::new(None),
            silent: true,
            _reservation: None,
            _dynamic_budget: None,
        });
        // Listeners may join at once, so the ring already holds audio.
        let mut buffer = Vec::new();
        top_up(&mut generator, &mut clock, &mut buffer);
        generation.append_generated(&buffer, &self.metrics).ok()?;
        state.silence = Some(generation.clone());
        tracing::info!(mount=%self.path, generation=generation.id, codec=format.media.codec(),
            sample_rate=format.rate, channels=format.channels, "silence started");
        handle.spawn(
            self.clone()
                .run_silence(generation.clone(), generator, clock),
        );
        Some(generation)
    }
    fn silence_listeners(&self, generation: u64) -> usize {
        self.records.lock().map_or(0, |records| {
            records
                .values()
                .filter(|record| record.generation.load(Ordering::Relaxed) == generation)
                .count()
        })
    }
    /// Makes the silence in real time until it is no longer needed.
    async fn run_silence(
        self: Arc<Self>,
        generation: Arc<Generation>,
        mut generator: crate::silence::Generator,
        mut clock: crate::silence::Clock,
    ) {
        let mut ticker = tokio::time::interval(SILENCE_TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut handover: Option<Instant> = None;
        let mut idle: Option<Instant> = None;
        let mut buffer = Vec::new();
        let stranded = loop {
            ticker.tick().await;
            {
                // The decision to stop and the removal happen under one lock, so a listener
                // cannot be admitted to silence that is about to go.
                let Ok(mut state) = self.admission.lock() else {
                    break 0;
                };
                let ours = state
                    .silence
                    .as_ref()
                    .is_some_and(|silence| Arc::ptr_eq(silence, &generation));
                if state.closed || !ours || generation.cancelled.is_cancelled() {
                    break self.silence_listeners(generation.id);
                }
                let listeners = self.silence_listeners(generation.id);
                let streaming = state.active.as_ref().is_some_and(|(phase, g)| {
                    *phase == Phase::Streaming && !g.cancelled.is_cancelled()
                });
                let stop = if streaming {
                    idle = None;
                    listeners == 0
                        || handover.get_or_insert_with(Instant::now).elapsed() > SILENCE_HANDOVER
                } else {
                    handover = None;
                    if listeners == 0 {
                        idle.get_or_insert_with(Instant::now).elapsed() > SILENCE_IDLE
                    } else {
                        idle = None;
                        false
                    }
                };
                if stop {
                    state.silence = None;
                    break listeners;
                }
            }
            buffer.clear();
            top_up(&mut generator, &mut clock, &mut buffer);
            if generation.append_generated(&buffer, &self.metrics).is_err() {
                break self.silence_listeners(generation.id);
            }
        };
        if let Ok(mut state) = self.admission.lock()
            && state
                .silence
                .as_ref()
                .is_some_and(|silence| Arc::ptr_eq(silence, &generation))
        {
            state.silence = None;
        }
        generation.close();
        tracing::info!(mount=%self.path, generation=generation.id, listeners_left=stranded, "silence stopped");
    }
}

/// Make the silence due since last time, and keep a little ahead.
fn top_up(
    generator: &mut crate::silence::Generator,
    clock: &mut crate::silence::Clock,
    out: &mut Vec<u8>,
) {
    let per_frame = u64::from(generator.frame_samples());
    let mut due = clock.due(SILENCE_LEAD);
    while due >= per_frame {
        generator.frame(out);
        clock.made(per_frame);
        due -= per_frame;
    }
}

impl Generation {
    /// Add generated audio. It is not counted as received from a source.
    fn append_generated(&self, data: &[u8], metrics: &Arc<Metrics>) -> Result<(), Error> {
        {
            let mut ring = self.ring.lock().map_err(|_| Error::StateUnavailable)?;
            for chunk in data.chunks(crate::config::CHUNK_BYTES) {
                ring.append(chunk, metrics)?;
            }
        }
        self.changed.send_replace(());
        Ok(())
    }
    /// The audio format of what this generation carries, read from its newest frame.
    fn latest_format(&self) -> Option<crate::silence::Format> {
        let header = self.ring.lock().ok()?.latest_header()?;
        crate::silence::Format::of_stream(self.metadata.media, &header)
    }
}

pub(crate) struct SourceLease {
    mount: Arc<Mount>,
    pub generation: Arc<Generation>,
    ogg: Option<crate::media::Ogg>,
    flac: Option<crate::media::flac::Flac>,
    started: bool,
    pub reason: DisconnectReason,
    start: Instant,
}
impl SourceLease {
    pub(crate) fn publish(
        &mut self,
        data: &[u8],
        metrics: &Arc<Metrics>,
        chunk: usize,
    ) -> Result<(), Error> {
        if let Some(flac) = &mut self.flac {
            let generation = &self.generation;
            flac.feed(data, |unit| generation.flac_unit(unit, metrics))
        } else if let Some(ogg) = &mut self.ogg {
            let generation = &self.generation;
            let result = ogg.feed(data, |page| generation.ogg_page(page, metrics));
            generation.codec.store(
                match ogg.codec() {
                    Some("vorbis") => 1,
                    Some("opus") => 2,
                    Some("flac") => 3,
                    _ => 0,
                },
                Ordering::Relaxed,
            );
            *generation
                .audio_properties
                .lock()
                .map_err(|_| Error::StateUnavailable)? = ogg.audio_properties();
            result
        } else {
            for data in data.chunks(chunk) {
                self.generation.append(data, metrics)?;
            }
            Ok(())
        }
    }
    /// A generation closed by server shutdown is a shutdown, not a source disconnect, even when
    /// the mount's cancellation is observed before the runtime token.
    pub(crate) fn note_shutdown(&mut self, runtime: &crate::server::Runtime) {
        if runtime.shutdown.is_cancelled() {
            self.reason = DisconnectReason::Shutdown;
        }
    }
    pub(crate) fn finish(&mut self) -> Result<(), Error> {
        if let Some(flac) = &mut self.flac {
            let generation = &self.generation;
            if let Err(error) = flac.finish(|unit| generation.flac_unit(unit, &self.mount.metrics))
            {
                self.reason = DisconnectReason::MalformedInput;
                return Err(error);
            }
        }
        if let Some(ogg) = &self.ogg
            && let Err(error) = ogg.finish()
        {
            self.reason = DisconnectReason::MalformedInput;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn start(&mut self) -> Result<(), Error> {
        let mut state = self
            .mount
            .admission
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        match &mut state.active {
            Some((phase, generation))
                if generation.id == self.generation.id && *phase == Phase::Connecting =>
            {
                *phase = Phase::Streaming
            }
            _ => return Err(Error::StateUnavailable),
        }
        *self
            .generation
            .active_since
            .lock()
            .map_err(|_| Error::StateUnavailable)? =
            Some((crate::management::unix_ms(), Instant::now()));
        crate::observability::add(&self.mount.generations_started, 1);
        self.started = true;
        self.mount
            .metrics
            .active_sources
            .fetch_add(1, Ordering::Relaxed);
        crate::observability::add(&self.mount.metrics.source_connections, 1);
        tracing::info!(mount=%self.mount.path,source_id=self.generation.id,content_type=self.generation.metadata.media.content_type(),codec=self.generation.metadata.media.codec(),"source admitted");
        self.mount
            .metrics
            .events
            .emit("source.connected", || SourceEvent {
                mount: &self.mount.path,
                source_id: self.generation.id,
                reason: None,
            });
        Ok(())
    }
}
impl Drop for SourceLease {
    fn drop(&mut self) {
        // Read the stream's format while the ring still holds it: silence must match it.
        let heard = if self.started {
            self.generation.latest_format()
        } else {
            None
        };
        // Close this generation only. The conditional release cannot clear a successor.
        if let Ok(mut state) = self.mount.admission.lock() {
            if self.generation.administrative.load(Ordering::Acquire) {
                self.reason = DisconnectReason::AdministrativeDisconnect;
            }
            self.generation.close();
            if state
                .active
                .as_ref()
                .is_some_and(|(_, g)| g.id == self.generation.id)
            {
                state.active = None;
                if self.started {
                    state.last_disconnect_reason = Some(self.reason);
                    if let Some(format) = heard
                        && let Ok(mut heard_format) = self.mount.heard_format.lock()
                    {
                        *heard_format = Some(format);
                    }
                    // Listeners of the lost source need somewhere to go before they next poll.
                    if self.mount.listener_count() > 0 {
                        self.mount.silence_locked(&mut state);
                    }
                }
            }
        } else {
            if self.generation.administrative.load(Ordering::Acquire) {
                self.reason = DisconnectReason::AdministrativeDisconnect;
            }
            self.generation.close();
        }
        if self.started {
            self.mount.metrics.source_closed(self.reason);
            self.mount.source_disconnects.record(self.reason);
            self.mount
                .metrics
                .events
                .emit("source.disconnected", || SourceEvent {
                    mount: &self.mount.path,
                    source_id: self.generation.id,
                    reason: Some(self.reason.label()),
                });
        }
        self.mount.cleanup_dynamic();
        tracing::info!(mount=%self.mount.path,source_id=self.generation.id,
            bytes_received=self.generation.bytes_received.load(Ordering::Relaxed),
            disconnect_reason=self.reason.label(),connection_duration_ms=self.start.elapsed().as_millis(),"source closed");
    }
}

#[derive(serde::Serialize)]
struct ListenerConnected<'a> {
    id: &'a str,
    mount: &'a str,
    requested_mount: &'a str,
    ip: Option<std::net::IpAddr>,
    user_agent: Option<&'a str>,
    connected_at: u64,
}
#[derive(serde::Serialize)]
struct ListenerMoved<'a> {
    id: &'a str,
    from: &'a str,
    mount: &'a str,
    requested_mount: &'a str,
}
#[derive(serde::Serialize)]
struct ListenerDisconnected<'a> {
    id: &'a str,
    mount: &'a str,
    duration_ms: u64,
    bytes_sent: u64,
    reason: &'static str,
}
#[derive(serde::Serialize)]
struct SourceEvent<'a> {
    mount: &'a str,
    source_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

pub(crate) struct ListenerLease {
    pub generation: Arc<Generation>,
    pub cursor: Cursor,
    pub initialization: bytes::Bytes,
    pub position: Arc<AtomicU64>,
    pub reason: Arc<AtomicU8>,
    pub(crate) record: Arc<ListenerRecord>,
    owner: Arc<Mount>,
    route: String,
    _global: OwnedSemaphorePermit,
    _local: OwnedSemaphorePermit,
    metrics: Arc<Metrics>,
    mount: String,
    start: Instant,
}
/// An administrator's request to move one listener.
#[derive(Clone, Default)]
enum Order {
    #[default]
    None,
    To(Arc<Mount>),
    /// This listener has no frame boundary to move at, and never will.
    Refused,
}
pub(crate) struct ListenerRecord {
    id: String,
    requested_mount: String,
    generation: AtomicU64,
    connected_at: u64,
    start: Instant,
    connection: crate::client::ConnectionInfo,
    bytes: Arc<AtomicU64>,
    icy: bool,
    pub(crate) cancelled: CancellationToken,
    reason: Arc<AtomicU8>,
    /// The mount whose routing applies; differs from `requested_mount` after a move.
    route: Mutex<String>,
    /// Where `/admin/moveclients` wants this listener, until it gets there.
    order: Mutex<Order>,
    /// The `client` id the authentication URL was given, if it was asked.
    client: std::sync::OnceLock<u64>,
}
impl ListenerRecord {
    pub(crate) fn set_client(&self, client: u64) {
        let _ = self.client.set(client);
    }
    pub(crate) fn start(&self) -> Instant {
        self.start
    }
}
impl ListenerLease {
    /// The mount this listener is routed as: the one asked for, unless an
    /// administrator moved it.
    pub(crate) fn requested_mount(&self) -> &str {
        &self.route
    }
    pub(crate) fn move_ordered(&self) -> bool {
        self.record
            .order
            .lock()
            .is_ok_and(|order| matches!(*order, Order::To(_)))
    }
    /// Give up a pending move and turn down later ones: no frame boundary can be found.
    pub(crate) fn refuse_moves(&self) {
        let Ok(mut order) = self.record.order.lock() else {
            return;
        };
        if let Order::To(target) = std::mem::replace(&mut *order, Order::Refused) {
            tracing::warn!(listener_id=%self.record.id, destination=%target.path, "listener could not be moved: its audio has no clean frame boundary");
        }
    }
    /// Carry out a pending move if the destination is ready. The listener then
    /// follows the destination's own routing. The order stays pending while the
    /// destination has no whole frame yet, and is dropped if it cannot be met.
    pub(crate) fn take_move(&mut self) -> bool {
        let Ok(order) = self.record.order.lock().map(|order| order.clone()) else {
            return false;
        };
        let Order::To(target) = order else {
            return false;
        };
        let moved = self.serves(&target)
            || {
                let result = self.migrate(&target, None, false);
                let waiting = matches!(result, Ok(false))
                    && matches!(target.streaming_media(), Ok(Some(media)) if media == self.generation.metadata.media);
                if waiting {
                    return false;
                }
                if !matches!(result, Ok(true)) {
                    tracing::warn!(listener_id=%self.record.id, destination=%target.path, ?result, "listener could not be moved");
                }
                matches!(result, Ok(true))
            };
        if let Ok(mut order) = self.record.order.lock() {
            *order = Order::None;
        }
        if moved {
            self.route.clone_from(&target.path);
            if let Ok(mut route) = self.record.route.lock() {
                route.clone_from(&target.path);
            }
        }
        moved
    }
    pub(crate) fn serves(&self, mount: &Arc<Mount>) -> bool {
        Arc::ptr_eq(&self.owner, mount)
    }
    /// Move to the streaming source of `target`, or with `silence` to its generated silence.
    pub(crate) fn migrate(
        &mut self,
        target: &Arc<Mount>,
        key: Option<u16>,
        silence: bool,
    ) -> Result<bool, Error> {
        target.lifecycle.admit()?;
        // Destination admission stays locked through commit, so source removal,
        // shutdown, or replacement cannot invalidate the selected generation.
        let mut state = target
            .admission
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        let generation = if silence {
            let Some(generation) = target.silence_locked(&mut state) else {
                return Ok(false);
            };
            generation
        } else {
            let Some((Phase::Streaming, generation)) = &state.active else {
                return Ok(false);
            };
            generation.clone()
        };
        if generation.cancelled.is_cancelled()
            || Arc::ptr_eq(&generation, &self.generation)
            || generation.metadata.media != self.generation.metadata.media
        {
            return Ok(false);
        }
        let cursor = {
            let ring = generation
                .ring
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            let Some(cursor) = ring.transition_join(generation.metadata.media, key) else {
                return Ok(false);
            };
            cursor
        };
        let same_mount = Arc::ptr_eq(&self.owner, target);
        let local = if same_mount {
            None
        } else {
            Some(
                target
                    .listeners
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::ListenerLimitReached)?,
            )
        };
        // All two-mount record operations use lexical path order. Admission is
        // never acquired under records; no lock spans network I/O or an await.
        if same_mount {
            let _records = target.records.lock().map_err(|_| Error::StateUnavailable)?;
            target.lifecycle.admit()?;
            if self.record.cancelled.is_cancelled() {
                return Ok(false);
            }
            self.record
                .generation
                .store(generation.id, Ordering::Relaxed);
        } else {
            let (first, second) = if self.owner.path < target.path {
                (&self.owner, target)
            } else {
                (target, &self.owner)
            };
            let mut a = first.records.lock().map_err(|_| Error::StateUnavailable)?;
            let mut b = second.records.lock().map_err(|_| Error::StateUnavailable)?;
            target.lifecycle.admit()?;
            if self.record.cancelled.is_cancelled() {
                return Ok(false);
            }
            self.record
                .generation
                .store(generation.id, Ordering::Relaxed);
            if self.owner.path < target.path {
                a.remove(&self.record.id);
                b.insert(self.record.id.clone(), self.record.clone());
            } else {
                b.remove(&self.record.id);
                a.insert(self.record.id.clone(), self.record.clone());
            }
        }
        self.generation = generation.clone();
        self.cursor = cursor;
        self.initialization = bytes::Bytes::new();
        self.position.store(cursor.sequence, Ordering::Release);
        if let Some(local) = local {
            self._local = local;
        }
        let from = std::mem::replace(&mut self.mount, target.path.clone());
        self.owner = target.clone();
        self.metrics
            .events
            .emit("listener.moved", || ListenerMoved {
                id: &self.record.id,
                from: &from,
                mount: &self.mount,
                requested_mount: &self.record.requested_mount,
            });
        tracing::info!(listener_id=%self.record.id, requested_mount=%self.record.requested_mount, serving_mount=%self.mount, generation=self.generation.id, "listener migrated");
        Ok(true)
    }
    pub(crate) fn serving_bytes(&self) -> Arc<AtomicU64> {
        self.owner.bytes_served.clone()
    }
}
impl ListenerRecord {
    fn snapshot(&self, mount: &str) -> Result<crate::management::ListenerInfo, Error> {
        Ok(crate::management::ListenerInfo {
            id: self.id.clone(),
            client: self.client.get().copied(),
            mount: mount.to_owned(),
            requested_mount: self.requested_mount.clone(),
            serving_mount: mount.to_owned(),
            generation: self.generation.load(Ordering::Relaxed),
            connected_at: self.connected_at,
            connected_since: crate::observability::timestamp(self.connected_at),
            duration_ms: self.start.elapsed().as_millis() as u64,
            connection: self.connection.clone(),
            bytes_sent: self.bytes.load(Ordering::Relaxed),
            icy_metadata: self.icy,
            state: if self.cancelled.is_cancelled() {
                "disconnecting"
            } else {
                "connected"
            },
        })
    }
}
impl Drop for ListenerLease {
    fn drop(&mut self) {
        if let Ok(mut records) = self.owner.records.lock() {
            records.remove(&self.record.id);
        }
        let reason = if self.record.cancelled.is_cancelled() {
            DisconnectReason::AdministrativeDisconnect
        } else {
            DisconnectReason::from_code(self.reason.load(Ordering::Relaxed))
        };
        self.owner.history.end();
        self.metrics.history.end();
        self.owner.cleanup_dynamic();
        self.metrics.listener_closed(reason);
        self.owner.listener_disconnects.record(reason);
        self.metrics
            .events
            .emit("listener.disconnected", || ListenerDisconnected {
                id: &self.record.id,
                mount: &self.mount,
                duration_ms: self.record.start.elapsed().as_millis() as u64,
                bytes_sent: self.record.bytes.load(Ordering::Relaxed),
                reason: reason.label(),
            });
        tracing::debug!(mount=%self.mount,requested_mount=%self.record.requested_mount,
            serving_mount=%self.mount,listener_id=%self.record.id,source_id=self.generation.id,
            bytes_sent=self.record.bytes.load(Ordering::Relaxed),
            disconnect_reason=reason.label(),connection_duration_ms=self.start.elapsed().as_millis(),"listener closed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Join and drop a few thousand listeners with the event feed idle, then armed.
    /// Run `cargo test --release join_cost -- --nocapture` to see the two timings; the
    /// assertions here are about events, not wall-clock time, so the test is not flaky.
    #[test]
    fn join_cost_with_and_without_a_subscriber() -> Result<(), Error> {
        const JOINS: u64 = 3000;
        fn run(
            metrics: &Arc<Metrics>,
        ) -> Result<(std::time::Duration, std::time::Duration), Error> {
            let mount = Arc::new(Mount::new(
                "/bench".into(),
                Limits::default(),
                metrics.clone(),
                Arc::new(crate::lifecycle::Lifecycle::default()),
            ));
            let mut source = mount.claim(SourceMetadata::default())?;
            source.start()?;
            let global = Arc::new(Semaphore::new(JOINS as usize));
            let (mut join, mut leave) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
            for _ in 0..JOINS {
                let begun = Instant::now();
                let lease = mount.listener(&global)?;
                join += begun.elapsed();
                let begun = Instant::now();
                drop(lease);
                leave += begun.elapsed();
            }
            drop(source);
            Ok((join, leave))
        }
        let idle = Arc::new(Metrics::default());
        let (idle_join, idle_leave) = run(&idle)?;
        assert_eq!(
            idle.events.last(),
            0,
            "nothing is recorded without a subscriber"
        );
        let watched = Arc::new(Metrics::default());
        watched.events.arm();
        let (watched_join, watched_leave) = run(&watched)?;
        // Two source events plus a connect and a disconnect per listener.
        assert_eq!(watched.events.last(), JOINS * 2 + 2);
        println!(
            "join x{JOINS}: idle {:?} ({:?}/join), subscribed {:?} ({:?}/join); leave: idle {:?}, subscribed {:?}",
            idle_join,
            idle_join / JOINS as u32,
            watched_join,
            watched_join / JOINS as u32,
            idle_leave,
            watched_leave
        );
        Ok(())
    }
    #[test]
    fn old_cleanup_cannot_release_successor_and_reservations_survive_references()
    -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mount = Arc::new(Mount::new(
            "/x".into(),
            Limits::default(),
            metrics.clone(),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        ));
        let mut old = mount.claim(SourceMetadata::default())?;
        old.start()?;
        let old_generation = old.generation.clone();
        // Simulate delayed old cleanup after an identity-checked active lease release.
        mount
            .admission
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .active = None;
        let mut successor = mount.claim(SourceMetadata::default())?;
        successor.start()?;
        mount.update_title(crate::icy::block("Successor")?)?;
        assert_eq!(old_generation.title()?.1, crate::icy::empty_block());
        drop(old);
        assert_eq!(
            successor.generation.title()?.1,
            crate::icy::block("Successor")?
        );
        assert!(!successor.generation.cancelled.is_cancelled());
        assert_eq!(
            mount.metadata()?.get("content-type"),
            Some(&http::HeaderValue::from_static("audio/mpeg"))
        );
        assert_eq!(metrics.active_sources.load(Ordering::Relaxed), 1);
        assert_eq!(mount.generations.available_permits(), 0);
        drop(old_generation);
        assert_eq!(mount.generations.available_permits(), 1);
        drop(successor);
        assert_eq!(metrics.active_sources.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[test]
    fn simultaneous_source_claims_have_one_owner() -> Result<(), Error> {
        let mount = Arc::new(Mount::new(
            "/x".into(),
            Limits::default(),
            Arc::new(Metrics::default()),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        ));
        let start = Arc::new(std::sync::Barrier::new(4));
        let finish = Arc::new(std::sync::Barrier::new(4));
        let wins = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::scope(|scope| -> Result<(), Error> {
            let mut handles = Vec::new();
            for _ in 0..4 {
                let (mount, start, finish, wins) =
                    (mount.clone(), start.clone(), finish.clone(), wins.clone());
                handles.push(scope.spawn(move || {
                    start.wait();
                    let claim = mount.claim(SourceMetadata::default());
                    if claim.is_ok() {
                        wins.fetch_add(1, Ordering::Relaxed);
                    } else {
                        assert!(matches!(claim, Err(Error::DuplicateSource)));
                    }
                    finish.wait();
                    drop(claim);
                }));
            }
            for handle in handles {
                handle.join().map_err(|_| Error::StateUnavailable)?;
            }
            Ok(())
        })?;
        assert_eq!(wins.load(Ordering::Relaxed), 1);
        assert_eq!(mount.generations.available_permits(), 2);
        Ok(())
    }
}

#[cfg(test)]
mod management_tests {
    use super::*;
    fn mount(limit: usize) -> Result<Arc<Mount>, Error> {
        let limits = Limits {
            listeners_per_mount: limit,
            join_bytes: 0,
            ..Limits::default()
        };
        Ok(Arc::new(Mount::new(
            "/x".into(),
            limits,
            Arc::new(Metrics::default()),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        )))
    }
    #[test]
    fn delayed_admin_target_cannot_kill_successor() -> Result<(), Error> {
        let mount = mount(2)?;
        let mut first = mount.claim(SourceMetadata::default())?;
        first.start()?;
        let target = mount.source_target()?.ok_or(Error::NotFound)?;
        drop(first);
        let mut second = mount.claim(SourceMetadata::default())?;
        second.start()?;
        let global = Arc::new(Semaphore::new(2));
        let listener = mount.listener(&global)?;
        assert!(!mount.disconnect_source(&target)?);
        assert!(!second.generation.cancelled.is_cancelled());
        assert!(mount.disconnect_source(&second.generation)?);
        assert!(listener.generation.cancelled.is_cancelled());
        assert!(matches!(mount.listener(&global), Err(Error::NotFound)));
        assert_eq!(
            mount.snapshot()?.source.ok_or(Error::NotFound)?.state,
            "disconnecting"
        );
        drop(listener);
        drop(second);
        assert!(mount.snapshot()?.source.is_none());
        assert_eq!(mount.metrics.active_sources.load(Ordering::Relaxed), 0);
        assert!(
            mount
                .metrics
                .render(true)
                .contains("source_disconnects_total{reason=\"administrative_disconnect\"} 1")
        );
        Ok(())
    }
    #[test]
    fn listener_controls_are_ephemeral_and_paginated() -> Result<(), Error> {
        let mount = mount(0)?;
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        let global = Arc::new(Semaphore::new(1000));
        let mut leases = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..500 {
            let lease = mount.listener(&global)?;
            assert!(seen.insert(lease.record.id.clone()));
            leases.push(lease);
        }
        assert_eq!(mount.snapshot()?.listener_limit, None);
        let mut after = None;
        let mut ids = Vec::new();
        loop {
            let page = mount.listener_page(after.as_deref(), 37)?;
            assert!(page.items.len() <= 37);
            ids.extend(page.items.iter().map(|r| r.id.clone()));
            after = page.next_after;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(ids.len(), 500);
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        let removed = leases.pop().ok_or(Error::NotFound)?;
        let id = removed.record.id.clone();
        std::thread::scope(|scope| -> Result<(), Error> {
            let a = scope.spawn(|| mount.disconnect_listener(&id));
            let b = scope.spawn(|| mount.disconnect_listener(&id));
            assert!(a.join().map_err(|_| Error::StateUnavailable)??);
            assert!(b.join().map_err(|_| Error::StateUnavailable)??);
            Ok(())
        })?;
        assert!(removed.record.cancelled.is_cancelled());
        assert_eq!(
            mount.listener_detail(&id)?.ok_or(Error::NotFound)?.state,
            "disconnecting"
        );
        drop(removed);
        assert!(mount.listener_detail(&id)?.is_none());
        assert!(!mount.disconnect_listener(&id)?);
        drop(leases);
        let next = mount.listener(&global)?;
        assert!(!seen.contains(&next.record.id));
        assert!(!mount.disconnect_listener(&id)?);
        assert!(!next.record.cancelled.is_cancelled());
        drop(next);
        assert_eq!(mount.metrics.active_listeners.load(Ordering::Relaxed), 0);
        assert_eq!(global.available_permits(), 1000);
        Ok(())
    }
    #[test]
    fn concurrent_mount_admission_never_exceeds_limit() -> Result<(), Error> {
        let mount = mount(3)?;
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        let global = Arc::new(Semaphore::new(8));
        let barrier = std::sync::Barrier::new(8);
        let wins = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| -> Result<(), Error> {
            let mut tasks = Vec::new();
            for _ in 0..8 {
                let (mount, global, barrier, wins) = (&mount, &global, &barrier, &wins);
                tasks.push(scope.spawn(move || {
                    barrier.wait();
                    let lease = mount.listener(global);
                    if lease.is_ok() {
                        wins.fetch_add(1, Ordering::Relaxed);
                    } else {
                        assert!(matches!(lease, Err(Error::ListenerLimitReached)));
                    }
                    barrier.wait();
                    drop(lease);
                }));
            }
            for task in tasks {
                task.join().map_err(|_| Error::StateUnavailable)?;
            }
            Ok(())
        })?;
        assert_eq!(wins.load(Ordering::Relaxed), 3);
        assert_eq!(mount.listeners.available_permits(), 3);
        assert_eq!(mount.snapshot()?.active_listeners, 0);
        Ok(())
    }
    #[test]
    fn dynamic_pool_commit_resizes_only_when_nothing_in_use_is_lost() -> Result<(), Error> {
        let pool = DynamicMounts::new(3);
        let in_use = pool
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::StateUnavailable)?;
        let mut published = 0;
        // Two permits are free, so shrinking by two is fine but by three is not.
        assert!(pool.commit(&[], 0, || published += 1).is_err());
        assert_eq!((published, pool.capacity.available_permits()), (0, 2));
        pool.commit(&[], 1, || published += 1)?;
        assert_eq!((published, pool.capacity.available_permits()), (1, 0));
        pool.commit(&[], 4, || published += 1)?;
        assert_eq!((published, pool.capacity.available_permits()), (2, 3));
        drop(in_use);
        assert_eq!(pool.capacity.available_permits(), 4);
        Ok(())
    }
    #[test]
    fn administrative_disconnect_racing_lease_drop_is_safe() -> Result<(), Error> {
        let mount = mount(2)?;
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        let global = Arc::new(Semaphore::new(2));
        let lease = mount.listener(&global)?;
        let id = lease.record.id.clone();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| -> Result<(), Error> {
            let task = scope.spawn(|| {
                barrier.wait();
                mount.disconnect_listener(&id)
            });
            barrier.wait();
            drop(lease);
            let _ = task.join().map_err(|_| Error::StateUnavailable)??;
            Ok(())
        })?;
        assert!(mount.listener_detail(&id)?.is_none());
        assert_eq!(mount.metrics.active_listeners.load(Ordering::Relaxed), 0);
        Ok(())
    }
}

#[cfg(test)]
#[derive(Clone)]
struct AdmissionPause {
    arrived: Arc<std::sync::Barrier>,
    resume: Arc<std::sync::Barrier>,
}
#[cfg(test)]
impl AdmissionPause {
    fn install(mount: &Mount) -> Result<AdmissionPause, Error> {
        let pause = AdmissionPause {
            arrived: Arc::new(std::sync::Barrier::new(2)),
            resume: Arc::new(std::sync::Barrier::new(2)),
        };
        *mount
            .admission_pause
            .lock()
            .map_err(|_| Error::StateUnavailable)? = Some(pause.clone());
        Ok(pause)
    }
}
#[cfg(test)]
impl Mount {
    fn pause_admission(&self) {
        let pause = self.admission_pause.lock().ok().and_then(|p| p.clone());
        if let Some(pause) = pause {
            pause.arrived.wait();
            pause.resume.wait();
        }
    }
}

#[cfg(test)]
mod drain_tests {
    use super::*;
    fn mount() -> Result<Arc<Mount>, Error> {
        Ok(Arc::new(Mount::new(
            "/drain.mp3".into(),
            Limits {
                listeners_per_mount: 2,
                join_bytes: 0,
                ..Limits::default()
            },
            Arc::new(Metrics::default()),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        )))
    }
    #[test]
    fn admitted_leases_survive_drain_and_administrative_controls_work() -> Result<(), Error> {
        let mount = mount()?;
        let mut source = mount.claim(SourceMetadata::default())?;
        // Source admission completed before drain, but its startup can finish after drain.
        mount.lifecycle.drain();
        source.start()?;
        assert!(!source.generation.cancelled.is_cancelled());
        source.publish(b"existing source input", &mount.metrics, 1024)?;
        assert!(matches!(
            mount.claim(SourceMetadata::default()),
            Err(Error::ServerDraining)
        ));
        assert!(matches!(
            mount.listener(&Arc::new(Semaphore::new(2))),
            Err(Error::ServerDraining)
        ));
        assert_eq!(mount.generations.available_permits(), 1);
        assert_eq!(mount.listeners.available_permits(), 2);
        assert_eq!(mount.snapshot()?.state, "draining");
        assert!(mount.disconnect_source(&source.generation)?);
        drop(source);
        assert_eq!(mount.generations.available_permits(), 2);
        assert_eq!(mount.metrics.active_sources.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[test]
    fn drain_wins_source_commit_race_and_rolls_back_reserved_generation() -> Result<(), Error> {
        let mount = mount()?;
        let pause = AdmissionPause::install(&mount)?;
        std::thread::scope(|scope| -> Result<(), Error> {
            let task = scope.spawn(|| mount.claim(SourceMetadata::default()));
            pause.arrived.wait();
            assert_eq!(mount.generations.available_permits(), 1);
            mount.lifecycle.drain();
            pause.resume.wait();
            assert!(matches!(
                task.join().map_err(|_| Error::StateUnavailable)?,
                Err(Error::ServerDraining)
            ));
            Ok(())
        })?;
        assert_eq!(mount.generations.available_permits(), 2);
        assert!(mount.source_target()?.is_none());
        assert_eq!(mount.metrics.source_connections.load(Ordering::Relaxed), 0);
        assert_eq!(
            mount
                .admission
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .next,
            0
        );
        Ok(())
    }
    #[test]
    fn drain_wins_listener_commit_race_and_releases_both_permits() -> Result<(), Error> {
        let mount = mount()?;
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        let global = Arc::new(Semaphore::new(2));
        let existing = mount.listener(&global)?;
        let id = existing.record.id.clone();
        let pause = AdmissionPause::install(&mount)?;
        std::thread::scope(|scope| -> Result<(), Error> {
            let task = scope.spawn(|| mount.listener(&global));
            pause.arrived.wait();
            assert_eq!(global.available_permits(), 0);
            assert_eq!(mount.listeners.available_permits(), 0);
            mount.lifecycle.drain();
            pause.resume.wait();
            assert!(matches!(
                task.join().map_err(|_| Error::StateUnavailable)?,
                Err(Error::ServerDraining)
            ));
            Ok(())
        })?;
        assert_eq!(global.available_permits(), 1);
        assert_eq!(mount.listeners.available_permits(), 1);
        assert_eq!(mount.snapshot()?.active_listeners, 1);
        assert_eq!(mount.metrics.listeners_connected.load(Ordering::Relaxed), 1);
        assert!(!existing.record.cancelled.is_cancelled());
        assert!(!source.generation.cancelled.is_cancelled());
        source.publish(b"still playing", &mount.metrics, 1024)?;
        assert!(mount.disconnect_listener(&id)?);
        drop(existing);
        assert_eq!(global.available_permits(), 2);
        assert_eq!(mount.listeners.available_permits(), 2);
        assert_eq!(mount.metrics.active_listeners.load(Ordering::Relaxed), 0);
        assert!(mount.disconnect_source(&source.generation)?);
        drop(source);
        Ok(())
    }
}

#[cfg(test)]
mod flac_tests {
    use super::*;
    use crate::media::{
        Media,
        flac::{Flac, Unit},
    };
    const REAL: &[u8] = include_bytes!("../fixtures/flac/ffmpeg-native.flac");
    fn fixture() -> Result<(bytes::Bytes, Vec<bytes::Bytes>), Error> {
        let mut init = bytes::Bytes::new();
        let mut frames = Vec::new();
        let mut p = Flac::new(65536, 1024 * 1024)?;
        let mut save = |unit: Unit<'_>| {
            match unit {
                Unit::Initialization(b, _) => init = b,
                Unit::Frame(b) => frames.push(bytes::Bytes::copy_from_slice(b)),
            }
            Ok(())
        };
        p.feed(REAL, &mut save)?;
        p.finish(&mut save)?;
        Ok((init, frames))
    }
    #[test]
    fn cache_safe_join_eviction_generation_reset_and_management() -> Result<(), Error> {
        let (init, frames) = fixture()?;
        let metrics = Arc::new(Metrics::default());
        let mount = Arc::new(Mount::new(
            "/flac".into(),
            Limits {
                ring_bytes: 4096,
                ring_entries: 16,
                join_bytes: 4096,
                ..Limits::default()
            },
            metrics.clone(),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        ));
        let metadata = || SourceMetadata {
            media: Media::Flac,
            ..SourceMetadata::default()
        };
        let mut source = mount.claim(metadata())?;
        source.start()?;
        let global = Arc::new(Semaphore::new(8));
        assert!(matches!(mount.listener(&global), Err(Error::NotFound)));
        source.publish(&init, &metrics, 4096)?;
        let mut healthy = mount.listener(&global)?;
        let mut slow = mount.listener(&global)?;
        assert_eq!(healthy.initialization, init);
        assert!(matches!(
            source.generation.read(&mut healthy.cursor)?,
            Read::Wait
        ));
        for frame in &frames {
            source.publish(frame, &metrics, 4096)?;
            while let Read::Data(_) = source.generation.read(&mut healthy.cursor)? {}
        }
        assert!(matches!(
            source.generation.read(&mut slow.cursor)?,
            Read::Lagged
        ));
        let mut late = mount.listener(&global)?;
        assert_eq!(late.initialization, init);
        let Read::Data(first) = source.generation.read(&mut late.cursor)? else {
            panic!("frame boundary missing");
        };
        assert!(frames.iter().any(|f| f == &first));
        drop(first);
        let info = source.generation.snapshot("streaming")?;
        assert_eq!(info.codec, Some("flac"));
        assert_eq!(info.format, "flac");
        assert_eq!(info.content_type, "audio/flac");
        assert_eq!(info.sample_rate_hz, Some(48000));
        assert_eq!(info.channels, Some(2));
        assert_eq!(info.bits_per_sample, Some(16));
        source.finish()?;
        let old = source.generation.clone();
        drop(source);
        let mut next = mount.claim(metadata())?;
        next.start()?;
        assert!(old.cancelled.is_cancelled());
        assert!(matches!(mount.listener(&global), Err(Error::NotFound)));
        assert!(
            next.generation
                .snapshot("streaming")?
                .sample_rate_hz
                .is_none()
        );
        next.publish(&init, &metrics, 4096)?;
        assert_eq!(mount.listener(&global)?.initialization, init);
        drop(old);
        drop(slow);
        drop(healthy);
        drop(late);
        assert!(!next.generation.cancelled.is_cancelled());
        assert!(next.publish(b"not a frame", &metrics, 4096).is_err());
        drop(next);
        assert!(mount.snapshot()?.source.is_none());
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 0);
        Ok(())
    }
}

#[cfg(test)]
mod fallback_race_tests {
    use super::*;
    use crate::{client::ConnectionInfo, config::MountConfig, fallback::Routes};
    type Fixture = (Routes, [Arc<Mount>; 3], Arc<Semaphore>);
    fn fixture() -> Result<Fixture, Error> {
        let configs: Vec<_> = ["/main", "/backup", "/last"]
            .into_iter()
            .enumerate()
            .map(|(i, path)| MountConfig {
                path: path.into(),
                fallback: [Some("/backup"), Some("/last"), None][i].map(str::to_owned),
                username: "source".into(),
                secret: Some("0123456789abcdef".into()),
                secret_file: None,
                listener_limit: None,
                access: None,
                source_access: None,
                charset: None,
                max_listener_duration: 0,
                hide_listener_count: false,
                max_bitrate_kbps: None,
                fallback_when_full: false,
                silence: None,
                silence_format: None,
                silence_file: None,
                description: None,
                genre: None,
                intro: None,
                headers: Default::default(),
                listener_auth: Default::default(),
            })
            .collect();
        let lifecycle = Arc::new(crate::lifecycle::Lifecycle::default());
        let metrics = Arc::new(Metrics::default());
        let mounts: [Arc<Mount>; 3] = configs
            .iter()
            .map(|config| {
                Ok(Arc::new(Mount::new(
                    config.path.clone(),
                    Limits {
                        join_bytes: 0,
                        listeners_per_mount: 2,
                        ..Limits::default()
                    },
                    metrics.clone(),
                    lifecycle.clone(),
                )))
            })
            .collect::<Result<Vec<_>, Error>>()?
            .try_into()
            .map_err(|_| Error::StateUnavailable)?;
        let map = mounts.iter().map(|m| (m.path.clone(), m.clone())).collect();
        Ok((
            Routes::new(&configs, &map)?,
            mounts,
            Arc::new(Semaphore::new(2)),
        ))
    }
    fn listen(routes: &Routes, global: &Arc<Semaphore>) -> Result<ListenerLease, Error> {
        routes.listener(
            "/main",
            global,
            ConnectionInfo::default(),
            Arc::new(AtomicU64::new(0)),
            false,
        )
    }
    fn clear(mount: &Mount) -> Result<(), Error> {
        *mount
            .admission_pause
            .lock()
            .map_err(|_| Error::StateUnavailable)? = None;
        Ok(())
    }
    #[test]
    fn fallback_disconnect_before_commit_skips_exact_stale_generation_even_after_reconnect()
    -> Result<(), Error> {
        for selected in [0, 1] {
            let (routes, mounts, global) = fixture()?;
            let mut source = mounts[selected].claim(SourceMetadata::default())?;
            source.start()?;
            let stale = source.generation.clone();
            let mut last = mounts[2].claim(SourceMetadata::default())?;
            last.start()?;
            let pause = AdmissionPause::install(&mounts[selected])?;
            std::thread::scope(|scope| -> Result<(), Error> {
                let task = scope.spawn(|| listen(&routes, &global));
                pause.arrived.wait();
                clear(&mounts[selected])?;
                drop(source);
                let mut replacement = mounts[selected].claim(SourceMetadata::default())?;
                replacement.start()?;
                pause.resume.wait();
                let lease = task.join().map_err(|_| Error::StateUnavailable)??;
                assert!(Arc::ptr_eq(&lease.generation, &last.generation));
                assert!(!Arc::ptr_eq(&lease.generation, &stale));
                assert_eq!(mounts[selected].snapshot()?.active_listeners, 0);
                drop(lease);
                assert_eq!(global.available_permits(), 2);
                assert_eq!(mounts[selected].listeners.available_permits(), 2);
                Ok(())
            })?;
        }
        Ok(())
    }
    #[test]
    fn fallback_commit_survives_primary_return_but_drain_rejects_new_admission() -> Result<(), Error>
    {
        for draining in [false, true] {
            let (routes, mounts, global) = fixture()?;
            let mut backup = mounts[1].claim(SourceMetadata::default())?;
            backup.start()?;
            let pause = AdmissionPause::install(&mounts[1])?;
            std::thread::scope(|scope| -> Result<(), Error> {
                let task = scope.spawn(|| listen(&routes, &global));
                pause.arrived.wait();
                clear(&mounts[1])?;
                let mut primary = mounts[0].claim(SourceMetadata::default())?;
                primary.start()?;
                if draining {
                    mounts[0].lifecycle.drain();
                }
                pause.resume.wait();
                let result = task.join().map_err(|_| Error::StateUnavailable)?;
                if draining {
                    assert!(matches!(result, Err(Error::ServerDraining)));
                } else {
                    let existing = result?;
                    assert!(Arc::ptr_eq(&existing.generation, &backup.generation));
                    let fresh = listen(&routes, &global)?;
                    assert!(Arc::ptr_eq(&fresh.generation, &primary.generation));
                    mounts[0].lifecycle.drain();
                    assert!(!existing.generation.cancelled.is_cancelled());
                    assert!(matches!(
                        listen(&routes, &global),
                        Err(Error::ServerDraining)
                    ));
                }
                assert_eq!(global.available_permits(), 2);
                assert_eq!(mounts[1].listeners.available_permits(), 2);
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod operational_tests {
    use super::*;
    #[test]
    fn exact_payload_reconnect_and_listener_reason_totals() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mount = Arc::new(Mount::new(
            "/radio".into(),
            Limits {
                join_bytes: 0,
                ..Limits::default()
            },
            metrics.clone(),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        ));
        let mut source = mount.claim(SourceMetadata::default())?;
        assert!(
            mount
                .snapshot()?
                .source
                .ok_or(Error::NotFound)?
                .connected_since
                .is_none()
        );
        source.start()?;
        let first = mount.snapshot()?.source.ok_or(Error::NotFound)?;
        assert!(
            first
                .connected_since
                .as_deref()
                .is_some_and(|s| s.ends_with('Z'))
        );
        source.publish(&[42; 35], &metrics, 8)?;
        let global = Arc::new(Semaphore::new(2));
        let listener = mount.listener(&global)?;
        let snapshot = mount.snapshot()?;
        assert_eq!(snapshot.source.ok_or(Error::NotFound)?.bytes_received, 35);
        assert_eq!(snapshot.bytes_ingested, 35);
        assert_eq!(metrics.bytes_ingested.load(Ordering::Relaxed), 35);
        assert_eq!(snapshot.listeners_accepted_total, 1);
        assert_eq!(snapshot.listeners_accepted_current_generation, 1);
        assert_eq!(
            snapshot.active_listeners as u64,
            metrics.active_listeners.load(Ordering::Relaxed)
        );
        listener
            .reason
            .store(DisconnectReason::SlowConsumer as u8, Ordering::Relaxed);
        drop(listener);
        source.reason = DisconnectReason::SourceTimeout;
        drop(source);
        let snapshot = mount.snapshot()?;
        assert_eq!(
            snapshot.last_source_disconnect_reason,
            Some("source_timeout")
        );
        assert_eq!(snapshot.source_disconnects_total["source_timeout"], 1);
        assert_eq!(snapshot.listener_disconnects_total["slow_consumer"], 1);
        assert_eq!(
            snapshot.slow_consumer_disconnects_total,
            metrics.slow_consumers()
        );
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        source.publish(&[7; 11], &metrics, 8)?;
        let snapshot = mount.snapshot()?;
        let current = snapshot.source.ok_or(Error::NotFound)?;
        assert!(current.generation > first.generation);
        assert_eq!(current.bytes_received, 11);
        assert_eq!(snapshot.bytes_ingested, 46);
        assert_eq!(metrics.bytes_ingested.load(Ordering::Relaxed), 46);
        assert_eq!(snapshot.source_generations_started_total, 2);
        assert_eq!(snapshot.listeners_accepted_current_generation, 0);
        assert_eq!(snapshot.listeners_accepted_total, 1);
        assert_eq!(current.ring.retained_bytes, 11);
        Ok(())
    }
    #[test]
    fn buffered_and_invalid_ogg_input_is_not_accepted_payload() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mount = Arc::new(Mount::new(
            "/ogg".into(),
            Limits::default(),
            metrics.clone(),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        ));
        let mut source = mount.claim(SourceMetadata {
            media: crate::media::Media::Ogg,
            ..SourceMetadata::default()
        })?;
        source.start()?;
        let fixture = include_bytes!("../fixtures/ogg-flac/ffmpeg.ogg");
        source.publish(&fixture[..10], &metrics, 4096)?;
        assert_eq!(mount.snapshot()?.bytes_ingested, 0);
        source.publish(&fixture[10..79], &metrics, 4096)?;
        assert_eq!(mount.snapshot()?.bytes_ingested, 79);
        assert_eq!(
            mount
                .snapshot()?
                .source
                .ok_or(Error::NotFound)?
                .bytes_received,
            79
        );
        assert_eq!(metrics.bytes_ingested.load(Ordering::Relaxed), 79);
        assert!(source.publish(&[0; 200], &metrics, 4096).is_err());
        assert_eq!(mount.snapshot()?.bytes_ingested, 79);
        Ok(())
    }
}
