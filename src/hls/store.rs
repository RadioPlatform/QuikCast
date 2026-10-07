use super::{
    HlsConfig, PLAYLIST_CAP,
    budget::{Budget, Charge, count},
    types::{self, Master, Publication, Reference, RenditionInput},
};
use crate::{auth::Credential, error::Error, metrics::Metrics};
use arc_swap::ArcSwap;
use bytes::Bytes;
use std::{
    collections::HashMap,
    fmt::Write,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

const MASTER_BUDGET: usize = 4 * 1024 * 1024;
const STREAM_BASE: usize = 16 * 1024;
pub(super) struct Snapshot {
    pub bytes: Bytes,
    pub tag: String,
}
#[derive(Clone, Copy)]
pub(super) enum Format {
    MpegTs,
}
impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Self::MpegTs => "video/mp2t",
        }
    }
}
pub(super) struct Segment {
    pub bytes: Bytes,
    pub format: Format,
    pub duration_ms: u32,
    discontinuity: bool,
    pub(super) advertised: bool,
    longest_ms: u64,
    pub(super) expires: Instant,
}
pub(super) struct Rendition {
    pub generation: u64,
    pub target: u32,
    pub window: usize,
    pub bandwidth: u32,
    pub codecs: String,
    pub budget: Arc<Budget>,
    base: usize,
    _charge: Charge,
    pub state: Mutex<RenditionState>,
}
pub(super) struct RenditionState {
    pub segments: HashMap<u64, Segment>,
    pub snapshot: Option<Snapshot>,
    pub references: Vec<Reference>,
    pub revision: u64,
    pub ended: bool,
    pub deleted: bool,
    pub expired_floor: Option<u64>,
    pub retired: Vec<u64>,
    discontinuity_sequence: u64,
    retained_bytes: u64,
    last_segment_ingest_at: Option<u64>,
    last_playlist_publication_at: Option<u64>,
}
pub(super) struct Stream {
    pub generation: u64,
    pub budget: Arc<Budget>,
    _charge: Charge,
    pub state: Mutex<StreamState>,
}
pub(super) struct StreamState {
    pub renditions: HashMap<String, Arc<Rendition>>,
    pub master: Option<Snapshot>,
    pub master_names: Vec<String>,
    pub revision: u64,
    pub ended: bool,
    pub deleted: bool,
}
fn initial_generation() -> Result<u64, Error> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::Configuration("HLS generation entropy unavailable"))?;
    Ok(u64::from_le_bytes(bytes) & 0x7fff_ffff_ffff_ffff)
}
struct Index {
    items: HashMap<String, Arc<Stream>>,
    _charge: Option<Charge>,
}
struct Registry {
    next: u64,
    closed: bool,
}
pub(crate) struct Hls {
    pub(super) config: HlsConfig,
    pub(super) lifecycle: Arc<crate::lifecycle::Lifecycle>,
    pub(super) credential: Credential,
    pub(super) global: Arc<Budget>,
    pub(super) metrics: Arc<Metrics>,
    streams: ArcSwap<Index>,
    empty_index: Arc<Index>,
    registry: Mutex<Registry>,
    _charge: Charge,
    pub(super) uploads: Arc<tokio::sync::Semaphore>,
    pub(super) mutations: Arc<tokio::sync::Semaphore>,
}
struct Writer(Vec<u8>);
impl std::fmt::Write for Writer {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if self.0.len() + s.len() > PLAYLIST_CAP {
            return Err(std::fmt::Error);
        }
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}
impl Hls {
    pub(crate) fn new(
        mut config: HlsConfig,
        metrics: Arc<Metrics>,
        lifecycle: Arc<crate::lifecycle::Lifecycle>,
    ) -> Result<Self, Error> {
        let credential = config.credential()?;
        config.secret = None;
        config.secret_file = None;
        config.username = String::new();
        let global = Budget::new(config.allocation_budget);
        let charge = Charge::new(&global, None, 3 * config.max_streams * 512 + 4096, &metrics)?;
        let empty_index = Arc::new(Index {
            items: HashMap::new(),
            _charge: None,
        });
        Ok(Self {
            uploads: Arc::new(tokio::sync::Semaphore::new(config.max_uploads)),
            mutations: Arc::new(tokio::sync::Semaphore::new(8)),
            config,
            lifecycle,
            credential,
            global,
            metrics,
            streams: ArcSwap::from(empty_index.clone()),
            empty_index,
            registry: Mutex::new(Registry {
                next: initial_generation()?,
                closed: false,
            }),
            _charge: charge,
        })
    }
    pub(crate) fn shares_secret(&self, credential: &Credential) -> bool {
        self.credential.same_secret(credential)
    }

    pub(super) fn stream(&self, name: &str, generation: Option<u64>) -> Result<Arc<Stream>, Error> {
        if !types::identifier(name) {
            return Err(Error::MalformedRequest);
        }
        let stream = self
            .streams
            .load()
            .items
            .get(name)
            .cloned()
            .ok_or(Error::NotFound)?;
        if generation.is_some_and(|g| g != stream.generation) {
            return Err(Error::HlsConflict);
        }
        Ok(stream)
    }
    pub(super) fn rendition(
        &self,
        stream: &Stream,
        name: &str,
        generation: Option<u64>,
    ) -> Result<Arc<Rendition>, Error> {
        if !types::identifier(name) {
            return Err(Error::MalformedRequest);
        }
        let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        let rendition = state.renditions.get(name).cloned().ok_or(Error::NotFound)?;
        if generation.is_some_and(|g| g != rendition.generation) {
            return Err(Error::HlsConflict);
        }
        Ok(rendition)
    }
    pub(super) fn register(&self, name: &str) -> Result<u64, Error> {
        if !types::identifier(name) {
            return Err(Error::MalformedRequest);
        }
        let mut registry = self.registry.lock().map_err(|_| Error::StateUnavailable)?;
        if registry.closed {
            return Err(Error::ShuttingDown);
        }
        let current = self.streams.load_full();
        if current.items.contains_key(name) {
            return Err(Error::HlsConflict);
        }
        if current.items.len() >= self.config.max_streams {
            return Err(Error::CapacityExhausted);
        }
        let generation = registry
            .next
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        let budget = Budget::new(MASTER_BUDGET);
        let charge = Charge::new(&self.global, Some(&budget), STREAM_BASE, &self.metrics)?;
        let stream = Arc::new(Stream {
            generation,
            budget,
            _charge: charge,
            state: Mutex::new(StreamState {
                renditions: HashMap::new(),
                master: None,
                master_names: Vec::new(),
                revision: 0,
                ended: false,
                deleted: false,
            }),
        });
        let index_charge = Charge::new(
            &self.global,
            None,
            self.config.max_streams * 512 + 1024,
            &self.metrics,
        )?;
        let mut updated = current.items.clone();
        updated.insert(name.to_owned(), stream);
        self.streams.store(Arc::new(Index {
            items: updated,
            _charge: Some(index_charge),
        }));
        registry.next = generation;
        Ok(generation)
    }
    pub(super) fn register_rendition(
        &self,
        stream: &Stream,
        name: &str,
        input: RenditionInput,
    ) -> Result<u64, Error> {
        if !types::identifier(name)
            || !(1..=60).contains(&input.target_duration)
            || !(3..=256).contains(&input.window_segments)
            || input.window_segments > self.config.max_segments / 2
            || input.bandwidth == 0
            || input.codecs.is_empty()
            || input.codecs.len() > 128
            || !input
                .codecs
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b',' | b'-'))
        {
            return Err(Error::MalformedRequest);
        }
        if 2 * input.window_segments + 1 + self.config.max_uploads > self.config.max_segments {
            return Err(Error::CapacityExhausted);
        }
        let base = 2 * self.config.max_segments * (std::mem::size_of::<Segment>() + 40) + 32 * 1024;
        let minimum = (2 * input.window_segments + 1 + self.config.max_uploads)
            * (self.config.max_segment_bytes + 128)
            + 4 * PLAYLIST_CAP
            + base;
        if minimum > self.config.rendition_budget {
            return Err(Error::CapacityExhausted);
        }
        let mut registry = self.registry.lock().map_err(|_| Error::StateUnavailable)?;
        if registry.closed {
            return Err(Error::ShuttingDown);
        }
        let mut total = 0;
        for existing in self.streams.load().items.values() {
            total += existing
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .renditions
                .len();
        }
        if total >= self.config.max_renditions {
            return Err(Error::CapacityExhausted);
        }
        let mut state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        if state.deleted || state.ended || state.renditions.contains_key(name) {
            return Err(Error::HlsConflict);
        }
        if state.renditions.len() >= self.config.renditions_per_stream {
            return Err(Error::CapacityExhausted);
        }
        let generation = registry
            .next
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        let budget = Budget::new(self.config.rendition_budget);
        let charge = Charge::new(&self.global, Some(&budget), base, &self.metrics)?;
        let mut segments = HashMap::new();
        segments
            .try_reserve(self.config.max_segments)
            .map_err(|_| Error::CapacityExhausted)?;
        if segments.capacity() > 2 * self.config.max_segments {
            return Err(Error::CapacityExhausted);
        }
        let mut retired = Vec::new();
        retired
            .try_reserve_exact(self.config.max_segments)
            .map_err(|_| Error::CapacityExhausted)?;
        if retired.capacity() > 2 * self.config.max_segments {
            return Err(Error::CapacityExhausted);
        }
        state.renditions.insert(
            name.to_owned(),
            Arc::new(Rendition {
                generation,
                target: input.target_duration,
                window: input.window_segments,
                bandwidth: input.bandwidth,
                codecs: input.codecs.to_owned(),
                budget,
                base,
                _charge: charge,
                state: Mutex::new(RenditionState {
                    segments,
                    snapshot: None,
                    references: Vec::new(),
                    revision: 0,
                    ended: false,
                    deleted: false,
                    expired_floor: None,
                    retired,
                    discontinuity_sequence: 0,
                    retained_bytes: 0,
                    last_segment_ingest_at: None,
                    last_playlist_publication_at: None,
                }),
            }),
        );
        registry.next = generation;
        Ok(generation)
    }
    pub(super) fn accept(
        &self,
        rendition: &Rendition,
        sequence: u64,
        duration_ms: u32,
        discontinuity: bool,
        bytes: Bytes,
    ) -> Result<(), Error> {
        let mut state = rendition
            .state
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if state.deleted
            || state.ended
            || state.segments.contains_key(&sequence)
            || state.expired_floor.is_some_and(|floor| sequence <= floor)
            || state.retired.binary_search(&sequence).is_ok()
        {
            return Err(Error::HlsConflict);
        }
        if duration_ms == 0
            || u64::from(duration_ms) + 500 >= (u64::from(rendition.target) + 1) * 1000
        {
            return Err(Error::MalformedRequest);
        }
        if state.segments.len() + state.retired.len() >= self.config.max_segments {
            return Err(Error::CapacityExhausted);
        }
        state.retained_bytes += bytes.len() as u64;
        state.segments.insert(
            sequence,
            Segment {
                bytes,
                format: Format::MpegTs,
                duration_ms,
                discontinuity,
                advertised: false,
                longest_ms: 0,
                expires: Instant::now() + Duration::from_secs(30),
            },
        );
        state.last_segment_ingest_at = Some(crate::management::unix_ms());
        count(&self.metrics.hls_segments);
        Ok(())
    }
    fn media_snapshot(
        &self,
        rendition: &Rendition,
        revision: u64,
        refs: &[Reference],
        end: bool,
        discontinuity_sequence: u64,
    ) -> Result<Snapshot, Error> {
        let charge = Charge::new(
            &self.global,
            Some(&rendition.budget),
            PLAYLIST_CAP + 128,
            &self.metrics,
        )?;
        let mut out = Writer(charge.buffer(PLAYLIST_CAP)?);
        write!(
            out,
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n",
            rendition.target, refs[0].sequence
        )
        .map_err(|_| Error::CapacityExhausted)?;
        writeln!(
            out,
            "#EXT-X-DISCONTINUITY-SEQUENCE:{discontinuity_sequence}"
        )
        .map_err(|_| Error::CapacityExhausted)?;
        for reference in refs {
            if reference.discontinuity {
                out.write_str("#EXT-X-DISCONTINUITY\n")
                    .map_err(|_| Error::CapacityExhausted)?;
            }
            writeln!(
                out,
                "#EXTINF:{}.{:03},\n{}-{}.ts",
                reference.duration_ms / 1000,
                reference.duration_ms % 1000,
                rendition.generation,
                reference.sequence
            )
            .map_err(|_| Error::CapacityExhausted)?;
        }
        if end {
            out.write_str("#EXT-X-ENDLIST\n")
                .map_err(|_| Error::CapacityExhausted)?;
        }
        Ok(Snapshot {
            bytes: charge.freeze(out.0),
            tag: format!("\"{}-{revision}\"", rendition.generation),
        })
    }
    pub(super) fn publish(&self, rendition: &Rendition, input: Publication) -> Result<u64, Error> {
        let mut state = rendition
            .state
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if state.deleted || state.ended || state.revision != input.expected_revision {
            return Err(Error::HlsConflict);
        }
        if input.segments.is_empty() || input.segments.len() > rendition.window {
            return Err(Error::MalformedRequest);
        }
        let first = input.segments[0].sequence;
        let last = input.segments[input.segments.len() - 1].sequence;
        let mut duration = 0_u64;
        for (index, reference) in input.segments.iter().enumerate() {
            if first.checked_add(index as u64) != Some(reference.sequence) {
                return Err(Error::MalformedRequest);
            }
            let segment = state
                .segments
                .get(&reference.sequence)
                .ok_or(Error::HlsConflict)?;
            if segment.duration_ms != reference.duration_ms
                || segment.discontinuity != reference.discontinuity
                || (!segment.advertised && segment.expires <= Instant::now())
            {
                return Err(Error::HlsConflict);
            }
            duration += u64::from(reference.duration_ms);
        }
        if let (Some(old_first), Some(old_last)) =
            (state.references.first(), state.references.last())
        {
            if first < old_first.sequence
                || last < old_last.sequence
                || first > old_last.sequence.saturating_add(1)
            {
                return Err(Error::HlsConflict);
            }
            if !input.end
                && first > old_first.sequence
                && duration < u64::from(rendition.target) * 3000
            {
                return Err(Error::MalformedRequest);
            }
        }
        let revision = state
            .revision
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        let removed = state
            .references
            .iter()
            .filter(|reference| reference.sequence < first && reference.discontinuity)
            .count() as u64;
        let discontinuity_sequence = state
            .discontinuity_sequence
            .checked_add(removed)
            .ok_or(Error::SequenceExhausted)?;
        let snapshot = self.media_snapshot(
            rendition,
            revision,
            &input.segments,
            input.end,
            discontinuity_sequence,
        )?;
        let now = Instant::now();
        for (sequence, segment) in &mut state.segments {
            if *sequence >= first && *sequence <= last {
                segment.advertised = true;
                segment.longest_ms = segment.longest_ms.max(duration);
            } else if segment.advertised {
                segment.advertised = false;
                segment.expires = now
                    + Duration::from_millis(u64::from(segment.duration_ms) + segment.longest_ms);
            }
        }
        if first > 0 {
            state.expired_floor = Some(first - 1);
            state.retired.retain(|sequence| *sequence >= first);
        }
        state.references = input.segments;
        state.snapshot = Some(snapshot);
        state.revision = revision;
        state.discontinuity_sequence = discontinuity_sequence;
        state.ended = input.end;
        state.last_playlist_publication_at = Some(crate::management::unix_ms());
        count(&self.metrics.hls_publications);
        Ok(revision)
    }
    pub(super) fn end_rendition(&self, rendition: &Rendition, revision: u64) -> Result<u64, Error> {
        let references = {
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            if state.revision != revision {
                return Err(Error::HlsConflict);
            }
            state.references.clone()
        };
        self.publish(
            rendition,
            Publication {
                expected_revision: revision,
                segments: references,
                end: true,
            },
        )
    }
    pub(super) fn master(&self, stream: &Stream, input: Master) -> Result<u64, Error> {
        let mut state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        if state.deleted || state.ended || input.expected_revision != state.revision {
            return Err(Error::HlsConflict);
        }
        if input.renditions.len() > self.config.renditions_per_stream {
            return Err(Error::MalformedRequest);
        }
        let mut names: Vec<String> = Vec::new();
        let charge = Charge::new(
            &self.global,
            Some(&stream.budget),
            PLAYLIST_CAP + 128,
            &self.metrics,
        )?;
        let mut out = Writer(charge.buffer(PLAYLIST_CAP)?);
        out.write_str("#EXTM3U\n#EXT-X-VERSION:3\n")
            .map_err(|_| Error::CapacityExhausted)?;
        for identity in input.renditions {
            let name = identity.0;
            if !types::identifier(&name) || names.iter().any(|existing| existing == &name) {
                return Err(Error::MalformedRequest);
            }
            let rendition = state.renditions.get(&name).ok_or(Error::HlsConflict)?;
            let media = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            if media.deleted || media.snapshot.is_none() {
                return Err(Error::HlsConflict);
            }
            writeln!(
                out,
                "#EXT-X-STREAM-INF:BANDWIDTH={},CODECS=\"{}\"\n{name}/index.m3u8",
                rendition.bandwidth, rendition.codecs
            )
            .map_err(|_| Error::CapacityExhausted)?;
            names.push(name.to_owned());
        }
        // Empty publication withdraws the master and permits rendition deletion.
        let revision = state
            .revision
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        state.master = if names.is_empty() {
            None
        } else {
            Some(Snapshot {
                bytes: charge.freeze(out.0),
                tag: format!("\"{}-{revision}\"", stream.generation),
            })
        };
        state.master_names = names;
        state.revision = revision;
        count(&self.metrics.hls_publications);
        Ok(revision)
    }
    pub(super) fn end_stream(&self, stream: &Stream) -> Result<(), Error> {
        let mut state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        if state.deleted {
            return Err(Error::HlsConflict);
        }
        for rendition in state.renditions.values() {
            if !rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .ended
            {
                return Err(Error::HlsConflict);
            }
        }
        state.ended = true;
        Ok(())
    }
    fn retire(rendition: &Rendition) -> Result<(), Error> {
        let mut state = rendition
            .state
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        state.deleted = true;
        state.snapshot = None;
        state.references.clear();
        let now = Instant::now();
        for segment in state.segments.values_mut() {
            if segment.advertised {
                segment.advertised = false;
                segment.expires = now
                    + Duration::from_millis(u64::from(segment.duration_ms) + segment.longest_ms);
            }
        }
        Ok(())
    }
    pub(super) fn delete_rendition(
        &self,
        stream: &Stream,
        name: &str,
        rendition: &Rendition,
    ) -> Result<(), Error> {
        let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        if state.master_names.iter().any(|n| n == name) {
            return Err(Error::HlsConflict);
        }
        Self::retire(rendition)
    }
    pub(super) fn delete_stream(&self, stream: &Stream) -> Result<(), Error> {
        let mut state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        state.deleted = true;
        state.master = None;
        state.master_names.clear();
        for rendition in state.renditions.values() {
            Self::retire(rendition)?;
        }
        Ok(())
    }
    pub(crate) fn sweep(&self) -> Result<(), Error> {
        self.sweep_at(Instant::now())
    }
    fn sweep_at(&self, now: Instant) -> Result<(), Error> {
        let registry = self.registry.lock().map_err(|_| Error::StateUnavailable)?;
        if registry.closed {
            return Ok(());
        }
        let current = self.streams.load_full();
        let mut removed = Vec::new();
        for (name, stream) in current.items.iter() {
            let mut state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
            for rendition in state.renditions.values() {
                let mut media = rendition
                    .state
                    .lock()
                    .map_err(|_| Error::StateUnavailable)?;
                let RenditionState {
                    segments,
                    retired,
                    expired_floor,
                    retained_bytes,
                    ..
                } = &mut *media;
                segments.retain(|sequence, segment| {
                    let keep = segment.advertised || segment.expires > now;
                    if !keep {
                        *retained_bytes -= segment.bytes.len() as u64;
                    }
                    if !keep && expired_floor.is_none_or(|floor| *sequence > floor) {
                        retired.push(*sequence);
                    }
                    keep
                });
                retired.sort_unstable();
            }
            state.renditions.retain(|_, rendition| {
                let Ok(media) = rendition.state.lock() else {
                    return true;
                };
                !(media.deleted
                    && media.segments.is_empty()
                    && rendition.budget.used.load(Ordering::Acquire) == rendition.base
                    && Arc::strong_count(rendition) == 1)
            });
            if state.deleted
                && state.renditions.is_empty()
                && stream.budget.used.load(Ordering::Acquire) == STREAM_BASE
                && Arc::strong_count(stream) == 1
            {
                removed.push(name);
            }
        }
        if !removed.is_empty() {
            let charge = Charge::new(
                &self.global,
                None,
                self.config.max_streams * 512 + 1024,
                &self.metrics,
            )?;
            let mut updated = current.items.clone();
            for name in removed {
                updated.remove(name);
            }
            self.streams.store(Arc::new(Index {
                items: updated,
                _charge: Some(charge),
            }));
        }
        Ok(())
    }
    pub(crate) fn close(&self) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.closed = true;
            let current = self.streams.load_full();
            for stream in current.items.values() {
                let _ = self.delete_stream(stream);
            }
            self.streams.store(self.empty_index.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> Result<(Hls, Arc<Stream>, Arc<Rendition>), Error> {
        let config = HlsConfig {
            secret: Some("disposable-hls-test-secret-0123456789".into()),
            max_segment_bytes: 64 * 1024,
            max_segments: 32,
            rendition_budget: 4 * 1024 * 1024,
            allocation_budget: 16 * 1024 * 1024,
            ..HlsConfig::default()
        };
        config.validate()?;
        let hls = Hls::new(
            config,
            Arc::new(Metrics::default()),
            Arc::new(crate::lifecycle::Lifecycle::default()),
        )?;
        let generation = hls.register("station")?;
        let stream = hls.stream("station", Some(generation))?;
        let generation = hls.register_rendition(
            &stream,
            "aac",
            RenditionInput {
                target_duration: 2,
                window_segments: 6,
                bandwidth: 96000,
                codecs: "mp4a.40.2".into(),
            },
        )?;
        let rendition = hls.rendition(&stream, "aac", Some(generation))?;
        Ok((hls, stream, rendition))
    }
    #[test]
    fn operational_visibility_tracks_publication_and_retention() -> Result<(), Error> {
        let (hls, stream, rendition) = setup()?;
        assert_eq!(hls.operational_streams()?.len(), 1);
        assert_eq!(hls.operational_renditions("station")?.len(), 1);
        assert!(matches!(
            hls.operational_stream("missing"),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            hls.operational_rendition("station", "missing"),
            Err(Error::NotFound)
        ));
        upload(&hls, &rendition, 0)?;
        hls.publish(&rendition, publication(0, 0, 0, false))?;
        let info = hls.operational_rendition("station", "aac")?;
        assert_eq!(info.state, "active");
        assert_eq!(info.playlist_revision, 1);
        assert_eq!(info.media_sequence, Some(0));
        assert_eq!(info.advertised_segment_count, 1);
        assert_eq!(info.retained_bytes, 21);
        assert!(info.last_segment_ingest_at.is_some());
        assert!(info.last_playlist_publication_at.is_some());
        assert_eq!(
            hls.operational_summary()?.retained_bytes,
            info.retained_bytes
        );
        assert!(hls.operational_summary()?.allocation_reserved_bytes > info.retained_bytes);
        hls.end_rendition(&rendition, 1)?;
        assert_eq!(hls.operational_rendition("station", "aac")?.state, "ended");
        assert_eq!(
            hls.operational_rendition("station", "aac")?
                .playlist_revision,
            2
        );
        hls.end_stream(&stream)?;
        assert_eq!(hls.operational_stream("station")?.state, "ended");
        hls.delete_stream(&stream)?;
        assert_eq!(hls.operational_stream("station")?.state, "deleted");
        assert_eq!(
            hls.operational_rendition("station", "aac")?.state,
            "deleted"
        );
        hls.sweep_at(Instant::now() + Duration::from_secs(60))?;
        assert_eq!(hls.operational_summary()?.retained_bytes, 0);
        assert_eq!(
            hls.operational_rendition("station", "aac")?
                .retained_segment_count,
            0
        );
        Ok(())
    }
    fn upload(hls: &Hls, rendition: &Rendition, sequence: u64) -> Result<(), Error> {
        let charge = Charge::new(
            &hls.global,
            Some(&rendition.budget),
            hls.config.max_segment_bytes + 128,
            &hls.metrics,
        )?;
        let mut bytes = charge.buffer(hls.config.max_segment_bytes)?;
        bytes.extend_from_slice(b"immutable-test-object");
        hls.accept(rendition, sequence, 2000, false, charge.freeze(bytes))
    }
    fn publication(revision: u64, start: u64, end: u64, ended: bool) -> Publication {
        Publication {
            expected_revision: revision,
            segments: (start..=end)
                .map(|sequence| Reference {
                    sequence,
                    duration_ms: 2000,
                    discontinuity: false,
                })
                .collect(),
            end: ended,
        }
    }
    #[test]
    fn atomic_publication_revision_grace_and_held_backing() -> Result<(), Error> {
        let (hls, stream, rendition) = setup()?;
        for sequence in 0..6 {
            upload(&hls, &rendition, sequence)?;
        }
        assert_eq!(hls.publish(&rendition, publication(0, 0, 2, false))?, 1);
        let old_snapshot = {
            rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .snapshot
                .as_ref()
                .ok_or(Error::StateUnavailable)?
                .bytes
                .clone()
        };
        assert!(matches!(
            hls.publish(&rendition, publication(0, 0, 2, false)),
            Err(Error::HlsConflict)
        ));
        assert!(matches!(
            hls.publish(&rendition, publication(1, 0, 6, false)),
            Err(Error::MalformedRequest) | Err(Error::HlsConflict)
        ));
        assert_eq!(
            rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .revision,
            1
        );
        hls.master(
            &stream,
            Master {
                expected_revision: 0,
                renditions: vec![types::Identity("aac".into())],
            },
        )?;
        assert!(matches!(
            hls.delete_rendition(&stream, "aac", &rendition),
            Err(Error::HlsConflict)
        ));
        assert_eq!(hls.publish(&rendition, publication(1, 1, 3, false))?, 2);
        let held = {
            rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .segments
                .get(&0)
                .ok_or(Error::StateUnavailable)?
                .bytes
                .clone()
        };
        hls.sweep_at(Instant::now() + Duration::from_secs(7))?;
        assert!(
            rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .segments
                .contains_key(&0)
        );
        hls.sweep_at(Instant::now() + Duration::from_secs(9))?;
        assert!(
            !rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .segments
                .contains_key(&0)
        );
        assert!(matches!(
            upload(&hls, &rendition, 0),
            Err(Error::HlsConflict)
        ));
        let before = hls.global.used.load(Ordering::Acquire);
        drop(held);
        assert_eq!(
            before - hls.global.used.load(Ordering::Acquire),
            hls.config.max_segment_bytes + 128
        );
        assert!(old_snapshot.starts_with(b"#EXTM3U"));
        drop(old_snapshot);
        let global = hls.global.clone();
        hls.close();
        drop(rendition);
        drop(stream);
        drop(hls);
        assert_eq!(global.used.load(Ordering::Acquire), 0);
        Ok(())
    }
    #[test]
    fn stale_generations_and_deleted_identity_retention() -> Result<(), Error> {
        let (hls, stream, rendition) = setup()?;
        upload(&hls, &rendition, 0)?;
        hls.publish(&rendition, publication(0, 0, 0, true))?;
        let previous = stream.generation;
        hls.delete_stream(&stream)?;
        assert!(matches!(hls.register("station"), Err(Error::HlsConflict)));
        drop(rendition);
        drop(stream);
        hls.sweep_at(Instant::now() + Duration::from_secs(31))?;
        let next = hls.register("station")?;
        assert!(next > previous);
        assert!(matches!(
            hls.stream("station", Some(previous)),
            Err(Error::HlsConflict)
        ));
        Ok(())
    }
    #[test]
    fn out_of_order_staging_retirement_does_not_block_lower_sequences() -> Result<(), Error> {
        let (hls, _stream, rendition) = setup()?;
        upload(&hls, &rendition, 100)?;
        hls.sweep_at(Instant::now() + Duration::from_secs(31))?;
        assert!(matches!(
            upload(&hls, &rendition, 100),
            Err(Error::HlsConflict)
        ));
        upload(&hls, &rendition, 0)?;
        hls.publish(&rendition, publication(0, 0, 0, true))?;
        Ok(())
    }
    #[test]
    fn concurrent_publications_have_one_revision_winner() -> Result<(), Error> {
        let (hls, _stream, rendition) = setup()?;
        upload(&hls, &rendition, 0)?;
        let (first, second) = std::thread::scope(|scope| -> Result<_, Error> {
            let first = scope.spawn(|| hls.publish(&rendition, publication(0, 0, 0, false)));
            let second = scope.spawn(|| hls.publish(&rendition, publication(0, 0, 0, false)));
            Ok((
                first.join().map_err(|_| Error::StateUnavailable)?,
                second.join().map_err(|_| Error::StateUnavailable)?,
            ))
        })?;
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        assert!(
            matches!(first, Err(Error::HlsConflict)) || matches!(second, Err(Error::HlsConflict))
        );
        Ok(())
    }
    #[test]
    fn discontinuity_sequence_survives_window_pruning() -> Result<(), Error> {
        let (hls, _stream, rendition) = setup()?;
        for sequence in 0..4 {
            let charge = Charge::new(
                &hls.global,
                Some(&rendition.budget),
                hls.config.max_segment_bytes + 128,
                &hls.metrics,
            )?;
            let mut bytes = charge.buffer(hls.config.max_segment_bytes)?;
            bytes.push(0);
            hls.accept(
                &rendition,
                sequence,
                2000,
                sequence == 0,
                charge.freeze(bytes),
            )?;
        }
        let mut first = publication(0, 0, 2, false);
        first.segments[0].discontinuity = true;
        hls.publish(&rendition, first)?;
        hls.publish(&rendition, publication(1, 1, 3, false))?;
        let state = rendition
            .state
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        assert_eq!(state.discontinuity_sequence, 1);
        let text = std::str::from_utf8(
            &state
                .snapshot
                .as_ref()
                .ok_or(Error::StateUnavailable)?
                .bytes,
        )
        .map_err(|_| Error::StateUnavailable)?;
        assert!(text.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1"));
        assert!(!text.contains("#EXT-X-DISCONTINUITY\n"));
        Ok(())
    }

    #[test]
    fn registry_snapshots_keep_allocation_charges_until_final_reader() -> Result<(), Error> {
        let (hls, _stream, _rendition) = setup()?;
        let previous = hls.streams.load_full();
        hls.register("other")?;
        let before = hls.global.used.load(Ordering::Acquire);
        drop(previous);
        assert_eq!(
            before - hls.global.used.load(Ordering::Acquire),
            hls.config.max_streams * 512 + 1024
        );
        Ok(())
    }

    #[test]
    fn budget_failure_does_not_replace_current_publication() -> Result<(), Error> {
        let (hls, _stream, rendition) = setup()?;
        upload(&hls, &rendition, 0)?;
        hls.publish(&rendition, publication(0, 0, 0, false))?;
        let available = hls.config.rendition_budget - rendition.budget.used.load(Ordering::Acquire);
        let reservation = Charge::new(
            &hls.global,
            Some(&rendition.budget),
            available,
            &hls.metrics,
        )?;
        assert!(matches!(
            hls.publish(&rendition, publication(1, 0, 0, false)),
            Err(Error::CapacityExhausted)
        ));
        assert_eq!(
            rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?
                .revision,
            1
        );
        drop(reservation);
        hls.publish(&rendition, publication(1, 0, 0, true))?;
        Ok(())
    }
}

#[derive(Default, serde::Serialize)]
pub(crate) struct OperationalSummary {
    pub stream_count: usize,
    pub rendition_count: usize,
    pub retained_bytes: u64,
    pub allocation_reserved_bytes: u64,
    pub allocation_budget: usize,
    pub max_uploads: usize,
}
#[derive(serde::Serialize)]
pub(crate) struct StreamInfo {
    pub name: String,
    pub generation: u64,
    pub state: &'static str,
    pub playlist_revision: u64,
    pub rendition_count: usize,
    pub retained_bytes: u64,
}
#[derive(serde::Serialize)]
pub(crate) struct RenditionInfo {
    pub name: String,
    pub generation: u64,
    pub state: &'static str,
    pub bandwidth: u32,
    pub codecs: String,
    pub target_duration: u32,
    pub playlist_revision: u64,
    pub media_sequence: Option<u64>,
    pub advertised_segment_count: usize,
    pub retained_segment_count: usize,
    pub retained_bytes: u64,
    pub allocation_reserved_bytes: usize,
    pub allocation_budget: usize,
    pub last_segment_ingest_at: Option<u64>,
    pub last_playlist_publication_at: Option<u64>,
}
impl Rendition {
    fn operational(&self, name: &str) -> Result<RenditionInfo, Error> {
        let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        Ok(RenditionInfo {
            name: name.to_owned(),
            generation: self.generation,
            state: if state.deleted {
                "deleted"
            } else if state.ended {
                "ended"
            } else {
                "active"
            },
            bandwidth: self.bandwidth,
            codecs: self.codecs.clone(),
            target_duration: self.target,
            playlist_revision: state.revision,
            media_sequence: state.references.first().map(|r| r.sequence),
            advertised_segment_count: state.references.len(),
            retained_segment_count: state.segments.len(),
            retained_bytes: state.retained_bytes,
            allocation_reserved_bytes: self.budget.used.load(Ordering::Relaxed),
            allocation_budget: self.budget.limit(),
            last_segment_ingest_at: state.last_segment_ingest_at,
            last_playlist_publication_at: state.last_playlist_publication_at,
        })
    }
}
impl Stream {
    fn operational(&self, name: &str) -> Result<StreamInfo, Error> {
        let state = self.state.lock().map_err(|_| Error::StateUnavailable)?;
        let mut bytes = 0;
        for rendition in state.renditions.values() {
            bytes += rendition.operational("")?.retained_bytes;
        }
        Ok(StreamInfo {
            name: name.to_owned(),
            generation: self.generation,
            state: if state.deleted {
                "deleted"
            } else if state.ended {
                "ended"
            } else {
                "active"
            },
            playlist_revision: state.revision,
            rendition_count: state.renditions.len(),
            retained_bytes: bytes,
        })
    }
}
impl Hls {
    pub(crate) fn operational_streams(&self) -> Result<Vec<StreamInfo>, Error> {
        let index = self.streams.load();
        let mut items = Vec::with_capacity(index.items.len());
        for (name, stream) in &index.items {
            match stream.operational(name) {
                Ok(info) => items.push(info),
                Err(Error::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(items)
    }
    pub(crate) fn operational_stream(&self, name: &str) -> Result<StreamInfo, Error> {
        self.stream(name, None)?.operational(name)
    }
    pub(crate) fn operational_renditions(&self, name: &str) -> Result<Vec<RenditionInfo>, Error> {
        let stream = self.stream(name, None)?;
        let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
        let mut items = Vec::with_capacity(state.renditions.len());
        for (name, rendition) in &state.renditions {
            items.push(rendition.operational(name)?);
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(items)
    }
    pub(crate) fn operational_rendition(
        &self,
        stream: &str,
        name: &str,
    ) -> Result<RenditionInfo, Error> {
        let stream = self.stream(stream, None)?;
        self.rendition(&stream, name, None)?.operational(name)
    }
    pub(crate) fn operational_summary(&self) -> Result<OperationalSummary, Error> {
        let streams = self.operational_streams()?;
        Ok(OperationalSummary {
            stream_count: streams.len(),
            rendition_count: streams.iter().map(|s| s.rendition_count).sum(),
            retained_bytes: streams.iter().map(|s| s.retained_bytes).sum(),
            allocation_reserved_bytes: self.global.used.load(Ordering::Relaxed) as u64,
            allocation_budget: self.config.allocation_budget,
            max_uploads: self.config.max_uploads,
        })
    }
}
