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
    let mount = runtime.mounts.get(&head.path).ok_or(Error::NotFound)?;
    let start = Instant::now();
    let authenticated = mount.credential.accepts(head.headers.get(AUTHORIZATION));
    runtime.metrics.auth_duration(start.elapsed());
    if !authenticated {
        return Err(Error::Unauthorized);
    }
    let content_type = head.headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    if !content_type.is_some_and(|v| {
        v.split(';')
            .next()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("audio/mpeg"))
    }) {
        return Err(Error::UnsupportedMedia);
    }
    let metadata = SourceMetadata::from_headers(&head.headers)?;
    mount.claim(metadata)
}

fn publish(lease: &SourceLease, data: &[u8], runtime: &Runtime) -> Result<(), Error> {
    for chunk in data.chunks(runtime.limits.ring_bytes.min(CHUNK_BYTES)) {
        lease.generation.append(chunk, &runtime.metrics)?;
    }
    Ok(())
}

fn failure_reason(error: &Error) -> DisconnectReason {
    match error {
        Error::SourceTimeout => DisconnectReason::SourceTimeout,
        Error::Io(_) | Error::ClientDisconnected => DisconnectReason::SourceDisconnected,
        Error::Http(_) | Error::MalformedRequest => DisconnectReason::MalformedInput,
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
            result=timeout(Duration::from_millis(runtime.limits.source_timeout_ms),io.read(&mut buffer[..capacity]))=>{
                match result {
                    Ok(Ok(read))=>read,
                    Ok(Err(error))=>{lease.reason=DisconnectReason::SourceDisconnected;return Err(error.into());},
                    Err(_)=>{lease.reason=DisconnectReason::SourceTimeout;return Err(Error::SourceTimeout);},
                }
            }
        };
        if read == 0 {
            return Ok(());
        }
        if let Err(error) = publish(&lease, &buffer[..read], &runtime) {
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
            result=timeout(Duration::from_millis(runtime.limits.source_timeout_ms),body.frame())=>{
                match result {Ok(frame)=>frame,Err(_)=>{lease.reason=DisconnectReason::SourceTimeout;return Err(Error::SourceTimeout);}}
            }
        };
        let Some(frame) = frame else {
            return Ok(());
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => {
                lease.reason = DisconnectReason::MalformedInput;
                return Err(error.into());
            }
        };
        if let Ok(data) = frame.into_data()
            && let Err(error) = publish(&lease, &data, runtime)
        {
            lease.reason = failure_reason(&error);
            return Err(error);
        }
    }
}
