//! One-way admission state, independent of connection cancellation and shutdown.
use crate::error::Error;
use std::{sync::OnceLock, time::Instant};

struct DrainStarted {
    at: u64,
    clock: Instant,
}
#[derive(Default)]
pub(crate) struct Lifecycle {
    drain: OnceLock<DrainStarted>,
    drained: tokio_util::sync::CancellationToken,
}
#[derive(Clone, Copy)]
pub(crate) struct DrainInfo {
    pub started_at: u64,
    pub age_ms: u64,
}
impl Lifecycle {
    /// Publishing the one-time value is the atomic accepting -> draining transition.
    /// No admission lock or cancellation of already-owned work is involved.
    pub(crate) fn drain(&self) {
        let started = DrainStarted {
            at: crate::management::unix_ms(),
            clock: Instant::now(),
        };
        let at = started.at;
        if self.drain.set(started).is_ok() {
            self.drained.cancel();
            tracing::info!(
                state = "draining",
                drain_started_at = at,
                result = "entered",
                "server drain started"
            );
        }
    }
    /// A successful final check is the continuous admission linearization point.
    /// Work admitted before drain publication may finish committing/starting afterward.
    pub(crate) fn admit(&self) -> Result<(), Error> {
        if self.is_draining() {
            Err(Error::ServerDraining)
        } else {
            Ok(())
        }
    }
    pub(crate) async fn drained(&self) {
        self.drained.cancelled().await;
    }
    pub(crate) fn is_draining(&self) -> bool {
        self.drain.get().is_some()
    }
    pub(crate) fn info(&self) -> Option<DrainInfo> {
        self.drain.get().map(|d| DrainInfo {
            started_at: d.at,
            age_ms: d.clock.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_way_atomic_transition_and_concurrent_duplicate_requests() -> Result<(), Error> {
        let lifecycle = Lifecycle::default();
        lifecycle.admit()?;
        assert!(lifecycle.info().is_none());
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    lifecycle.drain();
                });
            }
        });
        assert!(matches!(lifecycle.admit(), Err(Error::ServerDraining)));
        let first = lifecycle.info().ok_or(Error::StateUnavailable)?;
        lifecycle.drain();
        let next = lifecycle.info().ok_or(Error::StateUnavailable)?;
        assert_eq!(first.started_at, next.started_at);
        assert!(next.age_ms >= first.age_ms);
        Ok(())
    }
}
