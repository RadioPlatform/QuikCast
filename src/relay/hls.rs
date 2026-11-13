//! Audio-only HLS upstreams for continuous relays.
//!
//! Playlists are parsed and segments are unwrapped into the plain ADTS or MPEG
//! audio byte stream a continuous mount carries. Nothing is decoded,
//! re-encoded or timestamp-corrected; each demuxer only locates the encoded
//! frames inside its container and is bounded in memory and work.
use super::{
    Attempt, Failure, Relay,
    config::{Endpoint, HlsVariant},
    transport::{Reach, Resolved, origin, read_limited},
};
use crate::{error::DisconnectReason, media::Media, protocol::SourceMetadata, server::Runtime};
use bytes::Bytes;
use http::{HeaderMap, Uri};
use std::{future::Future, time::Duration};
use tokio::time::{Instant, sleep};

/// Playlists and segments are buffered whole inside the relay worker's fixed
/// 2 MiB reservation, so both are small by construction.
pub(crate) const MAX_PLAYLIST_BYTES: usize = 128 * 1024;
pub(crate) const MAX_SEGMENT_BYTES: usize = 1024 * 1024;
const MAX_SEGMENTS: usize = 1024;
const MAX_LINE_BYTES: usize = 4096;

// --------------------------------------------------------------------------
// Detection
// --------------------------------------------------------------------------

/// A response is an HLS playlist when its content type says so, or its URL
/// path ends in `.m3u8` (some origins serve playlists as `text/plain`).
pub(crate) fn is_playlist(content_type: Option<&str>, endpoint: &Endpoint) -> bool {
    let by_type = content_type.is_some_and(|value| {
        let value = value
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        value.contains("mpegurl")
    });
    by_type || endpoint.uri.path().to_ascii_lowercase().ends_with(".m3u8")
}

// --------------------------------------------------------------------------
// Playlists
// --------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Variant {
    pub uri: String,
    pub bandwidth: u64,
    pub audio_only: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    pub sequence: u64,
    pub uri: String,
    pub duration_ms: u64,
    pub discontinuity: bool,
    /// Initialization section (`EXT-X-MAP`) in effect for this segment.
    pub map: Option<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MediaPlaylist {
    pub target_duration: u64,
    pub media_sequence: u64,
    pub end: bool,
    pub segments: Vec<Segment>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Playlist {
    Master(Vec<Variant>),
    Media(MediaPlaylist),
}

fn attribute<'a>(list: &'a str, name: &str) -> Option<&'a str> {
    // Attribute lists are `NAME=value,NAME="quoted, value"`.
    let mut rest = list;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, tail) = if let Some(quoted) = after.strip_prefix('"') {
            let end = quoted.find('"')?;
            (&quoted[..end], quoted[end + 1..].trim_start_matches(','))
        } else {
            match after.split_once(',') {
                Some((value, tail)) => (value, tail),
                None => (after, ""),
            }
        };
        if key.trim() == name {
            return Some(value);
        }
        rest = tail;
    }
    None
}

pub(crate) fn parse(text: &str) -> Result<Playlist, Failure> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("#EXTM3U") {
        return Err(Failure::Media);
    }
    let mut variants = Vec::new();
    let mut pending_variant: Option<(u64, bool)> = None;
    let mut segments: Vec<Segment> = Vec::new();
    let mut target_duration: u64 = 0;
    let mut media_sequence: u64 = 0;
    let mut end = false;
    let mut media = false;
    let mut master = false;
    let mut duration_ms = None;
    let mut discontinuity = false;
    let mut map: Option<String> = None;
    for line in lines {
        let line = line.trim();
        if line.len() > MAX_LINE_BYTES {
            return Err(Failure::Media);
        }
        if line.is_empty() {
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT") {
            let (name, value) = tag.split_once(':').map_or((tag, ""), |(n, v)| (n, v));
            match name {
                "-X-STREAM-INF" => {
                    master = true;
                    let bandwidth = attribute(value, "BANDWIDTH")
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(0);
                    let codecs = attribute(value, "CODECS");
                    let video = attribute(value, "RESOLUTION").is_some()
                        || codecs.is_some_and(|c| {
                            c.split(',').any(|codec| {
                                let codec = codec.trim().to_ascii_lowercase();
                                ["avc", "hvc", "hev", "vp0", "vp9", "av01", "dvh", "mp4v"]
                                    .iter()
                                    .any(|p| codec.starts_with(p))
                            })
                        });
                    pending_variant = Some((bandwidth, !video && codecs.is_some()));
                }
                "-X-TARGETDURATION" => {
                    target_duration = value.trim().parse().map_err(|_| Failure::Media)?;
                }
                "-X-MEDIA-SEQUENCE" => {
                    media_sequence = value.trim().parse().map_err(|_| Failure::Media)?;
                }
                "-X-ENDLIST" => end = true,
                "-X-DISCONTINUITY" => discontinuity = true,
                "-X-KEY" => {
                    if attribute(value, "METHOD") != Some("NONE") {
                        return Err(Failure::Media); // encrypted HLS is not supported
                    }
                }
                "-X-BYTERANGE" => return Err(Failure::Media),
                "-X-MAP" => {
                    if attribute(value, "BYTERANGE").is_some() {
                        return Err(Failure::Media);
                    }
                    map = attribute(value, "URI").map(str::to_owned);
                }
                "INF" => {
                    media = true;
                    let seconds: f64 = value
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .parse()
                        .map_err(|_| Failure::Media)?;
                    if !seconds.is_finite() || !(0.0..=3600.0).contains(&seconds) {
                        return Err(Failure::Media);
                    }
                    duration_ms = Some((seconds * 1000.0).round() as u64);
                }
                _ => {}
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // A URI line.
        if let Some((bandwidth, audio_only)) = pending_variant.take() {
            variants.push(Variant {
                uri: line.to_owned(),
                bandwidth,
                audio_only,
            });
            if variants.len() > 64 {
                return Err(Failure::Media);
            }
        } else if let Some(duration_ms) = duration_ms.take() {
            if segments.len() >= MAX_SEGMENTS {
                return Err(Failure::Media);
            }
            segments.push(Segment {
                sequence: media_sequence
                    .checked_add(segments.len() as u64)
                    .ok_or(Failure::Media)?,
                uri: line.to_owned(),
                duration_ms,
                discontinuity: std::mem::take(&mut discontinuity),
                map: map.clone(),
            });
        }
    }
    if master {
        if media {
            return Err(Failure::Media);
        }
        return Ok(Playlist::Master(variants));
    }
    if target_duration == 0 && segments.is_empty() && !end {
        return Err(Failure::Media);
    }
    Ok(Playlist::Media(MediaPlaylist {
        target_duration: target_duration.max(1),
        media_sequence,
        end,
        segments,
    }))
}

/// Picks one variant: audio-only renditions first, then by bandwidth.
pub(crate) fn select_variant(variants: &[Variant], choice: HlsVariant) -> Option<&Variant> {
    let pool: Vec<&Variant> = if variants.iter().any(|v| v.audio_only) {
        variants.iter().filter(|v| v.audio_only).collect()
    } else {
        // Without CODECS the stream cannot be proven audio-only; accept it and
        // let segment validation decide.
        variants.iter().collect()
    };
    match choice {
        HlsVariant::Highest => pool.into_iter().max_by_key(|v| v.bandwidth),
        HlsVariant::Lowest => pool.into_iter().min_by_key(|v| v.bandwidth),
    }
}

// --------------------------------------------------------------------------
// URI resolution
// --------------------------------------------------------------------------

/// Resolves a playlist reference against the playlist's own URL. Fragments are
/// dropped; relative paths are normalized; the result is revalidated as a
/// normal relay endpoint, so userinfo, other schemes and bad ports still fail.
pub(crate) fn resolve(base: &Uri, reference: &str) -> Result<Endpoint, Failure> {
    let reference = reference.split('#').next().unwrap_or("").trim();
    if reference.is_empty() || reference.len() > 2048 {
        return Err(Failure::Media);
    }
    // `name:` before any slash is a URI scheme; only http(s) is followed.
    if let Some((head, _)) = reference.split_once(':')
        && head.starts_with(|c: char| c.is_ascii_alphabetic())
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !matches!(head.to_ascii_lowercase().as_str(), "http" | "https")
    {
        return Err(Failure::Media);
    }
    let scheme = base.scheme_str().ok_or(Failure::Media)?;
    let authority = base.authority().ok_or(Failure::Media)?.as_str();
    let url = if reference.starts_with("http://") || reference.starts_with("https://") {
        reference.to_owned()
    } else if reference.starts_with("//") {
        format!("{scheme}:{reference}")
    } else if reference.starts_with('/') {
        format!("{scheme}://{authority}{}", normalize(reference))
    } else {
        let directory = match base.path().rfind('/') {
            Some(at) => &base.path()[..=at],
            None => "/",
        };
        format!(
            "{scheme}://{authority}{}",
            normalize(&format!("{directory}{reference}"))
        )
    };
    Endpoint::parse(&url).map_err(|_| Failure::Media)
}

/// Removes `.` and `..` path segments, keeping any query string.
fn normalize(path_and_query: &str) -> String {
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    let mut result = format!("/{}", out.join("/"));
    if path.ends_with('/') && result != "/" {
        result.push('/');
    }
    if let Some(query) = query {
        result.push('?');
        result.push_str(query);
    }
    result
}

// --------------------------------------------------------------------------
// Segment demuxing
// --------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Audio {
    pub media: Media,
    pub bytes: Vec<u8>,
}

fn is_adts(data: &[u8]) -> bool {
    data.len() >= 2 && data[0] == 0xFF && data[1] & 0xF6 == 0xF0
}
fn is_mpeg_audio(data: &[u8]) -> bool {
    // Layer I-III, MPEG 1/2/2.5; ADTS (layer 00) is tested first.
    data.len() >= 2 && data[0] == 0xFF && data[1] & 0xE0 == 0xE0 && data[1] & 0x06 != 0
}
fn codec_of(data: &[u8]) -> Option<Media> {
    if is_adts(data) {
        Some(Media::Aac)
    } else if is_mpeg_audio(data) {
        Some(Media::Mp3)
    } else {
        None
    }
}

/// Unwraps one segment into its encoded audio bytes. `init` is the
/// `EXT-X-MAP` initialization section for fragmented MP4 segments.
pub(crate) fn demux(segment: &[u8], init: Option<&[u8]>) -> Result<Audio, Failure> {
    if segment.len() > MAX_SEGMENT_BYTES {
        return Err(Failure::Media);
    }
    if segment.first() == Some(&0x47) && segment.get(188).is_none_or(|b| *b == 0x47) {
        return transport_stream(segment);
    }
    if segment.starts_with(b"ID3") || codec_of(segment).is_some() {
        return packed(segment);
    }
    if segment
        .get(4..8)
        .is_some_and(|t| matches!(t, b"ftyp" | b"styp" | b"moof"))
    {
        let init = init.ok_or(Failure::Media)?;
        return fragmented_mp4(init, segment);
    }
    Err(Failure::Media)
}

/// Packed audio: optional ID3v2 tags, then bare ADTS or MPEG audio frames.
fn packed(segment: &[u8]) -> Result<Audio, Failure> {
    let mut at = 0;
    while segment[at..].starts_with(b"ID3") {
        let header = segment.get(at..at + 10).ok_or(Failure::Media)?;
        if header[6..10].iter().any(|b| b & 0x80 != 0) {
            return Err(Failure::Media);
        }
        let size = header[6..10]
            .iter()
            .fold(0usize, |n, b| (n << 7) | usize::from(*b));
        let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
        at = at
            .checked_add(10 + size + footer)
            .filter(|end| *end <= segment.len())
            .ok_or(Failure::Media)?;
    }
    let audio = &segment[at..];
    let media = codec_of(audio).ok_or(Failure::Media)?;
    Ok(Audio {
        media,
        bytes: audio.to_vec(),
    })
}

/// MPEG-TS: follows PAT -> PMT to the first audio elementary stream and
/// concatenates its PES payloads.
fn transport_stream(segment: &[u8]) -> Result<Audio, Failure> {
    if !segment.len().is_multiple_of(188) {
        return Err(Failure::Media);
    }
    let mut pmt_pid = None;
    let mut audio_pid = None;
    let mut media = None;
    let mut out = Vec::with_capacity(segment.len());
    for packet in segment.as_chunks::<188>().0 {
        if packet[0] != 0x47 || packet[1] & 0x80 != 0 || packet[3] & 0xC0 != 0 {
            // Sync loss, transport error indicator, or scrambling.
            return Err(Failure::Media);
        }
        let start = packet[1] & 0x40 != 0;
        let pid = (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2]);
        let adaptation = packet[3] & 0x20 != 0;
        let has_payload = packet[3] & 0x10 != 0;
        if !has_payload {
            continue;
        }
        let mut offset = 4;
        if adaptation {
            offset += 1 + usize::from(packet[4]);
        }
        let Some(payload) = packet.get(offset..) else {
            return Err(Failure::Media);
        };
        if pid == 0 && pmt_pid.is_none() {
            if let Some(section) = psi_section(payload, start) {
                // table_id 0, then program loop starting at byte 8.
                if section.first() == Some(&0) && section.len() >= 12 {
                    let end = (3 + (usize::from(section[1] & 0x0F) << 8 | usize::from(section[2])))
                        .min(section.len())
                        .saturating_sub(4);
                    let mut at = 8;
                    while at + 4 <= end {
                        let program = u16::from_be_bytes([section[at], section[at + 1]]);
                        let pid =
                            (u16::from(section[at + 2] & 0x1F) << 8) | u16::from(section[at + 3]);
                        if program != 0 {
                            pmt_pid = Some(pid);
                            break;
                        }
                        at += 4;
                    }
                }
            }
        } else if Some(pid) == pmt_pid && audio_pid.is_none() {
            if let Some(section) = psi_section(payload, start)
                && section.first() == Some(&2)
                && section.len() >= 16
            {
                let end = (3 + (usize::from(section[1] & 0x0F) << 8 | usize::from(section[2])))
                    .min(section.len())
                    .saturating_sub(4);
                let info = usize::from(section[10] & 0x0F) << 8 | usize::from(section[11]);
                let mut at = 12 + info;
                while at + 5 <= end {
                    let stream_type = section[at];
                    let es_pid =
                        (u16::from(section[at + 1] & 0x1F) << 8) | u16::from(section[at + 2]);
                    let es_info =
                        usize::from(section[at + 3] & 0x0F) << 8 | usize::from(section[at + 4]);
                    match stream_type {
                        0x0F => {
                            audio_pid = Some(es_pid);
                            media = Some(Media::Aac);
                            break;
                        }
                        0x03 | 0x04 => {
                            audio_pid = Some(es_pid);
                            media = Some(Media::Mp3);
                            break;
                        }
                        _ => {}
                    }
                    at += 5 + es_info;
                }
            }
        } else if Some(pid) == audio_pid {
            let data = if start {
                // PES header: 00 00 01 stream_id len(2) flags(2) header_len.
                if payload.len() < 9 || payload[..3] != [0, 0, 1] {
                    return Err(Failure::Media);
                }
                payload
                    .get(9 + usize::from(payload[8])..)
                    .ok_or(Failure::Media)?
            } else {
                payload
            };
            out.extend_from_slice(data);
        }
    }
    let media = media.ok_or(Failure::Media)?;
    if out.is_empty() || codec_of(&out) != Some(media) {
        return Err(Failure::Media);
    }
    Ok(Audio { media, bytes: out })
}

/// Returns the PSI section bytes (starting at table_id) of a TS payload.
fn psi_section(payload: &[u8], start: bool) -> Option<&[u8]> {
    if !start {
        return None;
    }
    let pointer = usize::from(*payload.first()?);
    payload.get(1 + pointer..)
}

// ---- fragmented MP4 (AAC-LC) ----------------------------------------------

struct Mp4Box<'a> {
    kind: [u8; 4],
    start: usize,
    header: usize,
    data: &'a [u8],
}
fn boxes(bytes: &[u8]) -> Result<Vec<Mp4Box<'_>>, Failure> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let head = bytes.get(at..at + 8).ok_or(Failure::Media)?;
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = [head[4], head[5], head[6], head[7]];
        let (size, header) = match size {
            0 => (bytes.len() - at, 8),
            1 => {
                let wide = bytes.get(at + 8..at + 16).ok_or(Failure::Media)?;
                let wide = u64::from_be_bytes(wide.try_into().map_err(|_| Failure::Media)?);
                (usize::try_from(wide).map_err(|_| Failure::Media)?, 16)
            }
            n => (n, 8),
        };
        if size < header || at.checked_add(size).is_none_or(|end| end > bytes.len()) {
            return Err(Failure::Media);
        }
        out.push(Mp4Box {
            kind,
            start: at,
            header,
            data: &bytes[at + header..at + size],
        });
        if out.len() > 256 {
            return Err(Failure::Media);
        }
        at += size;
    }
    Ok(out)
}
fn child<'a>(parent: &'a [u8], kind: &[u8; 4]) -> Result<Mp4Box<'a>, Failure> {
    boxes(parent)?
        .into_iter()
        .find(|b| &b.kind == kind)
        .ok_or(Failure::Media)
}

/// ADTS header fields taken from an MP4 AudioSpecificConfig (AAC-LC family).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AdtsConfig {
    profile: u8,
    frequency: u8,
    channels: u8,
}
fn descriptor(bytes: &[u8]) -> Result<(u8, &[u8], &[u8]), Failure> {
    let tag = *bytes.first().ok_or(Failure::Media)?;
    let mut length = 0usize;
    let mut at = 1;
    loop {
        let b = *bytes.get(at).ok_or(Failure::Media)?;
        at += 1;
        if at > 5 {
            return Err(Failure::Media);
        }
        length = (length << 7) | usize::from(b & 0x7F);
        if b & 0x80 == 0 {
            break;
        }
    }
    let body = bytes.get(at..at + length).ok_or(Failure::Media)?;
    Ok((tag, body, &bytes[at + length..]))
}
fn adts_config(init: &[u8]) -> Result<AdtsConfig, Failure> {
    let top = boxes(init)?;
    let moov = top
        .iter()
        .find(|b| &b.kind == b"moov")
        .ok_or(Failure::Media)?;
    let trak = child(moov.data, b"trak")?;
    let mdia = child(trak.data, b"mdia")?;
    let minf = child(mdia.data, b"minf")?;
    let stbl = child(minf.data, b"stbl")?;
    let stsd = child(stbl.data, b"stsd")?;
    // version/flags (4) + entry count (4), then the sample entry box.
    let entries = stsd.data.get(8..).ok_or(Failure::Media)?;
    let entry = boxes(entries)?.into_iter().next().ok_or(Failure::Media)?;
    if &entry.kind != b"mp4a" {
        return Err(Failure::Media); // alac, fLaC, ec-3 and others are not relayed
    }
    // AudioSampleEntry: 28 bytes before the child boxes.
    let esds = child(entry.data.get(28..).ok_or(Failure::Media)?, b"esds")?;
    let mut rest = esds.data.get(4..).ok_or(Failure::Media)?;
    let mut config = None;
    // ES_Descriptor -> DecoderConfigDescriptor -> DecoderSpecificInfo.
    let (tag, es, _) = descriptor(rest)?;
    if tag != 3 || es.len() < 3 {
        return Err(Failure::Media);
    }
    let flags = es[2];
    let mut at = 3;
    if flags & 0x80 != 0 {
        at += 2;
    }
    if flags & 0x40 != 0 {
        at += 1 + usize::from(*es.get(at).ok_or(Failure::Media)?);
    }
    if flags & 0x20 != 0 {
        at += 2;
    }
    rest = es.get(at..).ok_or(Failure::Media)?;
    let (tag, decoder, _) = descriptor(rest)?;
    if tag == 4 && decoder.len() > 13 {
        let (tag, asc, _) = descriptor(&decoder[13..])?;
        if tag == 5 {
            config = Some(asc);
        }
    }
    let asc = config.ok_or(Failure::Media)?;
    if asc.len() < 2 {
        return Err(Failure::Media);
    }
    asc_config(asc)
}
/// Reads an AudioSpecificConfig. HE-AAC (object 5) and HE-AACv2 (object 29)
/// wrap an AAC-LC core: ADTS carries the core's rate and profile, and the
/// decoder recovers SBR/PS implicitly, so the frames themselves pass through.
fn asc_config(asc: &[u8]) -> Result<AdtsConfig, Failure> {
    if asc.len() < 2 {
        return Err(Failure::Media);
    }
    let mut object = asc[0] >> 3;
    let frequency = ((asc[0] & 7) << 1) | (asc[1] >> 7);
    let channels = (asc[1] >> 3) & 0x0F;
    if object == 5 || object == 29 {
        // After object (5), frequency (4) and channels (4) come the extension
        // frequency (4 bits) and the core object type (5 bits).
        let bit = |n: usize| -> Result<u8, Failure> {
            Ok((asc.get(n / 8).ok_or(Failure::Media)? >> (7 - n % 8)) & 1)
        };
        let bits = |from: usize, count: usize| -> Result<u8, Failure> {
            (from..from + count).try_fold(0u8, |v, n| Ok((v << 1) | bit(n)?))
        };
        if bits(13, 4)? == 15 {
            return Err(Failure::Media); // explicit extension rate; not a table rate
        }
        object = bits(17, 5)?;
    }
    if !(1..=4).contains(&object) || frequency > 12 || !(1..=7).contains(&channels) {
        return Err(Failure::Media); // AAC family with a table sample rate only
    }
    Ok(AdtsConfig {
        profile: object - 1,
        frequency,
        channels,
    })
}
fn adts_header(config: AdtsConfig, payload: usize) -> Result<[u8; 7], Failure> {
    let length = payload + 7;
    if length >= 1 << 13 {
        return Err(Failure::Media);
    }
    Ok([
        0xFF,
        0xF1,
        (config.profile << 6) | (config.frequency << 2) | (config.channels >> 2),
        ((config.channels & 3) << 6) | ((length >> 11) as u8 & 3),
        (length >> 3) as u8,
        (((length & 7) as u8) << 5) | 0x1F,
        0xFC,
    ])
}
fn be32(b: &[u8], at: usize) -> Result<u32, Failure> {
    Ok(u32::from_be_bytes(
        b.get(at..at + 4)
            .ok_or(Failure::Media)?
            .try_into()
            .map_err(|_| Failure::Media)?,
    ))
}
/// One `moof`/`mdat` pair becomes consecutive ADTS frames.
fn fragmented_mp4(init: &[u8], fragment: &[u8]) -> Result<Audio, Failure> {
    let config = adts_config(init)?;
    let top = boxes(fragment)?;
    let moof = top
        .iter()
        .find(|b| &b.kind == b"moof")
        .ok_or(Failure::Media)?;
    let mdat = top
        .iter()
        .find(|b| &b.kind == b"mdat")
        .ok_or(Failure::Media)?;
    let payload_start = mdat.start + mdat.header;
    let payload_end = payload_start + mdat.data.len();
    let mut out = Vec::with_capacity(mdat.data.len() + mdat.data.len() / 64 * 7);
    let trafs: Vec<_> = boxes(moof.data)?
        .into_iter()
        .filter(|b| &b.kind == b"traf")
        .collect();
    if trafs.len() != 1 {
        return Err(Failure::Media);
    }
    let traf = &trafs[0];
    let tfhd = child(traf.data, b"tfhd")?;
    let flags = be32(tfhd.data, 0)? & 0x00FF_FFFF;
    let mut at = 8;
    let mut base = moof.start as i64;
    if flags & 0x01 != 0 {
        let wide = tfhd.data.get(at..at + 8).ok_or(Failure::Media)?;
        base = i64::try_from(u64::from_be_bytes(
            wide.try_into().map_err(|_| Failure::Media)?,
        ))
        .map_err(|_| Failure::Media)?;
        at += 8;
    }
    if flags & 0x02 != 0 {
        at += 4;
    }
    if flags & 0x08 != 0 {
        at += 4;
    }
    let mut default_size = None;
    if flags & 0x10 != 0 {
        default_size = Some(be32(tfhd.data, at)? as usize);
    }
    let mut cursor: Option<usize> = None;
    let mut runs = 0;
    for run in boxes(traf.data)?.into_iter().filter(|b| &b.kind == b"trun") {
        runs += 1;
        let head = be32(run.data, 0)?;
        let flags = head & 0x00FF_FFFF;
        let count = be32(run.data, 4)? as usize;
        if count == 0 || count > 65536 {
            return Err(Failure::Media);
        }
        let mut at = 8;
        if flags & 0x01 != 0 {
            let offset = be32(run.data, at)? as i32;
            at += 4;
            let position = base
                .checked_add(i64::from(offset))
                .and_then(|p| usize::try_from(p).ok())
                .ok_or(Failure::Media)?;
            cursor = Some(position);
        }
        if flags & 0x04 != 0 {
            at += 4;
        }
        let mut position = cursor.ok_or(Failure::Media)?;
        for _ in 0..count {
            if flags & 0x100 != 0 {
                at += 4;
            }
            let size = if flags & 0x200 != 0 {
                let n = be32(run.data, at)? as usize;
                at += 4;
                n
            } else {
                default_size.ok_or(Failure::Media)?
            };
            if flags & 0x400 != 0 {
                at += 4;
            }
            if flags & 0x800 != 0 {
                at += 4;
            }
            let end = position.checked_add(size).ok_or(Failure::Media)?;
            let frame = fragment.get(position..end).ok_or(Failure::Media)?;
            // Samples must come from inside this fragment's media data.
            if position < payload_start || end > payload_end {
                return Err(Failure::Media);
            }
            out.extend_from_slice(&adts_header(config, size)?);
            out.extend_from_slice(frame);
            position = end;
        }
        cursor = Some(position);
    }
    if runs == 0 || out.is_empty() {
        return Err(Failure::Media);
    }
    Ok(Audio {
        media: Media::Aac,
        bytes: out,
    })
}

// --------------------------------------------------------------------------
// Pulling a live playlist into a mount
// --------------------------------------------------------------------------

/// Initialization sections are small; this is the same ceiling HLS ingest uses.
const MAX_INIT_BYTES: usize = 256 * 1024;
/// Consecutive transient fetch failures tolerated before the attempt fails.
const MAX_FETCH_FAILURES: u32 = 3;

/// Runs `work`, ending early when the server, the relay or (once connected)
/// the source generation is cancelled.
async fn guarded<T>(
    runtime: &Runtime,
    context: &Attempt<'_>,
    generation: Option<&crate::mounts::Generation>,
    work: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    tokio::select! {biased;
        _ = runtime.shutdown.cancelled() => Err(Failure::Cancelled),
        _ = context.cancel.cancelled() => Err(Failure::Cancelled),
        _ = async {
            match generation {
                Some(generation) => generation.cancelled.cancelled().await,
                // Drain only stops new attempts; a connected relay carries on.
                None => runtime.lifecycle.drained().await,
            }
        } => Err(match generation {
            Some(generation) if generation.administratively_cancelled() => Failure::Administrative,
            _ => Failure::Cancelled,
        }),
        result = work => result,
    }
}

impl Relay {
    /// Follows an audio-only HLS playlist and republishes its audio on the
    /// mount as one continuous stream. The newest segments are fetched first,
    /// so listeners hear roughly "now minus two segments".
    pub(super) async fn attempt_hls(
        &self,
        revision: u64,
        index: usize,
        runtime: &Runtime,
        context: &Attempt<'_>,
        response: hyper::Response<hyper::body::Incoming>,
    ) -> Result<(), Failure> {
        let upstream = &self.upstreams[index];
        let mount = runtime
            .mounts()
            .get(&self.config.mount)
            .cloned()
            .ok_or(Failure::Internal)?;
        let resolved: Resolved = response
            .extensions()
            .get::<Resolved>()
            .cloned()
            .ok_or(Failure::Internal)?;
        let within = Duration::from_millis(self.config.audio_timeout_ms);
        // Credentials follow the origin that accepted them, never a CDN.
        let auth_origin = resolved.endpoint.clone();
        let authenticated = resolved.authenticated;
        let credentials = |target: &Endpoint| {
            if authenticated && origin(target) == origin(&auth_origin) {
                upstream.auth.as_ref()
            } else {
                None
            }
        };
        // A public upstream may not point Quikcast at another origin that is on
        // a private or local network: addresses a playlist names are untrusted.
        let public = resolved.public;
        let reach = |target: &Endpoint| {
            if public && origin(target) != origin(&auth_origin) {
                Reach::PublicOnly
            } else {
                Reach::Trusted
            }
        };

        let first = guarded(
            runtime,
            context,
            None,
            read_limited(response.into_body(), MAX_PLAYLIST_BYTES, within),
        )
        .await?;
        self.count_body(revision, runtime, first.len())?;
        let mut playlist_endpoint = resolved.endpoint.clone();
        let mut playlist = parse_bytes(&first)?;
        if let Playlist::Master(variants) = &playlist {
            let variant =
                select_variant(variants, self.config.hls_variant).ok_or(Failure::Media)?;
            playlist_endpoint = resolve(&playlist_endpoint.uri, &variant.uri)?;
            let bytes = guarded(
                runtime,
                context,
                None,
                context.transport.fetch(
                    &playlist_endpoint,
                    &self.config,
                    credentials(&playlist_endpoint),
                    context.tasks,
                    context.own,
                    MAX_PLAYLIST_BYTES,
                    reach(&playlist_endpoint),
                ),
            )
            .await?;
            self.count_body(revision, runtime, bytes.len())?;
            playlist = parse_bytes(&bytes)?;
        }
        let Playlist::Media(mut current) = playlist else {
            return Err(Failure::Media); // a master that points at another master
        };

        let mut lease: Option<crate::mounts::SourceLease> = None;
        let mut claimed: Option<Media> = None;
        let mut next_sequence: Option<u64> = None;
        let mut init: Option<(Uri, Bytes)> = None;
        let mut failures = 0u32;
        let mut last_audio = Instant::now();
        loop {
            // First pass joins near the live edge; later passes continue where
            // they left off, or jump forward if the window moved past us.
            let start = match next_sequence {
                None => current
                    .segments
                    .len()
                    .checked_sub(2)
                    .map_or(current.media_sequence, |at| current.segments[at].sequence),
                Some(n) => n.max(current.media_sequence),
            };
            let pending: Vec<Segment> = current
                .segments
                .iter()
                .filter(|s| s.sequence >= start)
                .cloned()
                .collect();
            for segment in pending {
                let generation = lease.as_ref().map(|l| l.generation.clone());
                let fetched = guarded(
                    runtime,
                    context,
                    generation.as_deref(),
                    self.fetch_segment(
                        context,
                        &playlist_endpoint,
                        &segment,
                        &mut init,
                        &credentials,
                        &reach,
                        revision,
                        runtime,
                    ),
                )
                .await;
                let audio = match fetched {
                    Ok(audio) => audio,
                    // Expired from the window before we got to it: skip ahead.
                    Err(Failure::Status(404 | 410)) => {
                        next_sequence = Some(segment.sequence + 1);
                        continue;
                    }
                    // Structural problems (unsupported container, bad framing)
                    // will not fix themselves; transport errors might.
                    Err(Failure::Media) => {
                        if let Some(lease) = lease.as_mut() {
                            lease.reason = DisconnectReason::MalformedInput;
                        }
                        return Err(Failure::Media);
                    }
                    Err(Failure::Blocked) => return Err(Failure::Blocked),
                    Err(
                        error @ (Failure::Cancelled | Failure::Administrative | Failure::Internal),
                    ) => {
                        if matches!(error, Failure::Cancelled)
                            && runtime.shutdown.is_cancelled()
                            && let Some(lease) = lease.as_mut()
                        {
                            lease.reason = DisconnectReason::Shutdown;
                        }
                        return Err(error);
                    }
                    Err(error) => {
                        failures += 1;
                        if failures >= MAX_FETCH_FAILURES {
                            return Err(error);
                        }
                        break; // try again after the next playlist reload
                    }
                };
                failures = 0;
                next_sequence = Some(segment.sequence + 1);
                match (&claimed, audio.media) {
                    (None, media) => {
                        let metadata = SourceMetadata {
                            headers: HeaderMap::new(),
                            media,
                            connection: Default::default(),
                        };
                        let mut new = mount.claim(metadata).map_err(|error| match error {
                            crate::error::Error::DuplicateSource => Failure::Ownership,
                            crate::error::Error::ShuttingDown
                            | crate::error::Error::ServerDraining => Failure::Cancelled,
                            crate::error::Error::StateUnavailable => Failure::Internal,
                            _ => Failure::Capacity,
                        })?;
                        new.start().map_err(|_| Failure::Internal)?;
                        self.connected(revision, index, runtime, &mount, &new)?;
                        claimed = Some(media);
                        lease = Some(new);
                    }
                    (Some(first), media) if *first != media => {
                        // The upstream changed codec mid-stream: start over so
                        // listeners get a fresh generation with the right type.
                        if let Some(lease) = lease.as_mut() {
                            lease.reason = DisconnectReason::MalformedInput;
                        }
                        return Err(Failure::Media);
                    }
                    _ => {}
                }
                let lease = lease.as_mut().ok_or(Failure::Internal)?;
                lease
                    .publish(
                        &audio.bytes,
                        &runtime.metrics,
                        runtime.limits.ring_bytes.min(crate::config::CHUNK_BYTES),
                    )
                    .map_err(|_| {
                        lease.reason = DisconnectReason::MalformedInput;
                        Failure::Media
                    })?;
                self.audio_published(revision, runtime, &mount, audio.bytes.len())?;
                last_audio = Instant::now();
            }
            if current.end {
                if let Some(lease) = lease.as_mut() {
                    lease.finish().map_err(|_| Failure::Media)?;
                }
                return Err(Failure::Eof);
            }
            // A live window should keep moving; three target durations without
            // new audio (and never less than the configured deadline) is a stall.
            let stall = within.max(Duration::from_secs(
                current.target_duration.saturating_mul(3),
            ));
            if last_audio.elapsed() > stall {
                if let Some(lease) = lease.as_mut() {
                    lease.reason = DisconnectReason::SourceTimeout;
                }
                return Err(Failure::AudioTimeout);
            }
            let generation = lease.as_ref().map(|l| l.generation.clone());
            let pause = Duration::from_millis((current.target_duration * 500).clamp(500, 5000));
            guarded(runtime, context, generation.as_deref(), async {
                sleep(pause).await;
                Ok(())
            })
            .await?;
            let bytes = guarded(
                runtime,
                context,
                generation.as_deref(),
                context.transport.fetch(
                    &playlist_endpoint,
                    &self.config,
                    credentials(&playlist_endpoint),
                    context.tasks,
                    context.own,
                    MAX_PLAYLIST_BYTES,
                    reach(&playlist_endpoint),
                ),
            )
            .await;
            match bytes {
                Ok(bytes) => {
                    self.count_body(revision, runtime, bytes.len())?;
                    failures = 0;
                    match parse_bytes(&bytes)? {
                        Playlist::Media(next) => current = next,
                        Playlist::Master(_) => return Err(Failure::Media),
                    }
                }
                Err(error @ (Failure::Cancelled | Failure::Administrative | Failure::Internal)) => {
                    return Err(error);
                }
                Err(error) => {
                    failures += 1;
                    if failures >= MAX_FETCH_FAILURES {
                        return Err(error);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_segment<'c>(
        &self,
        context: &Attempt<'_>,
        playlist: &Endpoint,
        segment: &Segment,
        init: &mut Option<(Uri, Bytes)>,
        credentials: &impl Fn(&Endpoint) -> Option<&'c http::HeaderValue>,
        reach: &impl Fn(&Endpoint) -> Reach,
        revision: u64,
        runtime: &Runtime,
    ) -> Result<Audio, Failure> {
        let target = resolve(&playlist.uri, &segment.uri)?;
        let body = context
            .transport
            .fetch(
                &target,
                &self.config,
                credentials(&target),
                context.tasks,
                context.own,
                MAX_SEGMENT_BYTES,
                reach(&target),
            )
            .await?;
        self.count_body(revision, runtime, body.len())?;
        let mut section = None;
        if let Some(map) = &segment.map {
            let map = resolve(&playlist.uri, map)?;
            if init.as_ref().is_none_or(|(uri, _)| *uri != map.uri) {
                let bytes = context
                    .transport
                    .fetch(
                        &map,
                        &self.config,
                        credentials(&map),
                        context.tasks,
                        context.own,
                        MAX_INIT_BYTES,
                        reach(&map),
                    )
                    .await?;
                self.count_body(revision, runtime, bytes.len())?;
                *init = Some((map.uri.clone(), bytes));
            }
            section = init.as_ref().map(|(_, bytes)| bytes.clone());
        }
        demux(&body, section.as_deref())
    }
}

fn parse_bytes(bytes: &[u8]) -> Result<Playlist, Failure> {
    parse(std::str::from_utf8(bytes).map_err(|_| Failure::Media)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TS: &[u8] = include_bytes!("../../fixtures/hls/tone-0.ts");
    const AAC: &[u8] = include_bytes!("../../fixtures/hls-audio/packed-aac-0.aac");
    const MP3: &[u8] = include_bytes!("../../fixtures/hls-audio/packed-mp3-0.mp3");
    const INIT: &[u8] = include_bytes!("../../fixtures/hls-audio/aac-init.mp4");
    const FRAGMENT: &[u8] = include_bytes!("../../fixtures/hls-audio/aac-0.m4s");

    fn uri(text: &str) -> Uri {
        text.parse()
            .unwrap_or_else(|_| Uri::from_static("http://invalid.example/"))
    }
    fn frames(adts: &[u8]) -> usize {
        let (mut at, mut n) = (0, 0);
        while at + 7 <= adts.len() {
            assert!(is_adts(&adts[at..]), "ADTS sync lost at {at}");
            let len = ((usize::from(adts[at + 3] & 3)) << 11)
                | (usize::from(adts[at + 4]) << 3)
                | (usize::from(adts[at + 5]) >> 5);
            assert!(len >= 7, "bad ADTS length");
            at += len;
            n += 1;
        }
        assert_eq!(at, adts.len(), "ADTS stream must end on a frame boundary");
        n
    }

    #[test]
    fn media_playlist_fields_and_defaults() {
        let text = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:5.9,title\nseg100.aac\n#EXT-X-DISCONTINUITY\n#EXTINF:6.0,\nhttps://cdn.example/seg101.aac?x=1\n";
        let Ok(Playlist::Media(p)) = parse(text) else {
            panic!("not a media playlist");
        };
        assert_eq!(
            (p.target_duration, p.media_sequence, p.end),
            (6, 100, false)
        );
        assert_eq!(p.segments.len(), 2);
        assert_eq!(p.segments[0].sequence, 100);
        assert_eq!(p.segments[0].duration_ms, 5900);
        assert!(!p.segments[0].discontinuity && p.segments[1].discontinuity);
        assert_eq!(p.segments[1].sequence, 101);
        assert_eq!(p.segments[1].uri, "https://cdn.example/seg101.aac?x=1");
        let Ok(Playlist::Media(p)) =
            parse("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\na.ts\n#EXT-X-ENDLIST\n")
        else {
            panic!();
        };
        assert!(p.end);
    }

    #[test]
    fn fixture_playlist_carries_the_initialization_map() {
        let text = include_str!("../../fixtures/hls-audio/aac.m3u8");
        let Ok(Playlist::Media(p)) = parse(text) else {
            panic!();
        };
        assert_eq!(p.segments.len(), 4);
        assert_eq!(p.segments[0].map.as_deref(), Some("aac-init.mp4"));
        assert!(p.end);
    }

    #[test]
    fn master_playlist_prefers_audio_only_and_honours_choice() {
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=320000,CODECS=\"mp4a.40.2\"\nhigh.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=640x360\nvideo.m3u8\n";
        let Ok(Playlist::Master(variants)) = parse(text) else {
            panic!();
        };
        assert_eq!(variants.len(), 3);
        assert_eq!(
            select_variant(&variants, HlsVariant::Highest).map(|v| v.uri.as_str()),
            Some("high.m3u8")
        );
        assert_eq!(
            select_variant(&variants, HlsVariant::Lowest).map(|v| v.uri.as_str()),
            Some("low.m3u8")
        );
        // Without CODECS nothing is provably audio-only; fall back to bandwidth.
        let Ok(Playlist::Master(v)) = parse(
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=10\na.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=20\nb.m3u8\n",
        ) else {
            panic!();
        };
        assert_eq!(
            select_variant(&v, HlsVariant::Highest).map(|v| v.uri.as_str()),
            Some("b.m3u8")
        );
        assert!(select_variant(&[], HlsVariant::Highest).is_none());
    }

    #[test]
    fn unsupported_and_malformed_playlists_are_rejected() {
        for text in [
            "",
            "not a playlist",
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:2,\na.ts\n",
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n#EXT-X-BYTERANGE:100@0\na.ts\n",
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"i.mp4\",BYTERANGE=\"10@0\"\n#EXTINF:2,\na.mp4\n",
            "#EXTM3U\n#EXT-X-TARGETDURATION:x\n",
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:abc,\na.ts\n",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nm.m3u8\n#EXTINF:2,\nseg.ts\n",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        // Unencrypted key declarations are fine.
        assert!(
            parse("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:2,\na.ts\n")
                .is_ok()
        );
        let many = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n{}",
            "#EXTINF:2,\na.ts\n".repeat(MAX_SEGMENTS + 1)
        );
        assert!(parse(&many).is_err());
    }

    #[test]
    fn references_resolve_like_a_browser() -> Result<(), Failure> {
        let base = uri("https://a.example:8443/radio/live/index.m3u8?token=1");
        for (reference, expected) in [
            ("seg1.aac", "https://a.example:8443/radio/live/seg1.aac"),
            (
                "./seg1.aac?x=2",
                "https://a.example:8443/radio/live/seg1.aac?x=2",
            ),
            ("../seg1.aac", "https://a.example:8443/radio/seg1.aac"),
            ("../../../seg1.aac", "https://a.example:8443/seg1.aac"),
            ("/abs/seg1.aac", "https://a.example:8443/abs/seg1.aac"),
            ("//cdn.example/x.aac", "https://cdn.example/x.aac"),
            (
                "http://other.example/x.aac#frag",
                "http://other.example/x.aac",
            ),
            (
                "seg1.aac#ignored",
                "https://a.example:8443/radio/live/seg1.aac",
            ),
        ] {
            assert_eq!(
                resolve(&base, reference)?.uri.to_string(),
                expected,
                "{reference}"
            );
        }
        for bad in ["", "#only", "ftp://x/y", "https://user:pw@x.example/y"] {
            assert!(resolve(&base, bad).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn playlist_detection_uses_content_type_or_extension() -> Result<(), Failure> {
        let url = |s: &str| Endpoint::parse(s).map_err(|_| Failure::Media);
        let stream = url("http://a.example/live")?;
        let list = url("http://a.example/live/index.M3U8?x=1")?;
        assert!(is_playlist(Some("application/vnd.apple.mpegurl"), &stream));
        assert!(is_playlist(Some("audio/x-mpegURL; charset=utf-8"), &stream));
        assert!(is_playlist(Some("text/plain"), &list));
        assert!(is_playlist(None, &list));
        assert!(!is_playlist(Some("audio/mpeg"), &stream));
        assert!(!is_playlist(None, &stream));
        Ok(())
    }

    #[test]
    fn transport_stream_aac_is_unwrapped_into_adts() -> Result<(), Failure> {
        let audio = demux(TS, None)?;
        assert_eq!(audio.media, Media::Aac);
        assert!(frames(&audio.bytes) > 30);
        // Every segment of the fixture set unwraps cleanly.
        for n in 0..8 {
            let data =
                std::fs::read(format!("fixtures/hls/tone-{n}.ts")).map_err(|_| Failure::Media)?;
            assert_eq!(demux(&data, None)?.media, Media::Aac);
        }
        Ok(())
    }

    #[test]
    fn packed_aac_and_mp3_lose_only_their_id3_tag() -> Result<(), Failure> {
        let aac = demux(AAC, None)?;
        assert_eq!(aac.media, Media::Aac);
        assert_eq!(frames(&aac.bytes), frames(&AAC[0x49..]));
        assert!(aac.bytes.len() < AAC.len());
        let mp3 = demux(MP3, None)?;
        assert_eq!(mp3.media, Media::Mp3);
        assert!(is_mpeg_audio(&mp3.bytes) && mp3.bytes.len() < MP3.len());
        // Bare frames pass through unchanged.
        assert_eq!(demux(&aac.bytes, None)?.bytes, aac.bytes);
        Ok(())
    }

    #[test]
    fn fragmented_mp4_aac_becomes_adts_frames() -> Result<(), Failure> {
        let audio = demux(FRAGMENT, Some(INIT))?;
        assert_eq!(audio.media, Media::Aac);
        let count = frames(&audio.bytes);
        assert!(count > 50, "{count} frames");
        // The ADTS header carries the track's sample rate and channel layout.
        let config = adts_config(INIT)?;
        assert_eq!(
            audio.bytes[2],
            (config.profile << 6) | (config.frequency << 2) | (config.channels >> 2)
        );
        // Every fixture fragment converts, with no initialization it cannot.
        for n in 0..4 {
            let data = std::fs::read(format!("fixtures/hls-audio/aac-{n}.m4s"))
                .map_err(|_| Failure::Media)?;
            assert!(frames(&demux(&data, Some(INIT))?.bytes) > 0);
        }
        assert!(demux(FRAGMENT, None).is_err());
        Ok(())
    }

    #[test]
    fn real_fdk_he_aac_fragments_become_adts_with_the_core_header() -> Result<(), Failure> {
        // FDK-AAC wrote HE-AAC (core 22.05 kHz stereo) and HE-AACv2 (core 22.05 kHz mono).
        for (init, media, header) in [
            (
                &include_bytes!("../../fixtures/hls-audio/heaac-init.mp4")[..],
                &include_bytes!("../../fixtures/hls-audio/heaac-0.m4s")[..],
                [0xff, 0xf1, 0x5c, 0x80],
            ),
            (
                &include_bytes!("../../fixtures/hls-audio/heaacv2-init.mp4")[..],
                &include_bytes!("../../fixtures/hls-audio/heaacv2-0.m4s")[..],
                [0xff, 0xf1, 0x5c, 0x40],
            ),
        ] {
            let audio = demux(media, Some(init))?;
            assert_eq!(audio.media, Media::Aac);
            assert!(frames(&audio.bytes) > 30);
            assert_eq!(audio.bytes[..2], header[..2]);
            assert_eq!(audio.bytes[2], header[2]);
            assert_eq!(audio.bytes[3] & 0xc0, header[3] & 0xc0);
        }
        Ok(())
    }

    #[test]
    fn he_aac_configs_resolve_to_the_aac_lc_core() {
        // AAC-LC, 44.1 kHz, stereo.
        assert_eq!(
            asc_config(&[0x12, 0x10])
                .ok()
                .map(|c| (c.profile, c.frequency, c.channels)),
            Some((1, 4, 2))
        );
        // HE-AAC: object 5, core 22.05 kHz stereo, output 44.1 kHz, core object 2.
        assert_eq!(
            asc_config(&[0x2B, 0x92, 0x08, 0x00]).ok().map(|c| (
                c.profile,
                c.frequency,
                c.channels
            )),
            Some((1, 7, 2))
        );
        // HE-AACv2: object 29, core 22.05 kHz mono, output 44.1 kHz, core object 2.
        assert_eq!(
            asc_config(&[0xEB, 0x8A, 0x08, 0x00]).ok().map(|c| (
                c.profile,
                c.frequency,
                c.channels
            )),
            Some((1, 7, 1))
        );
        // Truncated, and objects outside the AAC family, are refused.
        assert!(asc_config(&[0x2B, 0x92]).is_err());
        assert!(asc_config(&[0x32, 0x10]).is_err());
    }

    #[test]
    fn hostile_segments_fail_without_panicking() {
        let mut cases: Vec<Vec<u8>> = vec![
            vec![],
            vec![0x47],
            vec![0; 188],
            b"ID3".to_vec(),
            b"ID3\x04\x00\x00\x00\x00\x7f\x7f".to_vec(),
            b"ID3\x04\x00\x00\x80\x00\x00\x00".to_vec(),
            vec![0xFF, 0xF1],
            b"\0\0\0\x10ftypiso6".to_vec(),
            b"\0\0\0\x08moof".to_vec(),
            vec![0xAB; 4096],
        ];
        // Truncations and bit flips of valid segments.
        for data in [TS, AAC, MP3, FRAGMENT] {
            for cut in [1, 7, 187, 189, 4096, data.len() / 2, data.len() - 1] {
                cases.push(data[..cut.min(data.len())].to_vec());
            }
            for at in [0, 3, 5, 9, 200, 400] {
                let mut flipped = data.to_vec();
                if at < flipped.len() {
                    flipped[at] ^= 0xFF;
                }
                cases.push(flipped);
            }
        }
        for case in cases {
            let _ = demux(&case, Some(INIT));
            let _ = demux(&case, None);
        }
        // Oversized segments are refused before any work.
        assert!(demux(&vec![0x47; MAX_SEGMENT_BYTES + 1], None).is_err());
    }
}
