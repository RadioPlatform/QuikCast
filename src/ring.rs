use crate::{error::Error, metrics::Metrics};
use bytes::Bytes;
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

pub(crate) struct Entry {
    sequence: u64,
    position: u64,
    first_boundary: Option<usize>,
    last_boundary: Option<usize>,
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
    accepted: u64,
    next: u64,
    closed: bool,
    total: u64,
    framed: bool,
    detector: Option<crate::media::Boundaries>,
    initialization: Option<Bytes>,
    chain: u64,
    /// Whether appended bytes count as ingested audio. Generated silence does not.
    counted: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cursor {
    pub sequence: u64,
    offset: usize,
    waiting_boundary: bool,
    chain: u64,
}
pub(crate) enum Read {
    Data(Bytes),
    Wait,
    Closed,
    Lagged,
}

#[derive(serde::Serialize)]
pub(crate) struct RingInfo {
    pub chunks: usize,
    pub retained_bytes: usize,
    pub oldest_sequence: Option<u64>,
    pub latest_sequence: Option<u64>,
}

impl Ring {
    pub(crate) fn accepted_bytes(&self) -> u64 {
        self.accepted
    }
    pub(crate) fn snapshot(&self) -> RingInfo {
        RingInfo {
            chunks: self.entries.len(),
            retained_bytes: self.retained,
            oldest_sequence: self.entries.front().map(|e| e.sequence),
            latest_sequence: self.entries.back().map(|e| e.sequence),
        }
    }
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
            accepted: 0,
            next: 0,
            closed: false,
            total: 0,
            framed: false,
            detector: None,
            initialization: Some(Bytes::new()),
            chain: 0,
            counted: true,
        })
    }
    /// Audio made by this server rather than received from a source.
    pub(crate) fn generated(mut self) -> Self {
        self.counted = false;
        self
    }
    pub(crate) fn format(mut self, media: crate::media::Media) -> Self {
        self.framed = true;
        if media.is_ogg() || media == crate::media::Media::Flac {
            self.initialization = None;
        } else {
            self.detector = Some(crate::media::Boundaries::new(media));
        }
        self
    }
    pub(crate) fn initialization(&self) -> Result<Bytes, Error> {
        self.initialization.clone().ok_or(Error::NotFound)
    }
    fn mark(&mut self, position: u64) {
        if let Some(entry) = self.entries.iter_mut().rev().find(|entry| {
            entry.position <= position && position < entry.position + entry.bytes.len() as u64
        }) {
            let offset = (position - entry.position) as usize;
            entry.first_boundary = Some(entry.first_boundary.map_or(offset, |old| old.min(offset)));
            entry.last_boundary = Some(entry.last_boundary.map_or(offset, |old| old.max(offset)));
        }
    }
    pub(crate) fn ogg_page(
        &mut self,
        page: crate::media::ogg::Page<'_>,
        metrics: &Arc<Metrics>,
    ) -> Result<(), Error> {
        if page.chain_start {
            self.chain = self.chain.checked_add(1).ok_or(Error::SequenceExhausted)?;
            self.initialization = None;
            for entry in &mut self.entries {
                entry.first_boundary = None;
                entry.last_boundary = None;
            }
        }
        let start = self.total;
        for chunk in page
            .bytes
            .chunks(crate::config::CHUNK_BYTES.min(self.capacity_bytes))
        {
            self.append(chunk, metrics)?;
        }
        if page.joinable {
            self.mark(start);
        }
        if let Some(initialization) = page.initialization {
            self.initialization = Some(initialization);
        }
        if page.ended {
            self.initialization = None;
        }
        Ok(())
    }
    pub(crate) fn flac_unit(
        &mut self,
        unit: crate::media::flac::Unit<'_>,
        metrics: &Arc<Metrics>,
    ) -> Result<(), Error> {
        match unit {
            crate::media::flac::Unit::Initialization(bytes, _) => {
                if self.initialization.is_some() {
                    return Err(Error::MalformedMedia);
                }
                crate::observability::add(&metrics.bytes_ingested, bytes.len() as u64);
                self.accepted = self.accepted.saturating_add(bytes.len() as u64);
                self.initialization = Some(bytes);
            }
            crate::media::flac::Unit::Frame(bytes) => {
                let start = self.total;
                for chunk in bytes.chunks(crate::config::CHUNK_BYTES.min(self.capacity_bytes)) {
                    self.append(chunk, metrics)?;
                }
                self.mark(start);
            }
        }
        Ok(())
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
        let start = self.total;
        let total = start
            .checked_add(data.len() as u64)
            .ok_or(Error::SequenceExhausted)?;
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
            position: start,
            first_boundary: None,
            last_boundary: None,
            bytes: Bytes::from_owner(allocation),
        });
        self.retained += data.len();
        self.next = next;
        self.total = total;
        self.accepted = self.accepted.saturating_add(data.len() as u64);
        for (index, byte) in data.iter().enumerate() {
            let markers = self
                .detector
                .as_mut()
                .and_then(|detector| detector.byte(*byte, start + index as u64));
            if let Some((first, second)) = markers {
                self.mark(first);
                self.mark(second);
            }
        }
        if self.counted {
            crate::observability::add(&metrics.bytes_ingested, data.len() as u64);
        }
        Ok(())
    }
    /// The header of the newest complete frame boundary still in the ring.
    pub(crate) fn latest_header(&self) -> Option<[u8; 7]> {
        for entry in self.entries.iter().rev() {
            for offset in [entry.last_boundary, entry.first_boundary]
                .into_iter()
                .flatten()
            {
                let mut cursor = Cursor {
                    sequence: entry.sequence,
                    offset,
                    waiting_boundary: false,
                    chain: self.chain,
                };
                let mut header = [0u8; 7];
                let mut copied = 0;
                while copied < 7 {
                    let Read::Data(bytes) = self.read(&mut cursor) else {
                        break;
                    };
                    let take = (7 - copied).min(bytes.len());
                    header[copied..copied + take].copy_from_slice(&bytes[..take]);
                    copied += take;
                }
                if copied == 7 {
                    return Some(header);
                }
            }
        }
        None
    }
    pub(crate) fn join(&self, window: usize) -> Cursor {
        let mut remaining = window.min(self.retained);
        let mut cursor = Cursor {
            sequence: self.next,
            offset: 0,
            waiting_boundary: self.framed && self.total != 0,
            chain: self.chain,
        };
        if self.framed {
            let target = self.total.saturating_sub(window as u64);
            for entry in &self.entries {
                if let Some(offset) = entry
                    .first_boundary
                    .filter(|offset| entry.position + *offset as u64 >= target)
                    .or_else(|| {
                        entry
                            .last_boundary
                            .filter(|offset| entry.position + *offset as u64 >= target)
                    })
                {
                    return Cursor {
                        sequence: entry.sequence,
                        offset,
                        waiting_boundary: false,
                        chain: self.chain,
                    };
                }
            }
            return cursor;
        }
        for entry in self.entries.iter().rev() {
            if remaining == 0 {
                break;
            }
            let take = remaining.min(entry.bytes.len());
            cursor = Cursor {
                sequence: entry.sequence,
                offset: entry.bytes.len() - take,
                waiting_boundary: false,
                chain: self.chain,
            };
            remaining -= take;
        }
        cursor
    }
    /// Select a retained, confirmed boundary with a full independent frame.
    /// Inspection copies only the header/side-info prefix, never the ring payload.
    pub(crate) fn transition_join(
        &self,
        media: crate::media::Media,
        key: Option<u16>,
    ) -> Option<Cursor> {
        for entry in self.entries.iter().rev() {
            for offset in [entry.last_boundary, entry.first_boundary]
                .into_iter()
                .flatten()
            {
                let mut cursor = Cursor {
                    sequence: entry.sequence,
                    offset,
                    waiting_boundary: false,
                    chain: self.chain,
                };
                let selected = cursor;
                let mut prefix = [0u8; 11];
                let width = if media == crate::media::Media::Mp3 {
                    8
                } else {
                    7
                };
                let mut copied = 0;
                let available = self.total - entry.position - offset as u64;
                while let Read::Data(bytes) = self.read(&mut cursor) {
                    let take = (width - copied).min(bytes.len());
                    prefix[copied..copied + take].copy_from_slice(&bytes[..take]);
                    copied += take;
                    if copied == width {
                        break;
                    }
                }
                if copied < width {
                    continue;
                }
                let header: [u8; 7] = prefix[..7].try_into().ok()?;
                let Some((length, candidate)) = crate::media::transition_header(media, &header)
                else {
                    continue;
                };
                if key.is_some_and(|key| key != candidate) {
                    continue;
                }
                if media == crate::media::Media::Mp3 {
                    let side = if header[1] & 1 == 0 { 6 } else { 4 };
                    // Layer III reservoir reference must be zero at the new start.
                    if prefix[side] != 0
                        || (header[1] & 0x18 == 0x18 && prefix[side + 1] & 0x80 != 0)
                    {
                        continue;
                    }
                }
                if available >= length as u64 {
                    return Some(selected);
                }
            }
        }
        None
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
        if cursor.waiting_boundary && cursor.chain != self.chain {
            // A waiting join has old initialization but no audio yet. Close it
            // rather than attach the next chain with mismatched headers.
            return Read::Closed;
        }
        if cursor.waiting_boundary {
            for entry in &self.entries {
                if entry.sequence < cursor.sequence {
                    continue;
                }
                if let Some(offset) = entry.first_boundary {
                    cursor.sequence = entry.sequence;
                    cursor.offset = offset;
                    cursor.waiting_boundary = false;
                    break;
                }
            }
            if cursor.waiting_boundary {
                return Read::Wait;
            }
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
        self.initialization = None;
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
    fn framed_joins_wait_and_use_retained_boundaries() -> Result<(), Error> {
        let metrics = Arc::new(Metrics::default());
        let mut ring = Ring::new(4096, 4096)?.format(crate::media::Media::Mp3);
        ring.append(b"not framed", &metrics)?;
        let mut waiting = ring.join(64);
        assert!(matches!(ring.read(&mut waiting), Read::Wait));
        let mut frames = vec![0; 417 * 3];
        for offset in [0, 417, 834] {
            frames[offset..offset + 4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        }
        for byte in &frames {
            ring.append(&[*byte], &metrics)?;
        }
        let Read::Data(bytes) = ring.read(&mut waiting) else {
            panic!("known frame must release waiter")
        };
        assert_eq!(bytes.as_ref(), &[0xff]);
        let mut late = ring.join(500);
        let Read::Data(bytes) = ring.read(&mut late) else {
            panic!("retained boundary missing")
        };
        assert_eq!(bytes.as_ref(), &[0xff]);
        assert_eq!(late.sequence, 836);
        let mut ogg = Ring::new(4096, 16)?.format(crate::media::Media::Ogg);
        ogg.ogg_page(
            crate::media::ogg::Page {
                bytes: b"old",
                chain_start: true,
                initialization: Some(Bytes::from_static(b"headers")),
                joinable: false,
                ended: false,
            },
            &metrics,
        )?;
        let mut pending = ogg.join(0);
        ogg.ogg_page(
            crate::media::ogg::Page {
                bytes: b"new",
                chain_start: true,
                initialization: None,
                joinable: false,
                ended: false,
            },
            &metrics,
        )?;
        assert!(matches!(ogg.read(&mut pending), Read::Closed));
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
