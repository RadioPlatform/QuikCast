use crate::{
    auth::Credential,
    config::Limits,
    error::{DisconnectReason, Error},
    metrics::Metrics,
    protocol::SourceMetadata,
    ring::{Cursor, Read, Ring},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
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
struct Admission {
    next: u64,
    active: Option<(Phase, Arc<Generation>)>,
    closed: bool,
}

pub(crate) struct Mount {
    pub path: String,
    pub credential: Credential,
    admission: Mutex<Admission>,
    generations: Arc<Semaphore>,
    listeners: Arc<Semaphore>,
    limits: Limits,
    metrics: Arc<Metrics>,
}

pub(crate) struct Generation {
    pub id: u64,
    pub metadata: SourceMetadata,
    title: Mutex<(u64, bytes::Bytes)>,
    ring: Mutex<Ring>,
    changed: watch::Sender<()>,
    pub cancelled: CancellationToken,
    _reservation: OwnedSemaphorePermit,
}

impl Mount {
    pub(crate) fn new(
        path: String,
        credential: Credential,
        limits: Limits,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self {
            path,
            credential,
            admission: Mutex::new(Admission {
                next: 0,
                active: None,
                closed: false,
            }),
            generations: Arc::new(Semaphore::new(2)),
            listeners: Arc::new(Semaphore::new(limits.listeners_per_mount)),
            limits,
            metrics,
        }
    }
    pub(crate) fn claim(self: &Arc<Self>, metadata: SourceMetadata) -> Result<SourceLease, Error> {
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
        let id = state.next.checked_add(1).ok_or(Error::SequenceExhausted)?;
        let media = metadata.media;
        let ogg = if media.is_ogg() {
            Some(crate::media::Ogg::new()?)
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
            _reservation: reservation,
        });
        state.next = id;
        state.active = Some((Phase::Connecting, generation.clone()));
        Ok(SourceLease {
            mount: self.clone(),
            generation,
            ogg,
            started: false,
            reason: DisconnectReason::SourceDisconnected,
            start: Instant::now(),
        })
    }
    pub(crate) fn listener(
        self: &Arc<Self>,
        global: &Arc<Semaphore>,
    ) -> Result<ListenerLease, Error> {
        let generation = {
            let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
            if state.closed {
                return Err(Error::ShuttingDown);
            }
            match &state.active {
                Some((Phase::Streaming, generation)) => generation.clone(),
                _ => return Err(Error::NotFound),
            }
        };
        let global = global
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let local = self
            .listeners
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let (cursor, initialization) = generation.join(self.limits.join_bytes)?;
        let id = self
            .metrics
            .listeners_connected
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| Error::SequenceExhausted)?
            + 1;
        self.metrics
            .active_listeners
            .fetch_add(1, Ordering::Relaxed);
        Ok(ListenerLease {
            generation,
            cursor,
            initialization,
            position: Arc::new(AtomicU64::new(cursor.sequence)),
            reason: Arc::new(AtomicU8::new(DisconnectReason::ClientDisconnected as u8)),
            _global: global,
            _local: local,
            metrics: self.metrics.clone(),
            mount: self.path.clone(),
            id,
            start: Instant::now(),
        })
    }
    pub(crate) fn metadata(&self) -> Result<http::HeaderMap, Error> {
        let state = self.admission.lock().map_err(|_| Error::StateUnavailable)?;
        if state.closed {
            return Err(Error::ShuttingDown);
        }
        match &state.active {
            Some((Phase::Streaming, generation)) => {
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
            self.metrics
                .metadata_updates
                .fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
    pub(crate) fn shutdown(&self) {
        let generation = self.admission.lock().ok().and_then(|mut state| {
            state.closed = true;
            state
                .active
                .as_ref()
                .map(|(_, generation)| generation.clone())
        });
        if let Some(generation) = generation {
            generation.close();
        }
    }
}

impl Generation {
    pub(crate) fn title(&self) -> Result<(u64, bytes::Bytes), Error> {
        Ok(self
            .title
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .clone())
    }

    pub(crate) fn append(&self, data: &[u8], metrics: &Arc<Metrics>) -> Result<(), Error> {
        {
            self.ring
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .append(data, metrics)?;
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
        self.ring
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .ogg_page(page, metrics)?;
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

pub(crate) struct SourceLease {
    mount: Arc<Mount>,
    pub generation: Arc<Generation>,
    ogg: Option<crate::media::Ogg>,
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
        if let Some(ogg) = &mut self.ogg {
            let generation = &self.generation;
            ogg.feed(data, |page| generation.ogg_page(page, metrics))
        } else {
            for data in data.chunks(chunk) {
                self.generation.append(data, metrics)?;
            }
            Ok(())
        }
    }
    pub(crate) fn finish(&mut self) -> Result<(), Error> {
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
        self.started = true;
        self.mount
            .metrics
            .active_sources
            .fetch_add(1, Ordering::Relaxed);
        self.mount
            .metrics
            .source_connections
            .fetch_add(1, Ordering::Relaxed);
        tracing::info!(mount=%self.mount.path,source_id=self.generation.id,content_type=self.generation.metadata.media.content_type(),codec=self.generation.metadata.media.codec(),"source admitted");
        Ok(())
    }
}
impl Drop for SourceLease {
    fn drop(&mut self) {
        // Close this generation only. The conditional release cannot clear a successor.
        self.generation.close();
        if let Ok(mut state) = self.mount.admission.lock()
            && state
                .active
                .as_ref()
                .is_some_and(|(_, g)| g.id == self.generation.id)
        {
            state.active = None;
        }
        if self.started {
            self.mount.metrics.source_closed(self.reason);
        }
        tracing::debug!(mount=%self.mount.path,source_id=self.generation.id,
            disconnect_reason=self.reason.label(),connection_duration_ms=self.start.elapsed().as_millis(),"source closed");
    }
}

pub(crate) struct ListenerLease {
    pub generation: Arc<Generation>,
    pub cursor: Cursor,
    pub initialization: bytes::Bytes,
    pub position: Arc<AtomicU64>,
    pub reason: Arc<AtomicU8>,
    _global: OwnedSemaphorePermit,
    _local: OwnedSemaphorePermit,
    metrics: Arc<Metrics>,
    mount: String,
    id: u64,
    start: Instant,
}
impl Drop for ListenerLease {
    fn drop(&mut self) {
        let reason = DisconnectReason::from_code(self.reason.load(Ordering::Relaxed));
        self.metrics.listener_closed(reason);
        tracing::debug!(mount=%self.mount,listener_id=self.id,source_id=self.generation.id,
            disconnect_reason=reason.label(),connection_duration_ms=self.start.elapsed().as_millis(),"listener closed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_cleanup_cannot_release_successor_and_reservations_survive_references()
    -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mount = Arc::new(Mount::new(
            "/x".into(),
            Credential::new("source", b"0123456789abcdef")?,
            Limits::default(),
            metrics.clone(),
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
            Credential::new("source", b"0123456789abcdef")?,
            Limits::default(),
            Arc::new(Metrics::default()),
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
