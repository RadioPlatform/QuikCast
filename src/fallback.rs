//! Startup-validated, admission-time continuous mount routing. No live migration.
use crate::{
    client::ConnectionInfo,
    config::MountConfig,
    error::Error,
    mounts::{ListenerLease, Mount},
    protocol::canonical_path,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::AtomicU64},
};
use tokio::sync::Semaphore;

/// Includes the requested mount: at most seven fallback edges.
pub(crate) const MAX_CHAIN_MOUNTS: usize = 8;

pub(crate) fn chains(mounts: &[MountConfig]) -> Result<HashMap<String, Vec<String>>, Error> {
    let graph: HashMap<_, _> = mounts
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
    let mut result = HashMap::with_capacity(mounts.len());
    for mount in mounts {
        let mut seen = HashSet::new();
        let mut chain = Vec::new();
        let mut next = Some(mount.path.as_str());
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
        result.insert(mount.path.clone(), chain);
    }
    Ok(result)
}

pub(crate) struct Routes {
    chains: HashMap<String, Vec<Arc<Mount>>>,
}
impl Routes {
    pub(crate) fn new(
        config: &[MountConfig],
        mounts: &HashMap<String, Arc<Mount>>,
    ) -> Result<Self, Error> {
        let chains = chains(config)?
            .into_iter()
            .map(|(path, chain)| {
                let chain = chain
                    .iter()
                    .map(|p| mounts.get(p).cloned().ok_or(Error::StateUnavailable))
                    .collect::<Result<_, _>>()?;
                Ok((path, chain))
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self { chains })
    }
    pub(crate) fn listener(
        &self,
        requested: &str,
        global: &Arc<Semaphore>,
        connection: ConnectionInfo,
        bytes: Arc<AtomicU64>,
        icy: bool,
    ) -> Result<ListenerLease, Error> {
        for mount in self.chains.get(requested).ok_or(Error::NotFound)? {
            match mount.listener_with_context(
                global,
                connection.clone(),
                bytes.clone(),
                icy,
                requested,
            ) {
                Err(Error::NotFound) => continue,
                result => return result,
            }
        }
        Err(Error::NotFound)
    }
    pub(crate) fn metadata(&self, requested: &str) -> Result<http::HeaderMap, Error> {
        for mount in self.chains.get(requested).ok_or(Error::NotFound)? {
            match mount.metadata() {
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
            listener_auth: Default::default(),
        }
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
    }
    fn setup(local: usize, global: usize) -> Result<Setup, Error> {
        let configs = vec![
            config("/main", Some("/backup")),
            config("/backup", Some("/last")),
            config("/last", None),
        ];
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
}
