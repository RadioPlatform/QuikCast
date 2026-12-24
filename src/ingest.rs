use crate::{
    config::CHUNK_BYTES,
    error::{DisconnectReason, Error},
    mounts::SourceLease,
    protocol::{Head, SourceMetadata},
    server::Runtime,
    transport::PrefixIo,
};
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

pub(crate) fn admit(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<SourceLease, Error> {
    if runtime.shutdown.is_cancelled() {
        return Err(Error::ShuttingDown);
    }
    runtime.lifecycle.admit()?;
    let settings = config.mounts.get(&head.path);
    let credential = if let Some(settings) = settings {
        if let Err(reason) = settings.source_access.evaluate(head.connection.client_ip) {
            crate::observability::add(&runtime.metrics.source_access_denied_ip, 1);
            tracing::debug!(mount = %head.path, ?reason, "source access rejected");
            return Err(Error::SourceAccessDenied);
        }
        &settings.credential
    } else {
        if !crate::protocol::valid_mount_path(&head.path)? || !config.allow_dynamic_mounts {
            return Err(Error::NotFound);
        }
        config
            .source_credential
            .as_ref()
            .ok_or(Error::Unauthorized)?
    };
    if let Some(rules) = &config.rules
        && let Some(ip) = head.connection.client_ip
    {
        let started = Instant::now();
        let live = crate::server::LiveView {
            runtime,
            ip,
            mount: &head.path,
            windows: &[],
            rates: [1; crate::rules::rates_capacity()],
        };
        let visit = crate::rules::Visit {
            ip,
            mount: &head.path,
            kind: crate::rules::Kind::Source,
            headers: &head.headers,
            query: &head.query,
        };
        let request = crate::rules::Request::new(visit, &config.access, &live);
        let outcome = rules.source.evaluate(&request, |_, _| {});
        let (verdict, logged) = (outcome.verdict, outcome.logged);
        let metrics = &runtime.metrics;
        crate::observability::add(&metrics.rules_evaluations, 1);
        crate::observability::add(
            &metrics.rules_evaluation_nanoseconds,
            u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
        );
        crate::observability::add(&metrics.rules_logged, u64::from(logged));
        if !verdict.allowed() {
            crate::observability::add(&metrics.rules_source_denied, 1);
            tracing::debug!(mount = %head.path, remote_ip = %ip, decision = %verdict.describe(), "source refused by rules file");
            return Err(Error::SourceAccessDenied);
        }
    }
    let start = Instant::now();
    let login = login(
        head,
        runtime,
        config,
        credential,
        login_scope(config, &head.path),
    );
    runtime.metrics.auth_duration(start.elapsed());
    if let Err(error) = login {
        crate::observability::add(&runtime.metrics.source_auth_denials, 1);
        return Err(error);
    }
    if config.relays.contains_key(&head.path) {
        crate::observability::add(&runtime.metrics.source_conflicts, 1);
        return Err(Error::DuplicateSource);
    }
    let content_type = head.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let media = content_type
        .and_then(crate::media::Media::parse)
        .ok_or(Error::UnsupportedMedia)?;
    let mut metadata = SourceMetadata::from_headers(&head.headers)?;
    // Station defaults fill only what the encoder did not send. A listed mount's own keys
    // are already laid over the server-wide ones.
    let defaults = settings.map_or(&config.source_defaults, |s| &s.station_defaults);
    for (name, value) in defaults {
        if !metadata.headers.contains_key(name) {
            metadata.headers.insert(name.clone(), value.clone());
        }
    }
    if metadata
        .headers
        .values()
        .map(|v| v.as_bytes().len())
        .sum::<usize>()
        > 8202
    {
        return Err(Error::HeadersTooLarge);
    }
    if let Some(cap) = bitrate_cap(config, &head.path)
        && metadata
            .station()
            .declared_bitrate_kbps
            .is_some_and(|declared| declared > cap)
    {
        tracing::debug!(mount = %head.path, cap_kbps = cap, "source declares a bitrate over the limit");
        return Err(Error::BitrateLimit);
    }
    metadata.media = media;
    metadata.connection = head.connection.clone();
    let admission = if settings.is_some() {
        runtime
            .mounts()
            .get(&head.path)
            .ok_or(Error::NotFound)?
            .claim(metadata)
    } else {
        runtime.dynamic_mounts.claim(&head.path, metadata, runtime)
    };
    admission.inspect_err(|error| {
        if matches!(error, Error::DuplicateSource) {
            crate::observability::add(&runtime.metrics.source_conflicts, 1);
        }
    })
}

/// What failed logins on a mount are counted under. Mounts that encoders create share one
/// password, so they share one budget; otherwise a new name would mean new guesses.
pub(crate) fn login_scope<'a>(config: &crate::reload::Snapshot, mount: &'a str) -> &'a str {
    if config.mounts.contains_key(mount) {
        mount
    } else {
        ""
    }
}

/// Check a source login. A request without credentials, or for another user, is refused but
/// not counted: encoders and players often ask once before sending a password.
pub(crate) fn login(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    credential: &crate::auth::Credential,
    scope: &str,
) -> Result<(), Error> {
    if !credential.names_user(head.headers.get(AUTHORIZATION)) {
        return Err(Error::Unauthorized);
    }
    runtime
        .source_failures
        .login(scope, head, config, credential)
}

/// The bitrate limit in kbit/s that applies to a mount, if any.
pub(crate) fn bitrate_cap(config: &crate::reload::Snapshot, path: &str) -> Option<u32> {
    match config.mounts.get(path) {
        Some(settings) => settings.max_bitrate_kbps,
        None => config.default_max_bitrate_kbps,
    }
}

/// Measures what a source actually sends, so a limit holds even when the encoder omits or
/// misstates its bitrate. Bytes are counted in tumbling windows; a window may use up to
/// `HEADROOM_PERCENT` over the limit, and a burst of two windows' allowance inside one window
/// (an encoder flushing its buffer on connect) is tolerated before the source is cut.
pub(crate) struct RateGuard {
    allowed_per_window: u64,
    window: Duration,
    window_start: Instant,
    window_bytes: u64,
}

impl RateGuard {
    const WINDOW: Duration = Duration::from_secs(10);
    const HEADROOM_PERCENT: u64 = 115;

    pub(crate) fn new(cap_kbps: u32, now: Instant) -> Self {
        Self::with_window(cap_kbps, Self::WINDOW, now)
    }

    fn with_window(cap_kbps: u32, window: Duration, now: Instant) -> Self {
        // kbit/s to bytes/s is 125.
        let per_second = u64::from(cap_kbps) * 125;
        let allowed = per_second.saturating_mul(window.as_millis() as u64) / 1000;
        Self {
            allowed_per_window: allowed.saturating_mul(Self::HEADROOM_PERCENT) / 100,
            window,
            window_start: now,
            window_bytes: 0,
        }
    }

    /// Record bytes just read; true when the source is over its limit.
    pub(crate) fn exceeded(&mut self, now: Instant, bytes: usize) -> bool {
        self.window_bytes = self.window_bytes.saturating_add(bytes as u64);
        if self.window_bytes > self.allowed_per_window.saturating_mul(2) {
            return true;
        }
        if now.duration_since(self.window_start) >= self.window {
            let over = self.window_bytes > self.allowed_per_window;
            self.window_start = now;
            self.window_bytes = 0;
            return over;
        }
        false
    }
}

fn publish(lease: &mut SourceLease, data: &[u8], runtime: &Runtime) -> Result<(), Error> {
    lease.publish(
        data,
        &runtime.metrics,
        runtime.limits.ring_bytes.min(CHUNK_BYTES),
    )
}

fn failure_reason(error: &Error) -> DisconnectReason {
    match error {
        Error::SourceTimeout => DisconnectReason::SourceTimeout,
        Error::Io(_) | Error::ClientDisconnected => DisconnectReason::SourceDisconnected,
        Error::Http(_) | Error::MalformedRequest | Error::MalformedMedia | Error::FlacLimit(_) => {
            DisconnectReason::MalformedInput
        }
        Error::ShuttingDown => DisconnectReason::Shutdown,
        _ => DisconnectReason::InternalFault,
    }
}

pub(crate) async fn raw(
    mut io: PrefixIo,
    head: Head,
    runtime: Arc<Runtime>,
    config: Arc<crate::reload::Snapshot>,
) -> Result<(), Error> {
    let mut lease = match admit(&head, &runtime, &config) {
        Ok(lease) => lease,
        Err(error) => {
            runtime.metrics.rejected(&error);
            crate::server::write_error(&mut io, &error, runtime.limits.write_timeout_ms).await?;
            return Ok(());
        }
    };
    let mut guard = bitrate_cap(&config, &head.path).map(|cap| RateGuard::new(cap, Instant::now()));
    drop(config);
    let reply = if head.expect {
        b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\nHTTP/1.0 200 OK\r\n\r\n".as_slice()
    } else {
        b"HTTP/1.0 200 OK\r\n\r\n".as_slice()
    };
    tokio::select! {
        biased;
        _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Ok(());},
        _=lease.generation.cancelled.cancelled()=>{lease.note_shutdown(&runtime);return Ok(());},
        result=timeout(Duration::from_millis(runtime.limits.write_timeout_ms),io.write_all(reply))=>{
            result.map_err(|_|Error::ClientDisconnected)??;
        }
    }
    lease.start()?;
    drop(head);
    // Heap, not stack: an array here lives in this future, which `server::handle` inlines,
    // so every listener's task would reserve these bytes for its whole lifetime.
    let capacity = runtime.limits.ring_bytes.min(CHUNK_BYTES);
    let mut buffer = vec![0_u8; capacity];
    loop {
        let read = tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Ok(());},
        _=lease.generation.cancelled.cancelled()=>{lease.note_shutdown(&runtime);return Ok(());},
            result=timeout(Duration::from_millis(runtime.limits.source_timeout_ms),io.read(&mut buffer))=>{
                match result {
                    Ok(Ok(read))=>read,
                    Ok(Err(error))=>{lease.reason=DisconnectReason::SourceDisconnected;return Err(error.into());},
                    Err(_)=>{lease.reason=DisconnectReason::SourceTimeout;return Err(Error::SourceTimeout);},
                }
            }
        };
        if read == 0 {
            return lease.finish();
        }
        if let Some(guard) = &mut guard
            && guard.exceeded(Instant::now(), read)
        {
            lease.reason = DisconnectReason::BitrateLimit;
            return Err(Error::BitrateLimit);
        }
        if let Err(error) = publish(&mut lease, &buffer[..read], &runtime) {
            lease.reason = failure_reason(&error);
            return Err(error);
        }
    }
}

pub(crate) async fn framed(
    mut body: Incoming,
    head: &Head,
    runtime: &Runtime,
    config: Arc<crate::reload::Snapshot>,
) -> Result<(), Error> {
    let mut lease = admit(head, runtime, &config)?;
    let mut guard = bitrate_cap(&config, &head.path).map(|cap| RateGuard::new(cap, Instant::now()));
    drop(config);
    lease.start()?;
    loop {
        let frame = tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Err(Error::ShuttingDown);},
            _=lease.generation.cancelled.cancelled()=>{lease.note_shutdown(runtime);return Ok(());},
            result=timeout(Duration::from_millis(runtime.limits.source_timeout_ms),body.frame())=>{
                match result {Ok(frame)=>frame,Err(_)=>{lease.reason=DisconnectReason::SourceTimeout;return Err(Error::SourceTimeout);}}
            }
        };
        let Some(frame) = frame else {
            return lease.finish();
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => {
                lease.reason = DisconnectReason::MalformedInput;
                return Err(error.into());
            }
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if let Some(guard) = &mut guard
            && guard.exceeded(Instant::now(), data.len())
        {
            lease.reason = DisconnectReason::BitrateLimit;
            return Err(Error::BitrateLimit);
        }
        if let Err(error) = publish(&mut lease, &data, runtime) {
            lease.reason = failure_reason(&error);
            return Err(error);
        }
    }
}

#[cfg(test)]
mod source_access_tests {
    use super::*;
    use crate::{config::Config, protocol::parse, server::Server};
    use std::sync::atomic::Ordering;
    #[test]
    fn denied_ingest_has_no_authentication_generation_or_media_resources()
    -> Result<(), Box<dyn std::error::Error>> {
        let config: Config = toml::from_str(
            "[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.source_access]\nip_allow=['192.0.2.0/24']\nip_deny=['192.0.2.10']",
        )?;
        let server = Server::new(config)?;
        let runtime = &server.runtime;
        let mount = runtime.mount("/radio")?.ok_or(Error::NotFound)?;
        for media in ["audio/mpeg", "audio/aac", "audio/ogg", "audio/flac"] {
            let mut head = parse(
                format!("PUT /radio HTTP/1.1\r\nHost: x\r\nContent-Type: {media}\r\n\r\n")
                    .as_bytes(),
            )?;
            head.connection.client_ip = Some("192.0.2.10".parse()?);
            for _ in 0..3 {
                assert!(matches!(
                    admit(&head, runtime, &runtime.config.load()),
                    Err(Error::SourceAccessDenied)
                ));
                assert!(mount.snapshot()?.source.is_none());
                assert_eq!(mount.snapshot()?.active_listeners, 0);
                assert_eq!(runtime.metrics.active_sources.load(Ordering::Relaxed), 0);
                assert_eq!(
                    runtime.metrics.source_connections.load(Ordering::Relaxed),
                    0
                );
                assert_eq!(runtime.metrics.audio_allocated.load(Ordering::Relaxed), 0);
            }
        }
        let snapshot = runtime.metrics.render(true);
        assert_eq!(
            runtime
                .metrics
                .authentication_failures
                .load(Ordering::Relaxed),
            0
        );
        assert!(snapshot.contains("source_auth_duration_seconds_count 0\n"));
        assert_eq!(
            runtime
                .metrics
                .source_access_denied_ip
                .load(Ordering::Relaxed),
            12
        );
        let mut head = parse(b"PUT /radio HTTP/1.1\r\nHost: x\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic c291cmNlOjAxMjM0NTY3ODlhYmNkZWY=\r\n\r\n")?;
        head.connection.client_ip = Some("192.0.2.11".parse()?);
        let lease = admit(&head, runtime, &runtime.config.load())?;
        // No failed ACL attempt advanced the source generation or exhausted either slot.
        assert_eq!(lease.generation.id, 1);
        drop(lease);
        assert!(mount.snapshot()?.source.is_none());
        assert_eq!(runtime.metrics.audio_allocated.load(Ordering::Relaxed), 0);
        Ok(())
    }
}

#[cfg(test)]
mod dynamic_tests {
    use super::*;
    use crate::{config::Config, protocol::parse, server::Server};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::sync::{Barrier, atomic::Ordering};
    type ResultTest = Result<(), Box<dyn std::error::Error>>;
    const SECRET: &str = "global-source-secret-0123456789";
    fn config() -> Result<Config, toml::de::Error> {
        toml::from_str(&format!(
            "[sources]\nallow_dynamic_mounts=true\nusername='global'\nsecret='{SECRET}'\n[sources.defaults]\nname='Default'\ndescription='Description'\ngenre='Genre'\nurl='https://example.com'\npublic=true\n[limits]\nmax_connections=16\nmax_handshakes=4\nmax_listeners=2\nlisteners_per_mount=1\njoin_bytes=0\n[[mounts]]\npath='/static'\nusername='local'\nsecret='local-secret-0123456789'\n[[mounts]]\npath='/inherited'"
        ))
    }
    fn head(path: &str, user: &str, secret: &str, extra: &str) -> Result<Head, Error> {
        parse(format!("PUT {path} HTTP/1.1\r\nHost: x\r\nContent-Type: audio/mpeg\r\nAuthorization: Basic {}\r\n{extra}\r\n", STANDARD.encode(format!("{user}:{secret}"))).as_bytes())
    }
    #[test]
    fn precedence_authentication_paths_and_metadata() -> ResultTest {
        let server = Server::new(config()?)?;
        let r = &server.runtime;
        let c = r.config.load_full();
        for path in ["/dance", "/static"] {
            assert!(matches!(
                admit(&head(path, "global", "wrong", "")?, r, &c),
                Err(Error::Unauthorized)
            ));
        }
        assert!(r.dynamic_mounts.all()?.is_empty());
        assert!(matches!(
            admit(&head("/static", "global", SECRET, "")?, r, &c),
            Err(Error::Unauthorized)
        ));
        let explicit = admit(
            &head("/static", "local", "local-secret-0123456789", "")?,
            r,
            &c,
        )?;
        assert_eq!(explicit.generation.metadata.headers["icy-genre"], "Genre");
        assert!(
            !r.mount("/static")?
                .ok_or(Error::NotFound)?
                .snapshot()?
                .dynamic
        );
        let inherited = admit(&head("/inherited", "global", SECRET, "")?, r, &c)?;
        assert_eq!(inherited.generation.metadata.headers["icy-name"], "Default");
        drop((explicit, inherited));
        for path in [
            "/",
            "/api",
            "/api/x",
            "/admin/x",
            "/internal/x",
            "/health",
            "/metrics",
            "/hls/x",
            "/ui/x",
            "/console/x",
        ] {
            assert!(matches!(
                admit(&head(path, "global", SECRET, "")?, r, &c),
                Err(Error::NotFound)
            ));
        }
        for path in ["/a//b", "/a/../b", "/bad%2fpath", "/bad%zz"] {
            assert!(head(path, "global", SECRET, "").is_err());
        }
        let source = admit(&head("/dance", "global", SECRET, "")?, r, &c)?;
        let defaults = &source.generation.metadata.headers;
        for (field, value) in [
            ("icy-name", "Default"),
            ("icy-description", "Description"),
            ("icy-genre", "Genre"),
            ("icy-url", "https://example.com"),
            ("icy-pub", "1"),
        ] {
            assert_eq!(
                defaults.get(field).and_then(|v| v.to_str().ok()),
                Some(value)
            );
        }
        drop(source);
        for (input, output, value) in [
            ("ice-name", "icy-name", "Live"),
            ("ice-description", "icy-description", "New"),
            ("ice-genre", "icy-genre", "Dance"),
            ("ice-url", "icy-url", "https://new.example"),
            ("ice-public", "icy-pub", "0"),
        ] {
            let source = admit(
                &head(
                    "/dance",
                    "global",
                    SECRET,
                    &format!("{input}: {value}\r\nlistener_limit: 999\r\n"),
                )?,
                r,
                &c,
            )?;
            assert_eq!(
                source
                    .generation
                    .metadata
                    .headers
                    .get(output)
                    .and_then(|v| v.to_str().ok()),
                Some(value)
            );
            if output != "icy-name" {
                assert_eq!(source.generation.metadata.headers["icy-name"], "Default");
            }
            assert_eq!(
                r.mount("/dance")?
                    .ok_or(Error::NotFound)?
                    .snapshot()?
                    .effective_listener_limit,
                1
            );
        }
        assert!(r.dynamic_mounts.all()?.is_empty());
        // A declared mount fills the same gaps, and only the gaps.
        let source = admit(
            &head(
                "/static",
                "local",
                "local-secret-0123456789",
                "ice-description: Own\r\nice-genre:  \r\n",
            )?,
            r,
            &c,
        )?;
        let headers = &source.generation.metadata.headers;
        assert_eq!(headers["icy-description"], "Own");
        assert_eq!(headers["icy-genre"], "Genre");
        assert_eq!(headers["icy-url"], "https://example.com");
        assert_eq!(headers["icy-pub"], "1");
        drop(source);
        // Encoder values and defaults are bounded together.
        let long = format!("ice-url: {}\r\n", "x".repeat(8180));
        assert!(matches!(
            admit(
                &head("/static", "local", "local-secret-0123456789", &long)?,
                r,
                &c
            ),
            Err(Error::HeadersTooLarge)
        ));
        Ok(())
    }
    #[test]
    fn station_headers_prefer_encoder_then_mount_then_defaults() -> ResultTest {
        let server = Server::new(toml::from_str(&format!(
            "[sources]\nallow_dynamic_mounts=true\nsecret='{SECRET}'\n[sources.defaults]\nname='Default'\ndescription='Server'\ngenre='Various'\n[[mounts]]\npath='/own'\ndescription='Today’s café mix'\ngenre='Électro'\n[[mounts]]\npath='/half'\ngenre='Jazz'\n[[mounts]]\npath='/empty'\ndescription=''"
        ))?)?;
        let r = &server.runtime;
        let c = r.config.load_full();
        for (path, extra, description, genre) in [
            ("/own", "", "Today’s café mix", "Électro"),
            (
                "/own",
                "ice-description: Live\r\nice-genre: Talk\r\n",
                "Live",
                "Talk",
            ),
            ("/own", "ice-genre: Talk\r\n", "Today’s café mix", "Talk"),
            ("/half", "", "Server", "Jazz"),
            ("/empty", "", "Server", "Various"),
            // Mount keys belong to their mount only.
            ("/dynamic", "", "Server", "Various"),
        ] {
            let source = admit(&head(path, "source", SECRET, extra)?, r, &c)?;
            let headers = &source.generation.metadata.headers;
            assert_eq!(headers["icy-name"], "Default", "{path}");
            assert_eq!(headers["icy-description"], description, "{path} {extra}");
            assert_eq!(headers["icy-genre"], genre, "{path} {extra}");
        }
        // Encoder, mount and default values are bounded together.
        let long = format!("ice-url: {}\r\n", "x".repeat(8180));
        assert!(matches!(
            admit(&head("/own", "source", SECRET, &long)?, r, &c),
            Err(Error::HeadersTooLarge)
        ));
        Ok(())
    }
    #[test]
    fn simultaneous_creation_publication_cleanup_and_listener_capacity() -> ResultTest {
        let server = Server::new(config()?)?;
        let r = &server.runtime;
        let barrier = Arc::new(Barrier::new(4));
        let mut claims = Vec::new();
        std::thread::scope(|scope| -> Result<(), Error> {
            let mut tasks = Vec::new();
            for _ in 0..4 {
                let barrier = barrier.clone();
                tasks.push(scope.spawn(move || {
                    barrier.wait();
                    admit(&head("/race", "global", SECRET, "")?, r, &r.config.load())
                }));
            }
            for task in tasks {
                claims.push(task.join().map_err(|_| Error::StateUnavailable)?);
            }
            Ok(())
        })?;
        assert_eq!(claims.iter().filter(|c| c.is_ok()).count(), 1);
        assert!(
            claims
                .iter()
                .filter(|c| c.is_err())
                .all(|c| matches!(c, Err(Error::DuplicateSource)))
        );
        let mut source = claims
            .into_iter()
            .find_map(Result::ok)
            .ok_or(Error::NotFound)?;
        let mount = r.mount("/race")?.ok_or(Error::NotFound)?;
        let global = Arc::new(tokio::sync::Semaphore::new(1));
        assert!(matches!(mount.listener(&global), Err(Error::NotFound)));
        source.start()?;
        let listener = mount.listener(&global)?;
        assert!(matches!(
            mount.listener(&Arc::new(tokio::sync::Semaphore::new(1))),
            Err(Error::ListenerLimitReached)
        ));
        let mut other = admit(&head("/other", "global", SECRET, "")?, r, &r.config.load())?;
        other.start()?;
        let other_mount = r.mount("/other")?.ok_or(Error::NotFound)?;
        assert!(matches!(
            other_mount.listener(&global),
            Err(Error::CapacityExhausted)
        ));
        source.publish(b"exact audio", &r.metrics, 4096)?;
        let mut cursor = listener.cursor;
        match listener.generation.read(&mut cursor)? {
            crate::ring::Read::Data(data) => assert_eq!(data.as_ref(), b"exact audio"),
            _ => return Err("missing published audio".into()),
        }
        let old_generation = source.generation.id;
        drop(source);
        assert!(listener.generation.cancelled.is_cancelled());
        assert!(r.mount("/race")?.is_some());
        assert!(matches!(mount.listener(&global), Err(Error::NotFound)));
        drop(listener);
        assert!(r.mount("/race")?.is_none());
        let fresh = admit(&head("/race", "global", SECRET, "")?, r, &r.config.load())?;
        assert!(fresh.generation.id > old_generation);
        assert!(!Arc::ptr_eq(
            &mount,
            &r.mount("/race")?.ok_or(Error::NotFound)?
        ));
        assert_eq!(
            fresh.generation.snapshot("connecting")?.ring.retained_bytes,
            0
        );
        drop((fresh, other, mount, other_mount));
        assert_eq!(global.available_permits(), 1);
        assert!(r.dynamic_mounts.all()?.is_empty());
        assert_eq!(r.metrics.active_sources.load(Ordering::Relaxed), 0);
        assert_eq!(r.metrics.active_listeners.load(Ordering::Relaxed), 0);
        assert_eq!(r.metrics.audio_allocated.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[test]
    fn merged_metadata_is_bounded_before_runtime_allocation() -> ResultTest {
        let server = Server::new(config()?)?;
        let r = &server.runtime;
        let request = head(
            "/large",
            "global",
            SECRET,
            &format!("ice-name: {}\r\n", "x".repeat(8192)),
        )?;
        assert!(matches!(
            admit(&request, r, &r.config.load()),
            Err(Error::HeadersTooLarge)
        ));
        assert!(r.dynamic_mounts.all()?.is_empty());
        assert_eq!(r.metrics.audio_allocated.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[test]
    fn budget_exhaustion_holds_reservation_until_last_generation_reference() -> ResultTest {
        let mut c = config()?;
        let mut low = 0;
        let mut high = c.limits.retained_audio_budget;
        while low < high {
            let mid = low + (high - low) / 2;
            c.limits.retained_audio_budget = mid;
            if c.limits
                .dynamic_capacity(c.mounts.len())
                .is_ok_and(|n| n >= 1)
            {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        c.limits.retained_audio_budget = low;
        let server = Server::new(c)?;
        let r = &server.runtime;
        let source = admit(&head("/one", "global", SECRET, "")?, r, &r.config.load())?;
        let retained = source.generation.clone();
        assert!(matches!(
            admit(&head("/two", "global", SECRET, "")?, r, &r.config.load()),
            Err(Error::CapacityExhausted)
        ));
        drop(source);
        assert!(r.dynamic_mounts.all()?.is_empty());
        assert!(matches!(
            admit(&head("/two", "global", SECRET, "")?, r, &r.config.load()),
            Err(Error::CapacityExhausted)
        ));
        drop(retained);
        let source = admit(&head("/two", "global", SECRET, "")?, r, &r.config.load())?;
        drop(source);
        assert!(r.dynamic_mounts.all()?.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod rate_guard_tests {
    use super::*;

    #[test]
    fn steady_rate_at_the_limit_is_allowed_and_a_sustained_excess_is_not() {
        let start = Instant::now();
        // 8 kbit/s is 1,000 B/s: 10,000 B per 10 s window, 11,500 with headroom.
        let mut guard = RateGuard::new(8, start);
        for second in 1..=30 {
            let now = start + Duration::from_secs(second);
            assert!(!guard.exceeded(now, 1000), "second {second}");
        }
        let mut guard = RateGuard::new(8, start);
        let mut tripped = false;
        for second in 1..=30 {
            // 1,300 B/s is 30% over the limit.
            tripped |= guard.exceeded(start + Duration::from_secs(second), 1300);
        }
        assert!(tripped);
    }

    #[test]
    fn a_connect_burst_inside_two_windows_of_allowance_is_tolerated() {
        let start = Instant::now();
        let mut guard = RateGuard::new(8, start);
        // 20 KB at once is under 2 x 11,500; the rest of the window is quiet.
        assert!(!guard.exceeded(start, 20_000));
        assert!(!guard.exceeded(start + Duration::from_secs(9), 0));
        // It averages above the allowance, so the window closes as a violation.
        assert!(guard.exceeded(start + Duration::from_secs(10), 0));
        // A flood far past the burst allowance trips at once.
        let mut guard = RateGuard::new(8, start);
        assert!(guard.exceeded(start, 24_000));
    }
}
