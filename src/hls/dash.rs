//! MPEG-DASH manifest for ingested fragmented-MP4 audio renditions.
//!
//! The manifest is a view over the same init and media objects HLS serves, so it adds
//! no storage. It is generated per request from the published rendition state, covers
//! only the part of the window after the latest discontinuity, and never touches
//! rendition state.
use super::{
    PLAYLIST_CAP,
    budget::Charge,
    format::Format,
    store::{Hls, Stream},
};
use crate::error::Error;
use bytes::Bytes;
use std::fmt::Write;

pub(super) const MPD_MIME: &str = "application/dash+xml";
pub(super) const MANIFEST: &str = "manifest.mpd";

/// One fMP4 rendition, reduced to what the manifest needs.
pub(super) struct Rep {
    pub name: String,
    pub generation: u64,
    pub family: &'static str,
    pub codecs: String,
    pub bandwidth: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub timescale: u32,
    pub init_id: u64,
    pub first_sequence: u64,
    /// `(start, duration)` per segment, in `timescale` units, contiguous in sequence.
    pub segments: Vec<(u64, u64)>,
}

impl Rep {
    fn first(&self) -> u64 {
        self.segments.first().map_or(0, |s| s.0)
    }
    fn end(&self) -> u64 {
        self.segments.last().map_or(0, |s| s.0 + s.1)
    }
    fn seconds(&self, ticks: u64) -> f64 {
        ticks as f64 / f64::from(self.timescale)
    }
}

pub(super) fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds (proleptic Gregorian, civil-from-days).
fn iso(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn duration(seconds: f64) -> String {
    format!("PT{seconds:.3}S")
}

/// Wall-clock time of media time zero after a publication. Players require
/// `availabilityStartTime` to stay the same across refreshes, so the previous value is
/// kept through ordinary publishing jitter. It moves after a discontinuity, or once the
/// producer's timeline is further from it than a stall or clock drift can be hidden.
pub(super) fn anchor(
    previous: Option<u64>,
    candidate: u64,
    discontinuity: bool,
    target: u64,
) -> u64 {
    let tolerance = (target * 3).max(10) * 1000;
    match previous {
        Some(previous) if !discontinuity && previous.abs_diff(candidate) <= tolerance => previous,
        _ => candidate,
    }
}

/// Render an MPD. `ended` makes it static (on-demand); otherwise it is a live manifest
/// that starts at `start` and was last changed at `published` (both Unix seconds).
pub(super) fn render(
    reps: &[Rep],
    ended: bool,
    target: u32,
    start: u64,
    published: u64,
    query: Option<&str>,
) -> Result<String, Error> {
    if reps.is_empty() || reps.iter().any(|rep| rep.segments.is_empty()) {
        return Err(Error::NotFound);
    }
    let window = reps
        .iter()
        .map(|rep| rep.seconds(rep.end() - rep.first()))
        .fold(0.0, f64::max);
    let mut out = String::with_capacity(2048);
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" \
         profiles=\"urn:mpeg:dash:profile:isoff-live:2011\"",
    );
    let fail = |_| Error::CapacityExhausted;
    if ended {
        writeln!(
            out,
            " type=\"static\" mediaPresentationDuration=\"{}\" minBufferTime=\"{}\">",
            duration(window),
            duration(f64::from(target))
        )
        .map_err(fail)?;
    } else {
        writeln!(
            out,
            " type=\"dynamic\" availabilityStartTime=\"{}\" publishTime=\"{}\" \
             minimumUpdatePeriod=\"{}\" timeShiftBufferDepth=\"{}\" \
             suggestedPresentationDelay=\"{}\" minBufferTime=\"{}\">",
            iso(start),
            iso(published),
            duration(f64::from(target)),
            duration(window),
            duration(f64::from(target) * 2.0),
            duration(f64::from(target)),
        )
        .map_err(fail)?;
    }
    out.push_str(" <Period id=\"0\" start=\"PT0S\">\n");
    let mut families: Vec<&str> = Vec::new();
    for rep in reps {
        if !families.contains(&rep.family) {
            families.push(rep.family);
        }
    }
    for (set, family) in families.iter().enumerate() {
        writeln!(
            out,
            "  <AdaptationSet id=\"{set}\" contentType=\"audio\" mimeType=\"audio/mp4\" \
             segmentAlignment=\"true\" startWithSAP=\"1\">"
        )
        .map_err(fail)?;
        for rep in reps.iter().filter(|rep| rep.family == *family) {
            out.push_str("   <Representation id=\"");
            escape(&rep.name, &mut out);
            out.push_str("\" codecs=\"");
            escape(&rep.codecs, &mut out);
            write!(
                out,
                "\" bandwidth=\"{}\" audioSamplingRate=\"{}\">\n    \
                 <AudioChannelConfiguration \
                 schemeIdUri=\"urn:mpeg:dash:23003:3:audio_channel_configuration:2011\" \
                 value=\"{}\"/>\n    <SegmentTemplate timescale=\"{}\" startNumber=\"{}\"",
                rep.bandwidth, rep.sample_rate, rep.channels, rep.timescale, rep.first_sequence
            )
            .map_err(fail)?;
            if ended {
                write!(out, " presentationTimeOffset=\"{}\"", rep.first()).map_err(fail)?;
            }
            let object = |prefix: &str, name: &str, out: &mut String| {
                out.push_str(prefix);
                escape(&rep.name, out);
                out.push('/');
                out.push_str(name);
                if let Some(query) = query {
                    out.push('?');
                    escape(query, out);
                }
                out.push('"');
            };
            object(
                " initialization=\"",
                &format!("{}-init-{}.mp4", rep.generation, rep.init_id),
                &mut out,
            );
            object(
                " media=\"",
                &format!("{}-$Number$.m4s", rep.generation),
                &mut out,
            );
            out.push_str(">\n     <SegmentTimeline>\n");
            let mut index = 0;
            while index < rep.segments.len() {
                let (start, length) = rep.segments[index];
                let mut run = 0;
                while rep.segments.get(index + run + 1).is_some_and(|next| {
                    next.1 == length && next.0 == start + (run as u64 + 1) * length
                }) {
                    run += 1;
                }
                out.push_str("      <S");
                if index == 0 {
                    write!(out, " t=\"{start}\"").map_err(fail)?;
                }
                write!(out, " d=\"{length}\"").map_err(fail)?;
                if run > 0 {
                    write!(out, " r=\"{run}\"").map_err(fail)?;
                }
                out.push_str("/>\n");
                index += run + 1;
            }
            out.push_str("     </SegmentTimeline>\n    </SegmentTemplate>\n   </Representation>\n");
        }
        out.push_str("  </AdaptationSet>\n");
    }
    out.push_str(" </Period>\n</MPD>\n");
    if out.len() > PLAYLIST_CAP {
        return Err(Error::CapacityExhausted);
    }
    Ok(out)
}

impl Hls {
    /// Build the manifest for an ingested stream; `NotFound` when it has no published
    /// master playlist or no fMP4 rendition with a usable window.
    pub(super) fn dash_manifest(
        &self,
        stream: &Stream,
        query: Option<&str>,
    ) -> Result<(Bytes, String), Error> {
        let renditions = {
            let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
            if state.deleted || state.master.is_none() {
                return Err(Error::NotFound);
            }
            state
                .master_names
                .iter()
                .filter_map(|name| {
                    state
                        .renditions
                        .get(name)
                        .map(|r| (name.clone(), r.clone()))
                })
                .collect::<Vec<_>>()
        };
        let mut reps = Vec::new();
        // Static once every included rendition has ended; a stream can only end after that.
        let mut all_ended = true;
        let mut target = 1;
        // Latest of each, so no segment is announced before it could have existed.
        let (mut anchor_ms, mut published_ms) = (0, 0);
        for (name, rendition) in renditions {
            if rendition.format != Format::Fmp4 {
                continue;
            }
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            let Some(init) = state.current_initialization.clone() else {
                continue;
            };
            if state.deleted || state.snapshot.is_none() {
                continue;
            }
            // A discontinuity may change the initialization segment, which a single
            // period cannot express: serve the window after the latest one.
            let from = state
                .references
                .iter()
                .rposition(|reference| reference.discontinuity)
                .unwrap_or(0);
            let refs = &state.references[from..];
            let Some(first) = refs.first() else { continue };
            let scale = u64::from(init.info.timescale());
            let starts: Option<Vec<u64>> = refs
                .iter()
                .map(|reference| {
                    state
                        .segments
                        .get(&reference.sequence)
                        .and_then(|s| s.start)
                })
                .collect();
            let Some(starts) = starts else { continue };
            let mut segments = Vec::with_capacity(starts.len());
            for (index, reference) in refs.iter().enumerate() {
                let length = match starts.get(index + 1) {
                    Some(next) if *next > starts[index] => next - starts[index],
                    Some(_) => continue,
                    None => (u64::from(reference.duration_ms) * scale / 1000).max(1),
                };
                segments.push((starts[index], length));
            }
            if segments.len() != refs.len() {
                continue;
            }
            let declared = rendition.codecs.as_str();
            let flac = init.info.codec == "flac";
            all_ended &= state.ended;
            anchor_ms = anchor_ms.max(state.dash_anchor_ms.unwrap_or(0));
            published_ms = published_ms.max(state.last_playlist_publication_at.unwrap_or(0));
            target = target.max(rendition.target);
            reps.push(Rep {
                name,
                generation: rendition.generation,
                family: if flac { "flac" } else { "aac" },
                codecs: if flac {
                    "flac".into()
                } else {
                    declared.to_owned()
                },
                bandwidth: rendition.bandwidth,
                // HE-AAC reports its core; the stream is delivered at the SBR rate.
                sample_rate: if declared == "mp4a.40.2" || flac {
                    init.info.properties.sample_rate_hz
                } else {
                    init.info.timescale()
                },
                channels: if declared == "mp4a.40.29" {
                    2
                } else {
                    init.info.properties.channels
                },
                timescale: init.info.timescale(),
                init_id: init.id,
                first_sequence: first.sequence,
                segments,
            });
        }
        let text = render(
            &reps,
            all_ended,
            target,
            anchor_ms.div_ceil(1000),
            published_ms / 1000,
            query,
        )?;
        let charge = Charge::new(
            &self.global,
            Some(&stream.budget),
            PLAYLIST_CAP + 128,
            &self.metrics,
        )?;
        let mut buffer = charge.buffer(PLAYLIST_CAP)?;
        buffer.extend_from_slice(text.as_bytes());
        let bytes = charge.freeze(buffer);
        use sha2::Digest;
        let tag = format!("\"dash-{:x}\"", sha2::Sha256::digest(&bytes));
        Ok((bytes, tag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(segments: Vec<(u64, u64)>) -> Rep {
        Rep {
            name: "aac".into(),
            generation: 7,
            family: "aac",
            codecs: "mp4a.40.2".into(),
            bandwidth: 128_000,
            sample_rate: 44100,
            channels: 2,
            timescale: 44100,
            init_id: 3,
            first_sequence: 10,
            segments,
        }
    }

    #[test]
    fn dates_are_iso_utc() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso(1_781_222_400 + 3661), "2026-06-12T01:01:01Z");
    }

    #[test]
    fn live_manifest_has_timeline_and_runs() -> Result<(), Error> {
        let reps = [rep(vec![
            (0, 88200),
            (88200, 88200),
            (176_400, 88200),
            (264_600, 80000),
        ])];
        let mpd = render(&reps, false, 2, 999_000, 1_000_000, None)?;
        assert!(mpd.contains("type=\"dynamic\""));
        assert!(mpd.contains("startNumber=\"10\""));
        assert!(mpd.contains("initialization=\"aac/7-init-3.mp4\""));
        assert!(mpd.contains("media=\"aac/7-$Number$.m4s\""));
        assert!(mpd.contains("<S t=\"0\" d=\"88200\" r=\"2\"/>"));
        assert!(mpd.contains("<S d=\"80000\"/>"));
        assert!(!mpd.contains("presentationTimeOffset"));
        Ok(())
    }

    #[test]
    fn ended_manifest_is_static_with_offset() -> Result<(), Error> {
        let reps = [rep(vec![(44100, 44100), (88200, 44100)])];
        let mpd = render(&reps, true, 2, 999_000, 1_000_000, None)?;
        assert!(mpd.contains("type=\"static\""));
        assert!(mpd.contains("mediaPresentationDuration=\"PT2.000S\""));
        assert!(mpd.contains("presentationTimeOffset=\"44100\""));
        assert!(!mpd.contains("availabilityStartTime"));
        Ok(())
    }

    #[test]
    fn signed_query_is_escaped_into_every_object_url() -> Result<(), Error> {
        let reps = [rep(vec![(0, 44100)])];
        let mpd = render(&reps, false, 2, 9, 10, Some("exp=1&sig=a\"b"))?;
        assert!(mpd.contains("7-init-3.mp4?exp=1&amp;sig=a&quot;b\""));
        assert!(mpd.contains("7-$Number$.m4s?exp=1&amp;sig=a&quot;b\""));
        Ok(())
    }

    #[test]
    fn empty_or_untimed_input_is_not_found() {
        assert!(matches!(
            render(&[], false, 2, 0, 0, None),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            render(&[rep(vec![])], false, 2, 0, 0, None),
            Err(Error::NotFound)
        ));
    }

    #[test]
    fn separate_codec_families_get_separate_adaptation_sets() -> Result<(), Error> {
        let mut flac = rep(vec![(0, 44100)]);
        flac.name = "flac".into();
        flac.family = "flac";
        flac.codecs = "flac".into();
        let mpd = render(&[rep(vec![(0, 44100)]), flac], false, 2, 9, 10, None)?;
        assert_eq!(mpd.matches("<AdaptationSet").count(), 2);
        Ok(())
    }

    #[test]
    fn anchor_holds_through_jitter_and_moves_after_a_break() {
        assert_eq!(anchor(None, 5_000, false, 2), 5_000);
        assert_eq!(anchor(Some(5_000), 6_500, false, 2), 5_000);
        assert_eq!(anchor(Some(5_000), 4_000, false, 2), 5_000);
        assert_eq!(anchor(Some(5_000), 6_500, true, 2), 6_500);
        assert_eq!(anchor(Some(5_000), 65_000, false, 2), 65_000);
    }
}
