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

pub(crate) fn admit(head: &Head, runtime: &Runtime) -> Result<SourceLease, Error> {
    if runtime.shutdown.is_cancelled() {
        return Err(Error::ShuttingDown);
    }
    runtime.lifecycle.admit()?;
    let mount = runtime.mounts.get(&head.path).ok_or(Error::NotFound)?;
    let start = Instant::now();
    let authenticated = mount.credential.accepts(head.headers.get(AUTHORIZATION));
    runtime.metrics.auth_duration(start.elapsed());
    if !authenticated {
        return Err(Error::Unauthorized);
    }
    if runtime.relays.contains_key(&head.path) {
        return Err(Error::DuplicateSource);
    }
    let content_type = head.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    let media = content_type
        .and_then(crate::media::Media::parse)
        .ok_or(Error::UnsupportedMedia)?;
    let mut metadata = SourceMetadata::from_headers(&head.headers)?;
    metadata.media = media;
    metadata.connection = head.connection.clone();
    mount.claim(metadata)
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

pub(crate) async fn raw(mut io: PrefixIo, head: Head, runtime: Arc<Runtime>) -> Result<(), Error> {
    let mut lease = match admit(&head, &runtime) {
        Ok(lease) => lease,
        Err(error) => {
            runtime.metrics.rejected(&error);
            crate::server::write_error(&mut io, &error, runtime.limits.write_timeout_ms).await?;
            return Ok(());
        }
    };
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
) -> Result<(), Error> {
    let mut lease = admit(head, runtime)?;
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
