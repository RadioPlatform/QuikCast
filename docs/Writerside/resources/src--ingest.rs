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
    let mount = runtime.mounts.get(&head.path).ok_or(Error::NotFound)?;
    let settings = config.mounts.get(&head.path).ok_or(Error::NotFound)?;
    if let Err(reason) = settings.source_access.evaluate(head.connection.client_ip) {
        crate::observability::add(&runtime.metrics.source_access_denied_ip, 1);
        tracing::debug!(mount = %head.path, ?reason, "source access rejected");
        return Err(Error::SourceAccessDenied);
    }
    let start = Instant::now();
    let authenticated = settings.credential.accepts(head.headers.get(AUTHORIZATION));
    runtime.metrics.auth_duration(start.elapsed());
    if !authenticated {
        crate::observability::add(&runtime.metrics.source_auth_denials, 1);
        return Err(Error::Unauthorized);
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
    metadata.media = media;
    metadata.connection = head.connection.clone();
    mount.claim(metadata).inspect_err(|error| {
        if matches!(error, Error::DuplicateSource) {
            crate::observability::add(&runtime.metrics.source_conflicts, 1);
        }
    })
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
    drop(config);
    let reply = if head.expect {
        b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\nHTTP/1.0 200 OK\r\n\r\n".as_slice()
    } else {
        b"HTTP/1.0 200 OK\r\n\r\n".as_slice()
    };
    tokio::select! {
        biased;
        _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Ok(());},
        _=lease.generation.cancelled.cancelled()=>return Ok(()),
        result=timeout(Duration::from_millis(runtime.limits.write_timeout_ms),io.write_all(reply))=>{
            result.map_err(|_|Error::ClientDisconnected)??;
        }
    }
    lease.start()?;
    drop(head);
    let mut buffer = [0_u8; CHUNK_BYTES];
    let capacity = runtime.limits.ring_bytes.min(CHUNK_BYTES);
    loop {
        let read = tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Ok(());},
        _=lease.generation.cancelled.cancelled()=>return Ok(()),
            result=timeout(Duration::from_millis(runtime.limits.source_timeout_ms),io.read(&mut buffer[..capacity]))=>{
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
    drop(config);
    lease.start()?;
    loop {
        let frame = tokio::select! {
            biased;
            _=runtime.shutdown.cancelled()=>{lease.reason=DisconnectReason::Shutdown;return Err(Error::ShuttingDown);},
            _=lease.generation.cancelled.cancelled()=>return Ok(()),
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
        if let Ok(data) = frame.into_data()
            && let Err(error) = publish(&mut lease, &data, runtime)
        {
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
        let mount = runtime.mounts.get("/radio").ok_or(Error::NotFound)?;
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
