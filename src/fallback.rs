//! Startup-validated continuous mount routing; HLS remains separate.
use crate::{
    client::ConnectionInfo,
    config::MountConfig,
    error::Error,
    mounts::{ListenerLease, Mount},
    protocol::canonical_path,
};
use arc_swap::ArcSwap;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, atomic::AtomicU64},
};
use tokio::sync::Semaphore;

type Chains = HashMap<String, Vec<(Arc<Mount>, bool)>>;

/// Includes the requested mount: at most seven fallback edges.
pub(crate) const MAX_CHAIN_MOUNTS: usize = 8;

pub(crate) fn chains(mounts: &[MountConfig]) -> Result<HashMap<String, Vec<String>>, Error> {
    let graph: Graph<'_> = mounts
        .iter()
        .map(|m| (m.path.as_str(), m.fallback.as_deref()))
        .collect();
    if graph.len() != mounts.len() {
        return Err(Error::validation(
            "mounts",
            "duplicate fallback graph mount",
        ));
    }
    for (index, mount) in mounts.iter().enumerate() {
        if let Some(target) = &mount.fallback {
            let path = canonical_path(target)
                .map_err(|e| e.context(format!("mounts[{index}].fallback")))?;
            if path != *target {
                return Err(Error::validation(
                    format!("mounts[{index}].fallback"),
                    "fallback mount must be canonical",
                ));
            }
            if !graph.contains_key(target.as_str()) {
                return Err(Error::validation(
                    format!("mounts[{index}].fallback"),
                    format!("unknown fallback mount {target:?}"),
                ));
            }
        }
    }
    walk(&graph, mounts.iter().map(|m| m.path.as_str()))
}

type Graph<'a> = HashMap<&'a str, Option<&'a str>>;

/// The chain of each mount in `order`, refusing cycles and chains that are too long.
fn walk<'a>(
    graph: &Graph<'a>,
    order: impl Iterator<Item = &'a str>,
) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut result = HashMap::with_capacity(graph.len());
    for start in order {
        let mut seen = HashSet::new();
        let mut chain = Vec::new();
        let mut next = Some(start);
        while let Some(path) = next {
            if !seen.insert(path) {
                chain.push(path.to_owned());
                return Err(Error::validation(
                    "mounts",
                    format!("fallback cycle detected: {}", chain.join(" -> ")),
                ));
            }
            chain.push(path.to_owned());
            next = *graph.get(path).ok_or(Error::StateUnavailable)?;
        }
        if chain.len() > MAX_CHAIN_MOUNTS {
            return Err(Error::validation(
                "mounts",
                format!(
                    "fallback chain exceeds maximum depth of eight mounts: {}",
                    chain.join(" -> ")
                ),
            ));
        }
        result.insert(start.to_owned(), chain);
    }
    Ok(result)
}

/// Each hop remembers whether a full mount spills listeners onward to the next one.
pub(crate) struct Routes {
    chains: ArcSwap<Chains>,
    /// What the chains are built from, so `/admin/fallbacks` can change one link.
    links: Mutex<HashMap<String, Link>>,
}
#[derive(Clone)]
struct Link {
    mount: Arc<Mount>,
    fallback: Option<String>,
    spill: bool,
}
fn build(links: &HashMap<String, Link>) -> Result<Chains, Error> {
    let graph: Graph<'_> = links
        .iter()
        .map(|(path, link)| (path.as_str(), link.fallback.as_deref()))
        .collect();
    walk(&graph, graph.keys().copied())?
        .into_iter()
        .map(|(path, chain)| {
            let chain = chain
                .iter()
                .map(|p| {
                    let link = links.get(p).ok_or(Error::StateUnavailable)?;
                    Ok((link.mount.clone(), link.spill))
                })
                .collect::<Result<_, Error>>()?;
            Ok((path, chain))
        })
        .collect()
}
impl Routes {
    pub(crate) fn new(
        config: &[MountConfig],
        mounts: &HashMap<String, Arc<Mount>>,
    ) -> Result<Self, Error> {
        // Validated first for errors that name the offending setting.
        chains(config)?;
        let links = config
            .iter()
            .map(|m| {
                let link = Link {
                    mount: mounts
                        .get(&m.path)
                        .cloned()
                        .ok_or(Error::StateUnavailable)?,
                    fallback: m.fallback.clone(),
                    spill: m.fallback_when_full,
                };
                Ok((m.path.clone(), link))
            })
            .collect::<Result<HashMap<_, _>, Error>>()?;
        Ok(Self {
            chains: ArcSwap::from_pointee(build(&links)?),
            links: Mutex::new(links),
        })
    }
    /// The backup stream of `path` as it applies now.
    pub(crate) fn fallback_of(&self, path: &str) -> Option<String> {
        self.links.lock().ok()?.get(path)?.fallback.clone()
    }
    /// Change one mount's backup until the next reload. Refuses unknown mounts, cycles
    /// and chains that are too long, leaving the routes as they were.
    pub(crate) fn set_fallback(&self, path: &str, fallback: Option<&str>) -> Result<(), Error> {
        let mut links = self.links.lock().map_err(|_| Error::StateUnavailable)?;
        let mut next = links.clone();
        if fallback.is_some_and(|target| !next.contains_key(target)) {
            return Err(Error::NotFound);
        }
        next.get_mut(path).ok_or(Error::NotFound)?.fallback = fallback.map(str::to_owned);
        self.chains.store(Arc::new(build(&next)?));
        // Listeners already connected must notice before their source goes away.
        for link in next.values() {
            link.mount.wake_listeners();
        }
        *links = next;
        Ok(())
    }
    pub(crate) fn listener(
        &self,
        requested: &str,
        global: &Arc<Semaphore>,
        connection: ConnectionInfo,
        bytes: Arc<AtomicU64>,
        icy: bool,
    ) -> Result<ListenerLease, Error> {
        let mut full = false;
        let chains = self.chains.load();
        let chain = chains.get(requested).ok_or(Error::NotFound)?;
        // Silence is the last resort: only once no mount in the chain has a streaming source.
        for silence in [false, true] {
            for (mount, spill) in chain {
                if silence && !mount.silence_enabled() {
                    continue;
                }
                match mount.admit_listener(
                    global,
                    connection.clone(),
                    bytes.clone(),
                    icy,
                    requested,
                    silence,
                ) {
                    Err(Error::NotFound) => continue,
                    Err(Error::ListenerLimitReached) if *spill => full = true,
                    result => return result,
                }
            }
        }
        // Every mount that could serve was full: say so, rather than "not found".
        Err(if full {
            Error::ListenerLimitReached
        } else {
            Error::NotFound
        })
    }
    /// Whether listeners of `requested` may move between sources or onto silence.
    pub(crate) fn live_enabled(&self, requested: &str) -> bool {
        self.chains
            .load()
            .get(requested)
            .is_some_and(|chain| chain.len() > 1 || chain.iter().any(|(m, _)| m.silence_enabled()))
    }
    /// Whether a listener of `requested` whose source is lost can be moved onto silence.
    pub(crate) fn keeps_alive(&self, requested: &str) -> bool {
        self.chains
            .load()
            .get(requested)
            .is_some_and(|chain| chain.iter().any(|(m, _)| m.silence_enabled()))
    }
    pub(crate) fn migrate(
        &self,
        lease: &mut ListenerLease,
        key: Option<u16>,
    ) -> Result<bool, Error> {
        let chains = self.chains.load();
        let Some(chain) = chains.get(lease.requested_mount()) else {
            return Ok(false);
        };
        let keeps_alive = chain.iter().any(|(m, _)| m.silence_enabled());
        if chain.len() < 2 && !keeps_alive {
            return Ok(false);
        }
        let lost = lease.generation.cancelled.is_cancelled();
        // A listener hearing silence is waiting for any live source, whatever its format.
        let waiting = lease.generation.silent;
        let key = if waiting { None } else { key };
        // A live fallback may return only to the originally requested mount.
        // On loss resolve the complete original chain, including rapid recovery.
        let count = if lost || waiting { chain.len() } else { 1 };
        for (mount, _) in chain.iter().take(count) {
            if lease.serves(mount) && !lost && !waiting {
                return Ok(false);
            }
            match lease.migrate(mount, key, false) {
                Ok(true) => return Ok(true),
                Ok(false) | Err(Error::NotFound) => continue,
                Err(error) => return Err(error),
            }
        }
        if lost && !waiting {
            // Nothing is streaming anywhere in the chain: keep the listener on silence.
            for (mount, _) in chain {
                if !mount.silence_enabled() {
                    continue;
                }
                match lease.migrate(mount, None, true) {
                    Ok(true) => return Ok(true),
                    Ok(false) | Err(Error::NotFound) => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(false)
    }
    pub(crate) fn metadata(&self, requested: &str) -> Result<http::HeaderMap, Error> {
        let chains = self.chains.load();
        let chain = chains.get(requested).ok_or(Error::NotFound)?;
        for (mount, _) in chain {
            match mount.metadata() {
                Err(Error::NotFound) => continue,
                result => return result,
            }
        }
        for (mount, _) in chain {
            match mount.silence_metadata() {
                Err(Error::NotFound) => continue,
                result => return result,
            }
        }
        Err(Error::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Limits, metrics::Metrics, protocol::SourceMetadata};
    fn config(path: &str, target: Option<&str>) -> MountConfig {
        MountConfig {
            path: path.into(),
            fallback: target.map(str::to_owned),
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
        }
    }
    fn audio(media: crate::media::Media) -> Vec<u8> {
        if media == crate::media::Media::Mp3 {
            let mut bytes = vec![0; 417 * 3];
            for offset in [0, 417, 834] {
                bytes[offset..offset + 4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
            }
            bytes
        } else {
            let mut bytes = vec![0; 10 * 3];
            for offset in [0, 10, 20] {
                bytes[offset..offset + 7].copy_from_slice(&[0xff, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfc]);
            }
            bytes
        }
    }
    fn ready(
        s: &Setup,
        index: usize,
        media: crate::media::Media,
    ) -> Result<crate::mounts::SourceLease, Error> {
        let mut source = s.mounts[index].claim(SourceMetadata {
            media,
            ..SourceMetadata::default()
        })?;
        source.start()?;
        source.publish(&audio(media), &s.metrics, 16384)?;
        Ok(source)
    }
    #[test]
    fn live_multilevel_failback_identity_accounting_and_repeated_generations() -> Result<(), Error>
    {
        for media in [crate::media::Media::Mp3, crate::media::Media::Aac] {
            let s = setup(4, 4)?;
            let mut primary = Some(ready(&s, 0, media)?);
            let mut backup = Some(ready(&s, 1, media)?);
            let _last = ready(&s, 2, media)?;
            let mut listener = listen(&s)?;
            let direct = s.mounts[1].listener(&s.global)?;
            let before = s.mounts[0].listener_page(None, 10)?.items.remove(0);
            let key = crate::media::transition_header(
                media,
                &audio(media)[..7]
                    .try_into()
                    .map_err(|_| Error::StateUnavailable)?,
            )
            .map(|(_, key)| key);
            for _ in 0..8 {
                drop(primary.take());
                assert!(s.routes.migrate(&mut listener, key)?);
                assert!(listener.serves(&s.mounts[1]));
                drop(backup.take());
                assert!(s.routes.migrate(&mut listener, key)?);
                assert!(listener.serves(&s.mounts[2]));
                primary = Some(ready(&s, 0, media)?);
                assert!(s.routes.migrate(&mut listener, key)?);
                assert!(listener.serves(&s.mounts[0]));
                let fresh = listen(&s)?;
                assert!(fresh.serves(&s.mounts[0]));
                drop(fresh);
                backup = Some(ready(&s, 1, media)?);
                assert!(direct.serves(&s.mounts[1]));
                assert_eq!(
                    s.metrics
                        .active_listeners
                        .load(std::sync::atomic::Ordering::Relaxed),
                    2
                );
                assert_eq!(s.global.available_permits(), 2);
            }
            let after = s.mounts[0].listener_page(None, 10)?.items.remove(0);
            assert_eq!(after.id, before.id);
            assert_eq!(after.connected_at, before.connected_at);
            assert_eq!(after.requested_mount, "/main");
            assert_eq!(after.generation, listener.generation.id);
            assert!(s.mounts[0].disconnect_listener(&after.id)?);
            assert!(listener.record.cancelled.is_cancelled());
            drop(listener);
            drop(direct);
            assert_eq!(s.global.available_permits(), 4);
            assert_eq!(
                s.metrics
                    .active_listeners
                    .load(std::sync::atomic::Ordering::Relaxed),
                0
            );
        }
        Ok(())
    }
    #[test]
    fn live_absence_codec_reservoir_and_capacity_reject_without_double_admission()
    -> Result<(), Error> {
        let s = setup(1, 3)?;
        let primary = ready(&s, 0, crate::media::Media::Mp3)?;
        let mut listener = listen(&s)?;
        drop(primary);
        assert!(!s.routes.migrate(&mut listener, Some(12))?);
        let incompatible = ready(&s, 1, crate::media::Media::Aac)?;
        assert!(!s.routes.migrate(&mut listener, Some(12))?);
        drop(incompatible);
        let mut backup = s.mounts[1].claim(SourceMetadata::default())?;
        backup.start()?;
        let mut dependent = audio(crate::media::Media::Mp3);
        for start in [0, 417, 834] {
            dependent[start + 4] = 1;
        }
        backup.publish(&dependent, &s.metrics, 16384)?;
        assert!(!s.routes.migrate(&mut listener, Some(12))?);
        backup.publish(&audio(crate::media::Media::Mp3), &s.metrics, 16384)?;
        assert!(!s.routes.migrate(&mut listener, Some(12 | 256))?);
        let held = s.mounts[1].listener(&s.global)?;
        assert!(matches!(
            s.routes.migrate(&mut listener, Some(12)),
            Err(Error::ListenerLimitReached)
        ));
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
        assert_eq!(
            s.metrics
                .listeners_connected
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
        drop(held);
        assert!(s.routes.migrate(&mut listener, Some(12))?);
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 0);
        assert_eq!(s.mounts[1].snapshot()?.active_listeners, 1);
        assert_eq!(
            s.metrics
                .listeners_connected
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
        Ok(())
    }
    #[test]
    fn live_destination_loss_admin_disconnect_drain_shutdown_and_concurrent_moves()
    -> Result<(), Error> {
        let s = setup(8, 8)?;
        let primary = ready(&s, 0, crate::media::Media::Mp3)?;
        let backup = ready(&s, 1, crate::media::Media::Mp3)?;
        let mut listeners = vec![listen(&s)?];
        let id = s.mounts[0].listener_page(None, 10)?.items.remove(0).id;
        listeners.extend((0..7).map(|_| listen(&s)).collect::<Result<Vec<_>, _>>()?);
        drop(primary);
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| -> Result<(), Error> {
            let handles: Vec<_> = listeners
                .iter_mut()
                .map(|listener| {
                    let barrier = &barrier;
                    let routes = &s.routes;
                    scope.spawn(move || {
                        barrier.wait();
                        routes.migrate(listener, Some(12))
                    })
                })
                .collect();
            for handle in handles {
                assert!(handle.join().map_err(|_| Error::StateUnavailable)??);
            }
            Ok(())
        })?;
        assert_eq!(s.mounts[1].snapshot()?.active_listeners, 8);

        let recovery = ready(&s, 0, crate::media::Media::Mp3)?;
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| -> Result<(), Error> {
            let first = &mut listeners[0];
            let barrier = &barrier;
            let migration = scope.spawn(|| {
                barrier.wait();
                s.routes.migrate(first, Some(12))
            });
            barrier.wait();
            // Cancellation can win before or after the atomic record transfer.
            assert!(Mount::disconnect_listener_any(s.mounts.to_vec(), &id)?);
            let _ = migration.join().map_err(|_| Error::StateUnavailable)??;
            Ok(())
        })?;
        assert!(listeners[0].record.cancelled.is_cancelled());
        drop(recovery);
        drop(backup);
        assert!(!s.routes.migrate(&mut listeners[1], Some(12))?);
        let _backup = ready(&s, 1, crate::media::Media::Mp3)?;
        s.mounts[1].shutdown();
        assert!(matches!(
            s.routes.migrate(&mut listeners[1], Some(12)),
            Err(Error::ShuttingDown)
        ));
        drop(listeners);
        assert_eq!(s.global.available_permits(), 8);
        assert_eq!(
            s.metrics
                .active_listeners
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        Ok(())
    }
    #[test]
    fn live_source_cancellation_races_commit_and_drain_keeps_existing_ownership()
    -> Result<(), Error> {
        for _ in 0..16 {
            let s = setup(4, 4)?;
            let primary = ready(&s, 0, crate::media::Media::Mp3)?;
            let backup = ready(&s, 1, crate::media::Media::Mp3)?;
            let _last = ready(&s, 2, crate::media::Media::Mp3)?;
            let mut listener = listen(&s)?;
            drop(primary);
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| -> Result<(), Error> {
                let barrier = &barrier;
                let migration = scope.spawn(|| {
                    barrier.wait();
                    s.routes.migrate(&mut listener, Some(12))
                });
                barrier.wait();
                drop(backup);
                assert!(migration.join().map_err(|_| Error::StateUnavailable)??);
                Ok(())
            })?;
            // Either the backup was committed before cancellation or the resolver
            // skipped its closed generation. The next resolution reaches last.
            if listener.generation.cancelled.is_cancelled() {
                assert!(s.routes.migrate(&mut listener, Some(12))?);
            }
            assert!(listener.serves(&s.mounts[2]));
            assert_eq!(
                s.metrics
                    .active_listeners
                    .load(std::sync::atomic::Ordering::Relaxed),
                1
            );
        }
        let s = setup(2, 2)?;
        let primary = ready(&s, 0, crate::media::Media::Mp3)?;
        let _backup = ready(&s, 1, crate::media::Media::Mp3)?;
        let mut listener = listen(&s)?;
        drop(primary);
        assert!(s.routes.migrate(&mut listener, Some(12))?);
        let _recovery = ready(&s, 0, crate::media::Media::Mp3)?;
        s.lifecycle.drain();
        assert!(matches!(
            s.routes.migrate(&mut listener, Some(12)),
            Err(Error::ServerDraining)
        ));
        assert!(listener.serves(&s.mounts[1]));
        assert_eq!(
            s.metrics
                .active_listeners
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        s.mounts[1].shutdown();
        drop(listener);
        assert_eq!(s.global.available_permits(), 2);
        assert_eq!(
            s.metrics
                .active_listeners
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        Ok(())
    }
    /// Real FDK-AAC ADTS headers. AAC-LC at 22.05 kHz and HE-AAC v1 at 44.1 kHz
    /// (22.05 kHz core) are byte-identical on the wire.
    const LC_22K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x80, 0x2e, 0x82, 0x44];
    const HE1_44K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x80, 0x22, 0xc2, 0x74];
    const HE2_44K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x40, 0x17, 0x22, 0x44];
    const LC_44K: [u8; 7] = [0xff, 0xf1, 0x50, 0x80, 0x22, 0xe2, 0x74];
    const LC_48K_MAIN: [u8; 7] = [0xff, 0xf1, 0x0c, 0x80, 1, 0x5f, 0xfc];
    fn aac_frames(header: [u8; 7]) -> Vec<u8> {
        let length = usize::from(header[3] & 3) << 11
            | usize::from(header[4]) << 3
            | usize::from(header[5] >> 5);
        let mut bytes = vec![0; length * 3];
        for n in 0..3 {
            bytes[n * length..n * length + 7].copy_from_slice(&header);
        }
        bytes
    }
    fn ready_aac(
        s: &Setup,
        index: usize,
        header: [u8; 7],
    ) -> Result<crate::mounts::SourceLease, Error> {
        let mut source = s.mounts[index].claim(SourceMetadata {
            media: crate::media::Media::Aac,
            ..SourceMetadata::default()
        })?;
        source.start()?;
        source.publish(&aac_frames(header), &s.metrics, 16384)?;
        Ok(source)
    }
    fn aac_key(header: [u8; 7]) -> Option<u16> {
        crate::media::transition_header(crate::media::Media::Aac, &header).map(|(_, key)| key)
    }
    #[test]
    fn fallback_moves_between_any_aac_configurations() -> Result<(), Error> {
        // (main, backup): LC 22.05 kHz <-> HE-AAC v1 44.1 kHz share one header; HE-AAC
        // v1 <-> v2, LC <-> HE, and another profile and rate all differ.
        let pairs = [
            (LC_22K, HE1_44K),
            (HE1_44K, LC_22K),
            (HE1_44K, HE2_44K),
            (HE2_44K, HE1_44K),
            (LC_44K, HE1_44K),
            (HE2_44K, LC_44K),
            (LC_48K_MAIN, HE2_44K),
            (LC_44K, LC_44K),
        ];
        for (main, backup) in pairs {
            let s = setup(4, 4)?;
            let mut primary = Some(ready_aac(&s, 0, main)?);
            let _backup = ready_aac(&s, 1, backup)?;
            let _last = ready_aac(&s, 2, backup)?;
            let mut listener = listen(&s)?;
            assert!(listener.serves(&s.mounts[0]));
            // The key comes from the frames the listener received.
            let key = aac_key(main);
            for _ in 0..3 {
                drop(primary.take());
                assert!(
                    s.routes.migrate(&mut listener, key)?,
                    "{main:02x?} -> {backup:02x?}"
                );
                assert!(listener.serves(&s.mounts[1]));
                primary = Some(ready_aac(&s, 0, main)?);
                assert!(s.routes.migrate(&mut listener, aac_key(backup))?);
                assert!(listener.serves(&s.mounts[0]));
            }
            drop(listener);
            assert_eq!(s.global.available_permits(), 4);
            assert_eq!(
                s.metrics
                    .active_listeners
                    .load(std::sync::atomic::Ordering::Relaxed),
                0
            );
        }
        Ok(())
    }
    #[test]
    fn overflow_returns_between_any_aac_configurations_and_stays_bounded() -> Result<(), Error> {
        for (main, overflow) in [(LC_22K, HE1_44K), (HE1_44K, HE2_44K), (LC_44K, HE1_44K)] {
            let s = setup_with(1, 8, true)?;
            let _main = ready_aac(&s, 0, main)?;
            let _overflow = ready_aac(&s, 1, overflow)?;
            let first = listen(&s)?;
            let mut second = listen(&s)?;
            assert!(first.serves(&s.mounts[0]) && second.serves(&s.mounts[1]));
            // No slot yet: the overflow listener stays where it is, within the limit.
            assert!(matches!(
                s.routes.migrate(&mut second, aac_key(overflow)),
                Err(Error::ListenerLimitReached)
            ));
            assert!(second.serves(&s.mounts[1]));
            assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
            drop(first);
            assert!(s.routes.migrate(&mut second, aac_key(overflow))?);
            assert!(second.serves(&s.mounts[0]));
            assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
            assert_eq!(s.mounts[1].snapshot()?.active_listeners, 0);
        }
        Ok(())
    }
    #[test]
    fn aac_and_mp3_still_never_exchange_listeners() -> Result<(), Error> {
        let s = setup(4, 4)?;
        let primary = ready(&s, 0, crate::media::Media::Mp3)?;
        let _backup = ready_aac(&s, 1, HE1_44K)?;
        let mut listener = listen(&s)?;
        drop(primary);
        assert!(!s.routes.migrate(&mut listener, Some(12))?);
        Ok(())
    }
    #[test]
    fn graph_validation_covers_missing_self_cycles_duplicates_and_canonical_paths() {
        for mounts in [
            vec![config("/a", Some("/missing"))],
            vec![config("/a", Some("/a"))],
            vec![config("/a", Some("/b")), config("/b", Some("/a"))],
            vec![
                config("/a", Some("/b")),
                config("/b", Some("/c")),
                config("/c", Some("/a")),
            ],
            vec![config("/a", None), config("/a", None)],
            vec![config("/a", Some("/b%2emp3")), config("/b.mp3", None)],
            vec![config("/a", Some("/hls/stream"))],
        ] {
            assert!(chains(&mounts).is_err());
        }
    }
    #[test]
    fn deterministic_chains_are_bounded_and_no_fallback_is_valid() -> Result<(), Error> {
        let mut mounts: Vec<_> = (0..9).map(|i| config(&format!("/m{i}"), None)).collect();
        assert_eq!(chains(&mounts)?["/m0"], ["/m0"]);
        for i in 0..7 {
            mounts[i].fallback = Some(mounts[i + 1].path.clone());
        }
        assert_eq!(chains(&mounts)?["/m0"].len(), MAX_CHAIN_MOUNTS);
        mounts[7].fallback = Some("/m8".into());
        assert!(chains(&mounts).is_err());
        Ok(())
    }
    #[test]
    fn toml_default_and_invalid_graphs_reject_before_server_binding() -> Result<(), Error> {
        let mut plain: crate::config::Config = toml::from_str(
            r#"[[mounts]]
path = "/a"
secret = "0123456789abcdef"
"#,
        )
        .map_err(|_| Error::StateUnavailable)?;
        plain.limits.max_listeners = 4;
        plain.limits.listeners_per_mount = 4;
        assert!(plain.mounts[0].fallback.is_none());
        crate::server::Server::new(plain)?;
        for targets in [
            [Some("/missing"), None],
            [Some("/a"), None],
            [Some("/b"), Some("/a")],
            [Some("/hls/live"), None],
        ] {
            let mut config = crate::config::Config {
                mounts: vec![config("/a", targets[0]), config("/b", targets[1])],
                ..crate::config::Config::default()
            };
            config.limits.max_listeners = 4;
            config.limits.listeners_per_mount = 4;
            assert!(crate::server::Server::new(config).is_err());
        }
        let mut config = crate::config::Config {
            mounts: vec![config("/a", Some("/b")), config("/b", None)],
            ..crate::config::Config::default()
        };
        config.limits.max_listeners = 4;
        config.limits.listeners_per_mount = 4;
        crate::server::Server::new(config)?;
        Ok(())
    }
    struct Setup {
        routes: Routes,
        mounts: [Arc<Mount>; 3],
        global: Arc<Semaphore>,
        metrics: Arc<Metrics>,
        lifecycle: Arc<crate::lifecycle::Lifecycle>,
    }
    fn setup(local: usize, global: usize) -> Result<Setup, Error> {
        setup_with(local, global, false)
    }
    fn setup_with(local: usize, global: usize, spill: bool) -> Result<Setup, Error> {
        let mut configs = vec![
            config("/main", Some("/backup")),
            config("/backup", Some("/last")),
            config("/last", None),
        ];
        configs[0].fallback_when_full = spill;
        configs[1].fallback_when_full = spill;
        let metrics = Arc::new(Metrics::default());
        let lifecycle = Arc::new(crate::lifecycle::Lifecycle::default());
        let mounts: [Arc<Mount>; 3] = configs
            .iter()
            .map(|config| {
                Ok(Arc::new(Mount::new(
                    config.path.clone(),
                    Limits {
                        join_bytes: 0,
                        listeners_per_mount: local,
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
        Ok(Setup {
            routes: Routes::new(&configs, &map)?,
            mounts,
            global: Arc::new(Semaphore::new(global)),
            metrics,
            lifecycle,
        })
    }
    fn listen(s: &Setup) -> Result<ListenerLease, Error> {
        s.routes.listener(
            "/main",
            &s.global,
            ConnectionInfo::default(),
            Arc::new(AtomicU64::new(0)),
            true,
        )
    }
    #[test]
    fn chain_restoration_metadata_source_loss_and_serving_ownership() -> Result<(), Error> {
        let s = setup(4, 4)?;
        assert!(matches!(listen(&s), Err(Error::NotFound)));
        let mut last = s.mounts[2].claim(SourceMetadata::default())?;
        last.start()?;
        let mut old = listen(&s)?;
        assert!(Arc::ptr_eq(&old.generation, &last.generation));
        s.mounts[2].update_title(crate::icy::block("Last track")?)?;
        assert_eq!(old.generation.title()?.1, crate::icy::block("Last track")?);
        let info = s.mounts[2].listener_page(None, 10)?.items;
        assert_eq!(info[0].mount, "/last");
        assert_eq!(info[0].serving_mount, "/last");
        assert_eq!(info[0].requested_mount, "/main");
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 0);
        assert_eq!(s.mounts[2].snapshot()?.active_listeners, 1);
        let mut primary = s.mounts[0].claim(SourceMetadata::default())?;
        primary.start()?;
        assert!(matches!(
            s.mounts[0].claim(SourceMetadata::default()),
            Err(Error::DuplicateSource)
        ));
        let fresh = listen(&s)?;
        assert!(Arc::ptr_eq(&fresh.generation, &primary.generation));
        assert!(Arc::ptr_eq(&old.generation, &last.generation));
        let bytes = b"old fallback stays on last";
        last.publish(bytes, &s.metrics, 16384)?;
        assert!(
            matches!(old.generation.read(&mut old.cursor)?, crate::ring::Read::Data(data) if data == bytes.as_slice())
        );
        drop(last);
        assert!(old.generation.cancelled.is_cancelled());
        assert!(!fresh.generation.cancelled.is_cancelled());
        assert_eq!(
            s.metrics
                .fallback_listener_admissions
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        Ok(())
    }
    #[test]
    fn uninitialized_primary_falls_back_but_capacity_and_global_limits_do_not() -> Result<(), Error>
    {
        let s = setup(1, 2)?;
        let mut unready = s.mounts[0].claim(SourceMetadata {
            media: crate::media::Media::Ogg,
            ..SourceMetadata::default()
        })?;
        unready.start()?;
        let mut backup = s.mounts[1].claim(SourceMetadata::default())?;
        backup.start()?;
        let mut last = s.mounts[2].claim(SourceMetadata::default())?;
        last.start()?;
        let first = listen(&s)?;
        assert!(Arc::ptr_eq(&first.generation, &backup.generation));
        assert!(matches!(listen(&s), Err(Error::ListenerLimitReached)));
        assert_eq!(s.mounts[2].snapshot()?.active_listeners, 0);
        let held = s
            .global
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::StateUnavailable)?;
        assert!(matches!(listen(&s), Err(Error::CapacityExhausted)));
        drop(held);
        drop(first);
        assert_eq!(s.global.available_permits(), 2);
        assert_eq!(
            s.routes
                .metadata("/main")?
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        Ok(())
    }
    #[test]
    fn full_mounts_spill_to_their_fallback_only_when_asked() -> Result<(), Error> {
        for spill in [false, true] {
            let s = setup_with(1, 8, spill)?;
            let mut sources = Vec::new();
            for mount in &s.mounts {
                let mut source = mount.claim(SourceMetadata::default())?;
                source.start()?;
                sources.push(source);
            }
            let first = listen(&s)?;
            assert!(Arc::ptr_eq(&first.generation, &sources[0].generation));
            if !spill {
                // The default is unchanged: a full mount refuses, it does not overflow.
                assert!(matches!(listen(&s), Err(Error::ListenerLimitReached)));
                continue;
            }
            let second = listen(&s)?;
            assert!(Arc::ptr_eq(&second.generation, &sources[1].generation));
            // /backup is full too and also spills, so the third lands on /last.
            let third = listen(&s)?;
            assert!(Arc::ptr_eq(&third.generation, &sources[2].generation));
            // Everything is full: the answer is "full", not "not found".
            assert!(matches!(listen(&s), Err(Error::ListenerLimitReached)));
            assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
            drop(first);
            // A freed slot is used again by the next listener.
            let again = listen(&s)?;
            assert!(Arc::ptr_eq(&again.generation, &sources[0].generation));
        }
        Ok(())
    }
    #[test]
    fn fallback_when_full_requires_a_fallback() {
        let parsed: Result<crate::config::Config, _> = toml::from_str(
            "[[mount]]\npath='/a'\nsecret='0123456789abcdef'\nfallback_when_full=true",
        );
        assert!(parsed.is_ok_and(|c| c.validate().is_err()));
    }
    #[test]
    fn concurrent_fallback_admissions_cannot_oversubscribe_or_double_count() -> Result<(), Error> {
        let s = setup(3, 5)?;
        let mut backup = s.mounts[1].claim(SourceMetadata::default())?;
        backup.start()?;
        let barrier = Arc::new(std::sync::Barrier::new(24));
        let leases = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..24)
                .map(|_| {
                    let s = &s;
                    let barrier = barrier.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        listen(s)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().map_err(|_| Error::StateUnavailable))
                .collect::<Result<Vec<_>, Error>>()
        })?
        .into_iter()
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
        assert_eq!(leases.len(), 3);
        assert_eq!(
            s.metrics
                .active_listeners
                .load(std::sync::atomic::Ordering::Relaxed),
            3
        );
        assert_eq!(
            s.metrics
                .fallback_listener_admissions
                .load(std::sync::atomic::Ordering::Relaxed),
            3
        );
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 0);
        drop(leases);
        assert_eq!(s.global.available_permits(), 5);
        assert_eq!(
            s.metrics
                .active_listeners
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        Ok(())
    }

    fn mp3_silence() -> crate::silence::Format {
        crate::silence::Format {
            media: crate::media::Media::Mp3,
            rate: 44100,
            channels: 2,
        }
    }
    async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
        for _ in 0..100 {
            if condition() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        condition()
    }
    #[tokio::test]
    async fn silence_holds_listeners_through_source_loss_and_hands_them_back() -> Result<(), Error>
    {
        let s = setup(4, 4)?;
        s.mounts[0].set_silence(Some(mp3_silence().into()));
        let primary = ready(&s, 0, crate::media::Media::Mp3)?;
        let mut listener = listen(&s)?;
        assert!(!listener.generation.silent);
        let key = Some(12);
        drop(primary);
        // The source is gone; the listener keeps its connection and moves onto silence.
        assert!(s.routes.migrate(&mut listener, key)?);
        assert!(listener.generation.silent && listener.serves(&s.mounts[0]));
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
        assert!(s.mounts[0].snapshot()?.source.is_none());
        // The silence keeps flowing in real time, as whole frames.
        let mut cursor = listener.cursor;
        let silence = listener.generation.clone();
        let mut received = 0;
        assert!(
            wait_until(|| {
                while let Ok(crate::ring::Read::Data(bytes)) = silence.read(&mut cursor) {
                    received += bytes.len();
                }
                received > 4000
            })
            .await
        );
        // It is not a source: a real one connects without a conflict and takes over.
        let live = ready(&s, 0, crate::media::Media::Mp3)?;
        assert!(s.routes.migrate(&mut listener, key)?);
        assert!(!listener.generation.silent);
        assert!(Arc::ptr_eq(&listener.generation, &live.generation));
        assert_eq!(s.mounts[0].snapshot()?.active_listeners, 1);
        // With nobody left on it, the silence stops.
        assert!(wait_until(|| silence.cancelled.is_cancelled()).await);
        // A source loss with no listeners does not start silence at all.
        drop(listener);
        drop(live);
        assert!(matches!(
            s.mounts[0].admit_listener(
                &s.global,
                ConnectionInfo::default(),
                Arc::new(AtomicU64::new(0)),
                false,
                "/main",
                false,
            ),
            Err(Error::NotFound)
        ));
        Ok(())
    }
    #[tokio::test]
    async fn silence_is_the_last_resort_and_yields_to_any_live_mount_in_the_chain()
    -> Result<(), Error> {
        let s = setup(4, 8)?;
        // Without silence an empty chain is still a 404.
        assert!(matches!(listen(&s), Err(Error::NotFound)));
        s.mounts[0].set_silence(Some(mp3_silence().into()));
        let mut quiet = listen(&s)?;
        assert!(quiet.generation.silent && quiet.serves(&s.mounts[0]));
        assert_eq!(quiet.requested_mount(), "/main");
        // A source anywhere in the chain is preferred over silence, for new and waiting listeners.
        let backup = ready(&s, 1, crate::media::Media::Mp3)?;
        let fresh = listen(&s)?;
        assert!(fresh.serves(&s.mounts[1]) && !fresh.generation.silent);
        assert!(s.routes.migrate(&mut quiet, None)?);
        assert!(quiet.serves(&s.mounts[1]) && !quiet.generation.silent);
        // Losing it sends the listener back to silence rather than away.
        drop(backup);
        assert!(s.routes.migrate(&mut quiet, Some(12))?);
        assert!(quiet.generation.silent && quiet.serves(&s.mounts[0]));
        // Turning silence off by reload releases the listeners it held.
        let held = quiet.generation.clone();
        s.mounts[0].set_silence(None);
        assert!(held.cancelled.is_cancelled());
        assert!(!s.routes.migrate(&mut quiet, None)?);
        drop(fresh);
        Ok(())
    }
    #[tokio::test]
    async fn silence_matches_the_format_of_the_last_source_heard() -> Result<(), Error> {
        let s = setup(4, 4)?;
        s.mounts[0].set_silence(Some(mp3_silence().into()));
        // AAC, 48 kHz stereo: the first frame header of `audio` is 0xff 0xf1 0x4c 0x80 ...
        let primary = ready(&s, 0, crate::media::Media::Aac)?;
        let mut listener = listen(&s)?;
        drop(primary);
        assert!(s.routes.migrate(&mut listener, Some(0))?);
        assert_eq!(
            listener.generation.metadata.media,
            crate::media::Media::Aac,
            "silence follows the stream, not the configured default"
        );
        let mut cursor = listener.cursor;
        let silence = listener.generation.clone();
        let mut first = Vec::new();
        assert!(
            wait_until(|| {
                if let Ok(crate::ring::Read::Data(bytes)) = silence.read(&mut cursor) {
                    first.extend_from_slice(&bytes);
                }
                first.len() >= 7
            })
            .await
        );
        let header: [u8; 7] = first[..7].try_into().map_err(|_| Error::StateUnavailable)?;
        assert_eq!(
            crate::silence::Format::of_stream(crate::media::Media::Aac, &header),
            Some(crate::silence::Format {
                media: crate::media::Media::Aac,
                rate: 48000,
                channels: 2,
            })
        );
        Ok(())
    }

    /// A fallback "file": one second and a bit of 48 kHz mono MP3 whose frames carry a marker,
    /// so a listener can tell it from generated silence.
    fn marked_file() -> Result<Arc<crate::silence::Track>, Error> {
        let mut generator = crate::silence::Generator::new(crate::silence::Format {
            media: crate::media::Media::Mp3,
            rate: 48000,
            channels: 1,
        })?;
        let mut data = Vec::new();
        for _ in 0..60 {
            generator.frame(&mut data);
        }
        // Frame 0 is at offset 0; stamp a marker into every frame's payload tail.
        let mut at = 0;
        while at + 7 <= data.len() {
            let header: [u8; 7] = data[at..at + 7]
                .try_into()
                .map_err(|_| Error::StateUnavailable)?;
            let Some((length, _)) =
                crate::media::transition_header(crate::media::Media::Mp3, &header)
            else {
                break;
            };
            data[at + length - 1] = 0x5a;
            at += length;
        }
        Ok(Arc::new(crate::silence::Track::parse(data)?))
    }
    #[tokio::test]
    async fn a_fallback_file_plays_in_a_loop_until_a_stream_of_another_kind_was_heard()
    -> Result<(), Error> {
        let s = setup(4, 4)?;
        let track = marked_file()?;
        s.mounts[0].set_silence(Some(crate::silence::Setting {
            format: mp3_silence(),
            track: Some(track.clone()),
        }));
        // Nothing heard yet: the file plays.
        let quiet = listen(&s)?;
        assert!(quiet.generation.silent);
        let mut cursor = quiet.cursor;
        let silence = quiet.generation.clone();
        let mut played = Vec::new();
        assert!(
            wait_until(|| {
                while let Ok(crate::ring::Read::Data(bytes)) = silence.read(&mut cursor) {
                    played.extend_from_slice(&bytes);
                }
                played.len() > 3000
            })
            .await
        );
        let header: [u8; 7] = played[..7]
            .try_into()
            .map_err(|_| Error::StateUnavailable)?;
        assert_eq!(
            crate::silence::Format::of_stream(crate::media::Media::Mp3, &header),
            Some(track.format),
            "48 kHz mono: the file's own format, not the configured silence"
        );
        assert!(played.contains(&0x5a), "the file's own bytes are played");
        drop(quiet);
        // An AAC stream was heard: the MP3 file cannot stand in for it, so silence is generated.
        let primary = ready(&s, 0, crate::media::Media::Aac)?;
        let mut listener = listen(&s)?;
        drop(primary);
        assert!(s.routes.migrate(&mut listener, Some(0))?);
        assert_eq!(listener.generation.metadata.media, crate::media::Media::Aac);
        Ok(())
    }
}
