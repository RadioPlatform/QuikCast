use crate::{error::Error, metrics::Metrics};
use bytes::Bytes;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub(super) struct Budget {
    pub used: AtomicUsize,
    limit: usize,
}
impl Budget {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            used: AtomicUsize::new(0),
            limit,
        })
    }
    pub(super) fn limit(&self) -> usize {
        self.limit
    }
    fn take(&self, n: usize) -> Result<(), Error> {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(n).filter(|sum| *sum <= self.limit)
            })
            .map(|_| ())
            .map_err(|_| Error::CapacityExhausted)
    }
}
pub(super) struct Charge {
    global: Arc<Budget>,
    local: Option<Arc<Budget>>,
    n: usize,
    metrics: Arc<Metrics>,
}
impl Charge {
    pub fn new(
        global: &Arc<Budget>,
        local: Option<&Arc<Budget>>,
        n: usize,
        metrics: &Arc<Metrics>,
    ) -> Result<Self, Error> {
        global.take(n)?;
        if let Some(local) = local
            && let Err(error) = local.take(n)
        {
            global.used.fetch_sub(n, Ordering::AcqRel);
            return Err(error);
        }
        metrics.hls_allocated.fetch_add(n as u64, Ordering::Relaxed);
        Ok(Self {
            global: global.clone(),
            local: local.cloned(),
            n,
            metrics: metrics.clone(),
        })
    }
    pub fn buffer(&self, cap: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(cap)
            .map_err(|_| Error::CapacityExhausted)?;
        if bytes.capacity() > cap {
            return Err(Error::CapacityExhausted);
        }
        Ok(bytes)
    }
    pub fn freeze(self, bytes: Vec<u8>) -> Bytes {
        Bytes::from_owner(Allocation {
            bytes,
            _charge: self,
        })
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.global.used.fetch_sub(self.n, Ordering::AcqRel);
        if let Some(local) = &self.local {
            local.used.fetch_sub(self.n, Ordering::AcqRel);
        }
        self.metrics
            .hls_allocated
            .fetch_sub(self.n as u64, Ordering::Relaxed);
    }
}
struct Allocation {
    bytes: Vec<u8>,
    _charge: Charge,
}
impl AsRef<[u8]> for Allocation {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
pub(super) struct UploadCount(pub Arc<Metrics>);
impl UploadCount {
    pub fn new(metrics: &Arc<Metrics>) -> Self {
        metrics.hls_active_uploads.fetch_add(1, Ordering::Relaxed);
        Self(metrics.clone())
    }
}
impl Drop for UploadCount {
    fn drop(&mut self) {
        self.0.hls_active_uploads.fetch_sub(1, Ordering::Relaxed);
    }
}
pub(super) fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}
