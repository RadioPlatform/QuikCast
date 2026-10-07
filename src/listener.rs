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
}
impl Monitor {
    pub(crate) fn check(&self) -> Option<DisconnectReason> {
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
        self.reason.store(reason as u8, Ordering::Relaxed);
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
}
impl AudioBody {
    pub(crate) fn new(
        lease: ListenerLease,
        gate: Arc<FlushGate>,
        observation: &Observation,
    ) -> Self {
        let monitor = Monitor {
            generation: lease.generation.clone(),
            position: lease.position.clone(),
            reason: lease.reason.clone(),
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
        }
    }
}
impl Body for AudioBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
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
        loop {
            let generation = self.lease.generation.clone();
            match generation.read(&mut self.lease.cursor) {
                Ok(Read::Data(bytes)) => {
                    self.lease
                        .position
                        .store(self.lease.cursor.sequence, Ordering::Release);
                    self.pending_epoch = Some(self.gate.epoch());
                    return Poll::Ready(Some(Ok(Frame::data(bytes))));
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
