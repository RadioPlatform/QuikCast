use crate::{error::Error, metrics::Metrics};
use bytes::Bytes;
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

pub(crate) struct Entry {
    sequence: u64,
    bytes: Bytes,
}
pub(crate) fn entry_size() -> usize {
    // Two slot widths cover backing-vector rounding; 128 bytes cover the
    // pinned Bytes owner, refcount, and allocator bookkeeping per audio block.
    2 * size_of::<Entry>() + 128
}

struct AudioAllocation {
    bytes: Vec<u8>,
    metrics: Arc<Metrics>,
}
impl AsRef<[u8]> for AudioAllocation {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
impl Drop for AudioAllocation {
    fn drop(&mut self) {
        self.metrics
            .audio_allocated
            .fetch_sub(self.bytes.len() as u64, Ordering::Relaxed);
    }
}

pub(crate) struct Ring {
    entries: VecDeque<Entry>,
    capacity_bytes: usize,
    capacity_entries: usize,
    retained: usize,
    next: u64,
    closed: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cursor {
    pub sequence: u64,
    offset: usize,
}
pub(crate) enum Read {
    Data(Bytes),
    Wait,
    Closed,
    Lagged,
}

impl Ring {
    pub(crate) fn new(bytes: usize, entries: usize) -> Result<Self, Error> {
        let mut queue = VecDeque::new();
        queue
            .try_reserve_exact(entries)
            .map_err(|_| Error::CapacityExhausted)?;
        if queue.capacity() > entries.saturating_mul(2) {
            return Err(Error::CapacityExhausted);
        }
        Ok(Self {
            entries: queue,
            capacity_bytes: bytes,
            capacity_entries: entries,
            retained: 0,
            next: 0,
            closed: false,
        })
    }
    pub(crate) fn append(&mut self, data: &[u8], metrics: &Arc<Metrics>) -> Result<(), Error> {
        if self.closed {
            return Err(Error::ClientDisconnected);
        }
        if data.is_empty() {
            return Ok(());
        }
        if data.len() > self.capacity_bytes || data.len() > crate::config::CHUNK_BYTES {
            return Err(Error::CapacityExhausted);
        }
        let next = self.next.checked_add(1).ok_or(Error::SequenceExhausted)?;
        while self.retained > self.capacity_bytes - data.len()
            || self.entries.len() >= self.capacity_entries
        {
            let Some(entry) = self.entries.pop_front() else {
                return Err(Error::StateUnavailable);
            };
            self.retained -= entry.bytes.len();
        }
        // One bounded source-side copy owns precisely the retained payload allocation.
        // from_owner tracks its final drop even when Hyper holds an evicted Bytes clone.
        let allocation = AudioAllocation {
            bytes: data.to_vec(),
            metrics: metrics.clone(),
        };
        metrics
            .audio_allocated
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.entries.push_back(Entry {
            sequence: self.next,
            bytes: Bytes::from_owner(allocation),
        });
        self.retained += data.len();
        self.next = next;
        metrics
            .bytes_ingested
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(())
    }
    pub(crate) fn join(&self, window: usize) -> Cursor {
        let mut remaining = window.min(self.retained);
        let mut cursor = Cursor {
            sequence: self.next,
            offset: 0,
        };
        for entry in self.entries.iter().rev() {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(entry.bytes.len());
            cursor = Cursor {
                sequence: entry.sequence,
                offset: entry.bytes.len() - take,
            };
            remaining -= take;
        }
        cursor
    }
    pub(crate) fn floor(&self) -> u64 {
        self.entries.front().map_or(self.next, |e| e.sequence)
    }
    pub(crate) fn read(&self, cursor: &mut Cursor) -> Read {
        if self.closed {
            return Read::Closed;
        }
        if cursor.sequence < self.floor() {
            return Read::Lagged;
        }
        if cursor.sequence == self.next {
            return Read::Wait;
        }
        let Ok(index) = usize::try_from(cursor.sequence - self.floor()) else {
            return Read::Lagged;
        };
        let Some(entry) = self.entries.get(index) else {
            return Read::Lagged;
        };
        let bytes = entry.bytes.slice(cursor.offset..);
        cursor.sequence += 1;
        cursor.offset = 0;
        Read::Data(bytes)
    }
    pub(crate) fn close(&mut self) {
        self.closed = true;
        self.entries.clear();
        self.retained = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eviction_cursors_and_held_allocation() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mut ring = Ring::new(8, 2)?;
        ring.append(b"abcd", &metrics)?;
        ring.append(b"efgh", &metrics)?;
        let mut slow = ring.join(8);
        let mut reader = slow;
        let Read::Data(held) = ring.read(&mut reader) else {
            panic!("missing data");
        };
        ring.append(b"ijkl", &metrics)?;
        assert!(matches!(ring.read(&mut slow), Read::Lagged));
        assert_eq!(held.as_ref(), b"abcd");
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 12);
        drop(held);
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 8);
        let mut late = ring.join(3);
        let Read::Data(bytes) = ring.read(&mut late) else {
            panic!("missing join data");
        };
        assert_eq!(bytes.as_ref(), b"jkl");
        drop(bytes);
        ring.close();
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 0);
        assert!(matches!(ring.read(&mut reader), Read::Closed));
        Ok(())
    }
    #[test]
    fn tiny_chunks_obey_entry_limit_and_repeated_eviction() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mut ring = Ring::new(64, 3)?;
        for i in 0..10000 {
            ring.append(&[i as u8], &metrics)?;
            assert!(ring.entries.len() <= 3);
            assert!(ring.retained <= 3);
        }
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 3);
        Ok(())
    }
    #[test]
    fn joins_match_a_byte_model_under_varied_eviction() -> Result<(), Error> {
        let mut seed = 0x12345678_u64;
        for capacity in [1, 7, 31, 64] {
            for slots in [1, 3, 9] {
                let metrics = Arc::new(Metrics::default());
                let mut ring = Ring::new(capacity, slots)?;
                let mut model: VecDeque<Vec<u8>> = VecDeque::new();
                for _ in 0..256 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let length = 1 + (seed as usize % capacity);
                    let data = vec![(seed >> 32) as u8; length];
                    model.push_back(data.clone());
                    while model.len() > slots
                        || model.iter().map(Vec::len).sum::<usize>() > capacity
                    {
                        model.pop_front();
                    }
                    ring.append(&data, &metrics)?;
                    let expected: Vec<u8> = model.iter().flatten().copied().collect();
                    assert_eq!(ring.retained, expected.len());
                    assert_eq!(
                        metrics.audio_allocated.load(Ordering::Relaxed),
                        expected.len() as u64
                    );
                    let window = (seed >> 16) as usize % (capacity + 1);
                    let mut cursor = ring.join(window);
                    let mut actual = Vec::new();
                    loop {
                        match ring.read(&mut cursor) {
                            Read::Data(bytes) => actual.extend_from_slice(&bytes),
                            Read::Wait => break,
                            _ => panic!("model cursor must remain readable"),
                        }
                    }
                    assert_eq!(actual, expected[expected.len().saturating_sub(window)..]);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn sequence_exhaustion_is_a_controlled_error() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mut ring = Ring::new(8, 2)?;
        ring.next = u64::MAX;
        assert!(matches!(
            ring.append(b"x", &metrics),
            Err(Error::SequenceExhausted)
        ));
        assert_eq!(metrics.audio_allocated.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
