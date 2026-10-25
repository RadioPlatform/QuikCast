use crate::metrics::Metrics;
use bytes::{Buf, Bytes};
use std::{
    io::{self, IoSlice},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Instant,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};

#[derive(Default)]
pub(crate) struct FlushGate {
    epoch: AtomicU64,
    metadata: AtomicBool,
    waker: Mutex<Option<Waker>>,
}
impl FlushGate {
    pub(crate) fn metadata_frame(&self, metadata: bool) {
        self.metadata.store(metadata, Ordering::Release);
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    pub(crate) fn poll_after(&self, epoch: u64, cx: &Context<'_>) -> bool {
        if self.epoch() != epoch {
            return true;
        }
        if let Ok(mut waker) = self.waker.lock() {
            *waker = Some(cx.waker().clone());
        }
        self.epoch() != epoch
    }
    #[cfg(test)]
    pub(crate) fn flush_for_test(&self) {
        self.flushed();
    }

    fn flushed(&self) {
        self.epoch.fetch_add(1, Ordering::Release);
        let waker = self.waker.lock().ok().and_then(|mut waker| waker.take());
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub(crate) struct WriteProgress {
    start: Instant,
    pending_since: AtomicU64,
    pub listener: AtomicBool,
    pub hls: AtomicBool,
    header: Mutex<(usize, bool)>,
    pub bytes: Arc<AtomicU64>,
    pub mount_bytes: Mutex<Option<Arc<AtomicU64>>>,
    metrics: Arc<Metrics>,
    pub gate: Arc<FlushGate>,
}
impl WriteProgress {
    pub(crate) fn new(metrics: Arc<Metrics>) -> Self {
        Self {
            start: Instant::now(),
            pending_since: AtomicU64::new(0),
            listener: AtomicBool::new(false),
            hls: AtomicBool::new(false),
            header: Mutex::new((0, false)),
            bytes: Arc::new(AtomicU64::new(0)),
            mount_bytes: Mutex::new(None),
            metrics,
            gate: Arc::new(FlushGate::default()),
        }
    }
    fn pending(&self) {
        let now = self.now() + 1;
        let _ = self
            .pending_since
            .compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    }
    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX - 1)
    }
    pub(crate) fn stalled(&self, limit: u64) -> bool {
        let since = self.pending_since.load(Ordering::Relaxed);
        since != 0 && self.now().saturating_sub(since - 1) >= limit
    }
    fn written(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.pending_since.store(0, Ordering::Relaxed);
        if !self.listener.load(Ordering::Relaxed) && !self.hls.load(Ordering::Relaxed) {
            return;
        }
        let Ok(mut header) = self.header.lock() else {
            return;
        };
        let mut body = 0;
        if header.1 {
            body = bytes.len();
        } else {
            // Only the finite response head is scanned; opaque audio is never parsed here.
            for (index, byte) in bytes.iter().enumerate() {
                const END: &[u8; 4] = b"\r\n\r\n";
                if *byte == END[header.0] {
                    header.0 += 1;
                } else {
                    header.0 = usize::from(*byte == b'\r');
                }
                if header.0 == 4 {
                    header.1 = true;
                    body = bytes.len() - index - 1;
                    break;
                }
            }
        }
        crate::observability::add(&self.bytes, body as u64);
        if let Ok(counter) = self.mount_bytes.lock()
            && let Some(counter) = counter.as_ref()
        {
            crate::observability::add(counter, body as u64);
        }
        if self.hls.load(Ordering::Relaxed) {
            crate::observability::add(&self.metrics.hls_bytes_served, body as u64);
            return;
        }
        crate::observability::add(&self.metrics.bytes_served, body as u64);
        // The flush gate permits one body frame at a time. Its producer supplies
        // the frame kind; no audio or metadata protocol parser is duplicated here.
        let counter = if self.gate.metadata.load(Ordering::Acquire) {
            &self.metrics.icy_bytes_served
        } else {
            &self.metrics.audio_bytes_served
        };
        crate::observability::add(counter, body as u64);
    }
}

/// Accepted public connection, plain or TLS-terminated.
pub(crate) enum Stream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::server::TlsStream<TcpStream>>),
}
impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}
impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write_vectored(cx, bufs),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write_vectored(cx, bufs),
        }
    }
    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Plain(s) => s.is_write_vectored(),
            Self::Tls(s) => s.is_write_vectored(),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub(crate) struct PrefixIo {
    prefix: Bytes,
    socket: Stream,
    progress: Arc<WriteProgress>,
}
impl PrefixIo {
    pub(crate) fn new(prefix: Bytes, socket: Stream, progress: Arc<WriteProgress>) -> Self {
        Self {
            prefix,
            socket,
            progress,
        }
    }
}
impl AsyncRead for PrefixIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.prefix.is_empty() {
            let size = self.prefix.len().min(buf.remaining());
            buf.put_slice(&self.prefix[..size]);
            self.prefix.advance(size);
            if self.prefix.is_empty() {
                self.prefix = Bytes::new();
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
impl AsyncWrite for PrefixIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.socket).poll_write(cx, buf);
        match &result {
            Poll::Pending => self.progress.pending(),
            Poll::Ready(Ok(n)) => self.progress.written(&buf[..*n]),
            _ => {}
        }
        result
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.socket).poll_write_vectored(cx, bufs);
        match &result {
            Poll::Pending => self.progress.pending(),
            Poll::Ready(Ok(n)) => {
                let mut remaining = *n;
                for buf in bufs {
                    let take = remaining.min(buf.len());
                    self.progress.written(&buf[..take]);
                    remaining -= take;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            _ => {}
        }
        result
    }
    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.socket).poll_flush(cx);
        match &result {
            Poll::Ready(Ok(())) => self.progress.gate.flushed(),
            Poll::Pending => self.progress.pending(),
            _ => {}
        }
        result
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
