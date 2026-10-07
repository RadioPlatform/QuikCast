use crate::{
    error::DisconnectReason,
    mounts::{Generation, ListenerLease},
    ring::Read,
    transport::FlushGate,
};
use bytes::Bytes;
use hyper::body::{Body, Frame};
use std::{
    convert::Infallible,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    task::{Context, Poll},
};
use tokio::sync::watch;
use tokio_util::sync::ReusableBoxFuture;

#[derive(Clone)]
pub(crate) struct Monitor {
    generation: Arc<Generation>,
    position: Arc<AtomicU64>,
    reason: Arc<AtomicU8>,
    cancelled: tokio_util::sync::CancellationToken,
}
impl Monitor {
    pub(crate) fn check(&self) -> Option<DisconnectReason> {
        if self.cancelled.is_cancelled() {
            return Some(DisconnectReason::AdministrativeDisconnect);
        }
        if self.generation.cancelled.is_cancelled() {
            return Some(DisconnectReason::SourceDisconnected);
        }
        match self
            .generation
            .lagged(self.position.load(Ordering::Acquire))
        {
            Ok(true) => Some(DisconnectReason::SlowConsumer),
            Err(_) => Some(DisconnectReason::InternalFault),
            _ => None,
        }
    }
    pub(crate) fn stop(&self, reason: DisconnectReason) {
        let _ = self
            .reason
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                if old == DisconnectReason::AdministrativeDisconnect as u8 {
                    None
                } else {
                    Some(reason as u8)
                }
            });
    }
}
pub(crate) type Observation = Arc<Mutex<Option<Monitor>>>;

async fn changed(mut receiver: watch::Receiver<()>) -> watch::Receiver<()> {
    let _ = receiver.changed().await;
    receiver
}

pub(crate) struct AudioBody {
    lease: ListenerLease,
    notification: ReusableBoxFuture<'static, watch::Receiver<()>>,
    gate: Arc<FlushGate>,
    pending_epoch: Option<u64>,
    icy: bool,
    remaining: usize,
    last_title: Option<u64>,
    pending_audio: Bytes,
}
impl AudioBody {
    pub(crate) fn new(
        lease: ListenerLease,
        gate: Arc<FlushGate>,
        observation: &Observation,
        icy: bool,
    ) -> Self {
        let monitor = Monitor {
            generation: lease.generation.clone(),
            position: lease.position.clone(),
            reason: lease.reason.clone(),
            cancelled: lease.record.cancelled.clone(),
        };
        if let Ok(mut current) = observation.lock() {
            *current = Some(monitor);
        }
        let notification = ReusableBoxFuture::new(changed(lease.generation.subscribe()));
        Self {
            lease,
            notification,
            gate,
            pending_epoch: None,
            icy,
            remaining: crate::icy::INTERVAL,
            last_title: None,
            pending_audio: Bytes::new(),
        }
    }
}
impl AudioBody {
    fn audio_frame(&mut self) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let length = if self.icy {
            self.pending_audio.len().min(self.remaining)
        } else {
            self.pending_audio.len()
        };
        let bytes = self.pending_audio.split_to(length);
        self.gate.metadata_frame(false);
        if self.icy {
            self.remaining -= length;
        }
        self.pending_epoch = Some(self.gate.epoch());
        Poll::Ready(Some(Ok(Frame::data(bytes))))
    }
}
impl Body for AudioBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.lease.record.cancelled.is_cancelled() {
            return Poll::Ready(None);
        }
        if self.lease.generation.cancelled.is_cancelled() {
            self.lease.reason.store(
                DisconnectReason::SourceDisconnected as u8,
                Ordering::Relaxed,
            );
            return Poll::Ready(None);
        }
        // One frame is outstanding until transport flush. This also bounds tiny-chunk
        // bookkeeping; byte-only limits would allow thousands of queued references.
        if let Some(epoch) = self.pending_epoch
            && !self.gate.poll_after(epoch, cx)
        {
            return Poll::Pending;
        }
        self.pending_epoch = None;
        if self.icy && self.remaining == 0 {
            let (revision, block) = match self.lease.generation.title() {
                Ok(title) => title,
                Err(_) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::InternalFault as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
            };
            let bytes = if self.last_title == Some(revision) {
                Bytes::from_static(b"\0")
            } else {
                block
            };
            self.gate.metadata_frame(true);
            self.last_title = Some(revision);
            self.remaining = crate::icy::INTERVAL;
            self.pending_epoch = Some(self.gate.epoch());
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if !self.lease.initialization.is_empty() {
            let length = self
                .lease
                .initialization
                .len()
                .min(crate::config::CHUNK_BYTES);
            let bytes = self.lease.initialization.split_to(length);
            self.gate.metadata_frame(false);
            self.pending_epoch = Some(self.gate.epoch());
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if !self.pending_audio.is_empty() {
            return self.audio_frame();
        }
        loop {
            let generation = self.lease.generation.clone();
            match generation.read(&mut self.lease.cursor) {
                Ok(Read::Data(bytes)) => {
                    self.lease
                        .position
                        .store(self.lease.cursor.sequence, Ordering::Release);
                    self.pending_audio = bytes;
                    return self.audio_frame();
                }
                Ok(Read::Wait) => match self.notification.poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(receiver) => self.notification.set(changed(receiver)),
                },
                Ok(Read::Lagged) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::SlowConsumer as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
                Ok(Read::Closed) => {
                    self.lease.reason.store(
                        DisconnectReason::SourceDisconnected as u8,
                        Ordering::Relaxed,
                    );
                    return Poll::Ready(None);
                }
                Err(_) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::InternalFault as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
            }
        }
    }
}
