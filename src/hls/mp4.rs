//! Bounded ISO BMFF audio initialization/fragment structure, never sample decoding.
use crate::{error::Error, media::flac};
pub(super) const INIT_CAP: usize = 256 * 1024;
const BOX_LIMIT: usize = 1024;
const DEPTH_LIMIT: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Properties {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub bits_per_sample: Option<u8>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Init {
    pub codec: &'static str,
    pub properties: Properties,
    track: u32,
    timescale: u32,
    duration: u32,
    size: u32,
    config: [u8; 64],
    config_len: usize,
}
impl Init {
    pub(super) fn timescale(&self) -> u32 {
        self.timescale
    }
}
#[derive(Clone, Copy)]
struct BoxRef<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    start: usize,
    header: usize,
}
fn u32_at(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(
        b.get(at..at + 4)
            .ok_or(Error::MalformedMedia)?
            .try_into()
            .map_err(|_| Error::MalformedMedia)?,
    ))
}
fn u16_at(b: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_be_bytes(
        b.get(at..at + 2)
            .ok_or(Error::MalformedMedia)?
            .try_into()
            .map_err(|_| Error::MalformedMedia)?,
    ))
}
struct Boxes<'a> {
    bytes: &'a [u8],
    pos: usize,
    count: usize,
}
impl<'a> Boxes<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            count: 0,
        }
    }
}
impl<'a> Iterator for Boxes<'a> {
    type Item = Result<BoxRef<'a>, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos == self.bytes.len() {
            return None;
        }
        let result = (|| {
            self.count += 1;
            if self.count > BOX_LIMIT {
                return Err(Error::MalformedMedia);
            }
            let at = self.pos;
            let b = self.bytes.get(at..).ok_or(Error::MalformedMedia)?;
            let n = u32_at(b, 0)?;
            let kind = b
                .get(4..8)
                .ok_or(Error::MalformedMedia)?
                .try_into()
                .map_err(|_| Error::MalformedMedia)?;
            let (n, header) = if n == 1 {
                (
                    usize::try_from(u64::from_be_bytes(
                        b.get(8..16)
                            .ok_or(Error::MalformedMedia)?
                            .try_into()
                            .map_err(|_| Error::MalformedMedia)?,
                    ))
                    .map_err(|_| Error::MalformedMedia)?,
                    16,
                )
            } else {
                (n as usize, 8)
            };
            // Size-zero (through EOF) is deliberately excluded from immutable typed objects.
            if n < header || n > b.len() {
                return Err(Error::MalformedMedia);
            }
            self.pos = at.checked_add(n).ok_or(Error::MalformedMedia)?;
            Ok(BoxRef {
                kind,
                data: &b[header..n],
                start: at,
                header,
            })
        })();
        if result.is_err() {
            self.pos = self.bytes.len();
        }
        Some(result)
    }
}
fn tree(b: &[u8], depth: usize, count: &mut usize) -> Result<(), Error> {
    if depth > DEPTH_LIMIT {
        return Err(Error::MalformedMedia);
    }
    for item in Boxes::new(b) {
        let item = item?;
        *count += 1;
        if *count > BOX_LIMIT {
            return Err(Error::MalformedMedia);
        }
        if matches!(&item.kind, b"sinf" | b"senc" | b"saiz" | b"saio" | b"pssh") {
            return Err(Error::UnsupportedMedia);
        }
        let prefix = match &item.kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"moof" | b"traf"
            | b"dinf" | b"edts" | b"udta" => Some(0),
            b"stsd" | b"dref" => Some(8),
            b"mp4a" | b"fLaC" => Some(28),
            b"meta" => Some(4),
            _ => None,
        };
        if let Some(prefix) = prefix {
            tree(
                item.data.get(prefix..).ok_or(Error::MalformedMedia)?,
                depth + 1,
                count,
            )?;
        }
    }
    Ok(())
}
fn one<'a>(b: &'a [u8], kind: &[u8; 4]) -> Result<BoxRef<'a>, Error> {
    let mut found = None;
    for item in Boxes::new(b) {
        let item = item?;
        if &item.kind == kind {
            if found.is_some() {
                return Err(Error::MalformedMedia);
            }
            found = Some(item);
        }
    }
    found.ok_or(Error::MalformedMedia)
}
fn full(b: &[u8], version: u8, flags: u32) -> Result<(), Error> {
    if b.get(..4)
        != Some(&[
            version,
            (flags >> 16) as u8,
            (flags >> 8) as u8,
            flags as u8,
        ])
    {
        return Err(Error::MalformedMedia);
    }
    Ok(())
}
fn descriptor(b: &[u8]) -> Result<(u8, &[u8]), Error> {
    let tag = *b.first().ok_or(Error::MalformedMedia)?;
    let mut len = 0usize;
    let mut p = 1;
    loop {
        let v = *b.get(p).ok_or(Error::MalformedMedia)?;
        p += 1;
        if p > 5 {
            return Err(Error::MalformedMedia);
        }
        len = (len << 7) | usize::from(v & 127);
        if v & 128 == 0 {
            break;
        }
    }
    Ok((
        tag,
        b.get(p..p.checked_add(len).ok_or(Error::MalformedMedia)?)
            .ok_or(Error::MalformedMedia)?,
    ))
}
/// (core object type, core sampling frequency index, core channels, SBR/PS signalled)
/// from an AudioSpecificConfig. Explicit HE-AAC (object 5) and HE-AACv2 (object 29)
/// wrap a core object; backward-compatible signalling appends the 0x2b7 sync
/// extension after an AAC-LC core.
fn audio_specific(config: &[u8]) -> Result<(u8, u8, u8, bool), Error> {
    let bits = |from: usize, count: usize| -> Result<u16, Error> {
        (from..from + count).try_fold(0u16, |v, n| {
            let byte = config.get(n / 8).ok_or(Error::MalformedMedia)?;
            Ok((v << 1) | u16::from((byte >> (7 - n % 8)) & 1))
        })
    };
    let object = bits(0, 5)? as u8;
    let index = bits(5, 4)? as u8;
    let ch = bits(9, 4)? as u8;
    if object == 5 || object == 29 {
        if bits(13, 4)? == 15 {
            return Err(Error::UnsupportedMedia);
        }
        return Ok((bits(17, 5)? as u8, index, ch, true));
    }
    let enhanced = object == 2 && bits(16, 11).is_ok_and(|v| v == 0x2b7);
    Ok((object, index, ch, enhanced))
}
fn asc(esds: &[u8]) -> Result<&[u8], Error> {
    full(esds, 0, 0)?;
    let (tag, es) = descriptor(&esds[4..])?;
    if tag != 3 || es.len() < 3 {
        return Err(Error::MalformedMedia);
    }
    let flags = es[2];
    let mut at = 3;
    if flags & 128 != 0 {
        at += 2;
    }
    if flags & 64 != 0 {
        let n = usize::from(*es.get(at).ok_or(Error::MalformedMedia)?);
        at += 1 + n;
    }
    if flags & 32 != 0 {
        at += 2;
    }
    let (tag, decoder) = descriptor(es.get(at..).ok_or(Error::MalformedMedia)?)?;
    if tag != 4 || decoder.len() < 13 || decoder[0] != 0x40 || decoder[1] >> 2 != 5 {
        return Err(Error::UnsupportedMedia);
    }
    let (tag, config) = descriptor(&decoder[13..])?;
    if tag != 5 || !(2..=64).contains(&config.len()) {
        return Err(Error::MalformedMedia);
    }
    Ok(config)
}
pub(super) fn initialization(bytes: &[u8], codec: &str) -> Result<Init, Error> {
    if bytes.len() > INIT_CAP {
        return Err(Error::BodyTooLarge);
    }
    tree(bytes, 0, &mut 0)?;
    let ftyp = one(bytes, b"ftyp")?;
    if ftyp.data.len() < 8 || !ftyp.data.len().is_multiple_of(4) {
        return Err(Error::MalformedMedia);
    }
    let brand = ftyp.data[..4]
        .as_chunks::<4>()
        .0
        .iter()
        .chain(ftyp.data[8..].as_chunks::<4>().0.iter())
        .any(|v| {
            v == b"iso6"
                || v == b"iso7"
                || v == b"iso8"
                || v == b"iso9"
                || v == b"cmfc"
                || v == b"cmfs"
        });
    if !brand {
        return Err(Error::UnsupportedMedia);
    }
    let moov = one(bytes, b"moov")?;
    if ftyp.start >= moov.start {
        return Err(Error::MalformedMedia);
    }
    for item in Boxes::new(bytes) {
        if matches!(&item?.kind, b"mdat" | b"moof") {
            return Err(Error::MalformedMedia);
        }
    }
    let mvhd = one(moov.data, b"mvhd")?;
    let version = *mvhd.data.first().ok_or(Error::MalformedMedia)?;
    let duration = match version {
        0 => mvhd.data.get(16..20),
        1 => mvhd.data.get(24..32),
        _ => None,
    }
    .ok_or(Error::MalformedMedia)?;
    if duration.iter().any(|v| *v != 0) {
        return Err(Error::MalformedMedia);
    }
    let trak = one(moov.data, b"trak")?;
    let tkhd = one(trak.data, b"tkhd")?;
    let (track_at, duration_at, width) = match tkhd.data.first() {
        Some(0) => (12, 20, 4),
        Some(1) => (20, 28, 8),
        _ => return Err(Error::MalformedMedia),
    };
    let track = u32_at(tkhd.data, track_at)?;
    if track == 0
        || tkhd
            .data
            .get(duration_at..duration_at + width)
            .ok_or(Error::MalformedMedia)?
            .iter()
            .any(|v| *v != 0)
    {
        return Err(Error::MalformedMedia);
    }
    let mdia = one(trak.data, b"mdia")?;
    let hdlr = one(mdia.data, b"hdlr")?;
    if hdlr.data.get(8..12) != Some(b"soun") {
        return Err(Error::UnsupportedMedia);
    }
    let mdhd = one(mdia.data, b"mdhd")?;
    let timescale = u32_at(
        mdhd.data,
        match mdhd.data.first() {
            Some(0) => 12,
            Some(1) => 20,
            _ => return Err(Error::MalformedMedia),
        },
    )?;
    if timescale == 0 {
        return Err(Error::MalformedMedia);
    }
    let minf = one(mdia.data, b"minf")?;
    let dref = one(one(minf.data, b"dinf")?.data, b"dref")?;
    full(dref.data, 0, 0)?;
    if u32_at(dref.data, 4)? != 1 {
        return Err(Error::UnsupportedMedia);
    }
    let url = one(&dref.data[8..], b"url ")?;
    full(url.data, 0, 1)?;
    if url.data.len() != 4 {
        return Err(Error::UnsupportedMedia);
    }
    if Boxes::new(&dref.data[8..]).count() != 1 {
        return Err(Error::UnsupportedMedia);
    }
    let stbl = one(minf.data, b"stbl")?;
    for kind in [b"stts", b"stsc", b"stco"] {
        let table = one(stbl.data, kind)?;
        full(table.data, 0, 0)?;
        if table.data.len() != 8 || u32_at(table.data, 4)? != 0 {
            return Err(Error::MalformedMedia);
        }
    }
    let stsz = one(stbl.data, b"stsz")?;
    full(stsz.data, 0, 0)?;
    if stsz.data.len() != 12 || u32_at(stsz.data, 8)? != 0 {
        return Err(Error::MalformedMedia);
    }
    let stsd = one(stbl.data, b"stsd")?;
    full(stsd.data, 0, 0)?;
    if u32_at(stsd.data, 4)? != 1 {
        return Err(Error::UnsupportedMedia);
    }
    let mut entries = Boxes::new(&stsd.data[8..]);
    let entry = entries.next().ok_or(Error::MalformedMedia)??;
    if entries.next().is_some() {
        return Err(Error::UnsupportedMedia);
    }
    if entry.data.len() < 28 || u16_at(entry.data, 6)? != 1 || u16_at(entry.data, 8)? != 0 {
        return Err(Error::UnsupportedMedia);
    }
    let channels = u16_at(entry.data, 16)?;
    let rate = u32_at(entry.data, 24)? >> 16;
    // HE-AAC and HE-AACv2 describe the AAC-LC core; the sample entry may show the
    // doubled SBR output rate, and HE-AACv2 may show stereo for a mono core.
    let mut sbr = false;
    let (configuration, properties) = match (&entry.kind, codec) {
        (b"mp4a", "aac") => {
            let config = asc(one(&entry.data[28..], b"esds")?.data)?;
            let (profile, index, ch, enhanced) = audio_specific(config)?;
            if profile != 2 || index > 12 || ch == 0 || ch > 7 {
                return Err(Error::UnsupportedMedia);
            }
            sbr = enhanced;
            let properties = Properties {
                sample_rate_hz: [
                    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025,
                    8000, 7350,
                ][usize::from(index)],
                channels: if ch == 7 { 8 } else { ch },
                bits_per_sample: None,
            };
            (config, properties)
        }
        (b"fLaC", "flac") => {
            let data = one(&entry.data[28..], b"dfLa")?.data;
            full(data, 0, 0)?;
            let mut at = 4;
            let mut info = None;
            let mut last = false;
            let mut blocks = 0;
            while at < data.len() {
                let h = data.get(at..at + 4).ok_or(Error::MalformedMedia)?;
                if last {
                    return Err(Error::MalformedMedia);
                }
                let n = (usize::from(h[1]) << 16) | (usize::from(h[2]) << 8) | usize::from(h[3]);
                last = h[0] & 128 != 0;
                let payload = data.get(at + 4..at + 4 + n).ok_or(Error::MalformedMedia)?;
                if blocks == 0 {
                    if h[0] & 127 != 0 {
                        return Err(Error::MalformedMedia);
                    }
                    info = Some((payload, flac::streaminfo(payload)?));
                } else if h[0] & 127 == 0 || h[0] & 127 == 127 {
                    return Err(Error::MalformedMedia);
                }
                at += 4 + n;
                blocks += 1;
                if blocks > 128 {
                    return Err(Error::MalformedMedia);
                }
            }
            if !last {
                return Err(Error::MalformedMedia);
            }
            let (config, info) = info.ok_or(Error::MalformedMedia)?;
            (
                config,
                Properties {
                    sample_rate_hz: info.sample_rate_hz,
                    channels: info.channels,
                    bits_per_sample: Some(info.bits_per_sample),
                },
            )
        }
        _ => return Err(Error::UnsupportedMedia),
    };
    let rate_ok = rate == 0
        || rate == properties.sample_rate_hz
        || (sbr && rate == properties.sample_rate_hz * 2);
    let channels_ok = channels == u16::from(properties.channels)
        || (sbr && properties.channels == 1 && channels == 2);
    if !channels_ok || !rate_ok {
        return Err(Error::MalformedMedia);
    }
    let mvex = one(moov.data, b"mvex")?;
    if mvex.start < trak.start {
        return Err(Error::MalformedMedia);
    }
    let trex = one(mvex.data, b"trex")?;
    full(trex.data, 0, 0)?;
    if trex.data.len() != 24 || u32_at(trex.data, 4)? != track || u32_at(trex.data, 8)? != 1 {
        return Err(Error::MalformedMedia);
    }
    let mut config = [0; 64];
    config[..configuration.len()].copy_from_slice(configuration);
    Ok(Init {
        codec: if codec == "aac" { "aac" } else { "flac" },
        properties,
        track,
        timescale,
        duration: u32_at(trex.data, 12)?,
        size: u32_at(trex.data, 16)?,
        config,
        config_len: configuration.len(),
    })
}
/// Validate a media fragment; returns its base media decode time in track timescale units.
pub(super) fn fragment(bytes: &[u8], init: &Init) -> Result<u64, Error> {
    tree(bytes, 0, &mut 0)?;
    let moof = one(bytes, b"moof")?;
    let mdat = one(bytes, b"mdat")?;
    if mdat.start <= moof.start || mdat.data.is_empty() {
        return Err(Error::MalformedMedia);
    }
    for b in Boxes::new(bytes) {
        if matches!(&b?.kind, b"moov" | b"ftyp") {
            return Err(Error::MalformedMedia);
        }
    }
    let mfhd = one(moof.data, b"mfhd")?;
    full(mfhd.data, 0, 0)?;
    if mfhd.data.len() != 8 {
        return Err(Error::MalformedMedia);
    }
    let traf = one(moof.data, b"traf")?;
    let tfhd = one(traf.data, b"tfhd")?;
    let b = tfhd.data;
    let flags = u32_at(b, 0)?;
    if flags >> 24 != 0
        || flags & 0x020000 == 0
        || flags & !0x02003a != 0
        || u32_at(b, 4)? != init.track
    {
        return Err(Error::MalformedMedia);
    }
    let mut at = 8;
    let mut duration = init.duration;
    let mut size = init.size;
    for mask in [2, 8, 16, 32] {
        if flags & mask != 0 {
            let v = u32_at(b, at)?;
            at += 4;
            match mask {
                2 => {
                    if v != 1 {
                        return Err(Error::MalformedMedia);
                    }
                }
                8 => duration = v,
                16 => size = v,
                _ => {}
            }
        }
    }
    if at != b.len() {
        return Err(Error::MalformedMedia);
    }
    let tfdt = one(traf.data, b"tfdt")?;
    let start = match tfdt.data.first() {
        Some(0) => {
            full(tfdt.data, 0, 0)?;
            if tfdt.data.len() != 8 {
                return Err(Error::MalformedMedia);
            }
            u64::from(u32_at(tfdt.data, 4)?)
        }
        Some(1) => {
            full(tfdt.data, 1, 0)?;
            if tfdt.data.len() != 12 {
                return Err(Error::MalformedMedia);
            }
            (u64::from(u32_at(tfdt.data, 4)?) << 32) | u64::from(u32_at(tfdt.data, 8)?)
        }
        _ => return Err(Error::MalformedMedia),
    };
    let mut cursor = mdat.start + mdat.header;
    let end = cursor + mdat.data.len();
    let mut samples = 0usize;
    let mut runs = 0;
    for item in Boxes::new(traf.data) {
        let item = item?;
        if &item.kind != b"trun" {
            continue;
        }
        let b = item.data;
        let vf = u32_at(b, 0)?;
        let flags = vf & 0xffffff;
        if vf >> 24 > 1 || flags & !0xf05 != 0 {
            return Err(Error::MalformedMedia);
        }
        let count = u32_at(b, 4)? as usize;
        samples = samples.checked_add(count).ok_or(Error::MalformedMedia)?;
        if count == 0 || samples > 65536 {
            return Err(Error::MalformedMedia);
        }
        let mut at = 8;
        if flags & 1 != 0 {
            let offset = u32_at(b, at)? as i32;
            at += 4;
            let start = (moof.start as i64)
                .checked_add(i64::from(offset))
                .ok_or(Error::MalformedMedia)?;
            if usize::try_from(start).ok() != Some(cursor) {
                return Err(Error::MalformedMedia);
            }
        } else if runs == 0 {
            return Err(Error::MalformedMedia);
        }
        if flags & 4 != 0 {
            u32_at(b, at)?;
            at += 4;
        }
        for _ in 0..count {
            let mut d = duration;
            let mut n = size;
            for mask in [0x100, 0x200, 0x400, 0x800] {
                if flags & mask != 0 {
                    let v = u32_at(b, at)?;
                    at += 4;
                    match mask {
                        0x100 => d = v,
                        0x200 => n = v,
                        _ => {}
                    }
                }
            }
            if d == 0 || n == 0 {
                return Err(Error::MalformedMedia);
            }
            cursor = cursor
                .checked_add(n as usize)
                .ok_or(Error::MalformedMedia)?;
            if cursor > end {
                return Err(Error::MalformedMedia);
            }
        }
        if at != b.len() {
            return Err(Error::MalformedMedia);
        }
        runs += 1;
    }
    if runs == 0 || cursor != end {
        return Err(Error::MalformedMedia);
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;
    const AAC: &[u8] = include_bytes!("../../fixtures/hls-audio/aac-init.mp4");
    const FLAC: &[u8] = include_bytes!("../../fixtures/hls-audio/flac-init.mp4");
    const AAC_MEDIA: &[u8] = include_bytes!("../../fixtures/hls-audio/aac-0.m4s");
    const FLAC_MEDIA: &[u8] = include_bytes!("../../fixtures/hls-audio/flac-0.m4s");
    #[test]
    fn real_fdk_he_aac_objects_report_the_lc_core() -> Result<(), Error> {
        const HE: &[u8] = include_bytes!("../../fixtures/hls-audio/heaac-init.mp4");
        const HE_MEDIA: &[u8] = include_bytes!("../../fixtures/hls-audio/heaac-0.m4s");
        const HE2: &[u8] = include_bytes!("../../fixtures/hls-audio/heaacv2-init.mp4");
        const HE2_MEDIA: &[u8] = include_bytes!("../../fixtures/hls-audio/heaacv2-0.m4s");
        let one = initialization(HE, "aac")?;
        // 44.1 kHz stereo output from a 22.05 kHz stereo core.
        assert_eq!(one.properties.sample_rate_hz, 22050);
        assert_eq!(one.properties.channels, 2);
        fragment(HE_MEDIA, &one)?;
        let two = initialization(HE2, "aac")?;
        // HE-AACv2: a 22.05 kHz mono core whose sample entry says stereo.
        assert_eq!(two.properties.sample_rate_hz, 22050);
        assert_eq!(two.properties.channels, 1);
        fragment(HE2_MEDIA, &two)?;
        // The relaxed rate and channel checks apply only when SBR/PS is signalled.
        for (init, rate) in [(HE, 22050u32), (HE2, 22050)] {
            let mut bad = init.to_vec();
            let at = bad
                .windows(4)
                .position(|v| v == b"mp4a")
                .ok_or(Error::StateUnavailable)?;
            bad[at + 28..at + 32].copy_from_slice(&((rate * 3) << 16).to_be_bytes());
            assert!(initialization(&bad, "aac").is_err());
        }
        Ok(())
    }
    #[test]
    fn audio_specific_config_forms() -> Result<(), Error> {
        assert_eq!(audio_specific(&[0x12, 0x10])?, (2, 4, 2, false));
        // Backward-compatible SBR: AAC-LC core, 0x2b7 sync, then the extension.
        assert_eq!(
            audio_specific(&[0x13, 0x90, 0x56, 0xe5, 0xa0])?,
            (2, 7, 2, true)
        );
        // Explicit HE-AAC (object 5) and HE-AACv2 (object 29).
        assert_eq!(audio_specific(&[0x2b, 0x92, 0x08, 0x00])?, (2, 7, 2, true));
        assert_eq!(audio_specific(&[0xeb, 0x8a, 0x08, 0x00])?, (2, 7, 1, true));
        assert!(audio_specific(&[0x2b, 0x92]).is_err());
        Ok(())
    }
    #[test]
    fn real_aac_and_flac_objects_and_track_consistency() -> Result<(), Error> {
        let a = initialization(AAC, "aac")?;
        let f = initialization(FLAC, "flac")?;
        assert_eq!(
            f.properties,
            Properties {
                sample_rate_hz: 48000,
                channels: 2,
                bits_per_sample: Some(16)
            }
        );
        assert_eq!(a.properties.sample_rate_hz, 48000);
        fragment(AAC_MEDIA, &a)?;
        fragment(FLAC_MEDIA, &f)?;
        assert!(initialization(AAC, "flac").is_err());
        assert!(initialization(FLAC, "aac").is_err());
        for data in [AAC, FLAC, AAC_MEDIA, FLAC_MEDIA] {
            for n in [0, 1, 7, data.len() - 1] {
                assert!(if data == AAC || data == FLAC {
                    initialization(&data[..n], "aac").is_err()
                } else {
                    fragment(&data[..n], &a).is_err()
                });
            }
            for size in [0, 1, 7, u32::MAX] {
                let mut bad = data.to_vec();
                bad[..4].copy_from_slice(&size.to_be_bytes());
                assert!(tree(&bad, 0, &mut 0).is_err());
            }
        }
        let mut bad = AAC_MEDIA.to_vec();
        let at = bad
            .windows(4)
            .position(|v| v == b"tfhd")
            .ok_or(Error::StateUnavailable)?;
        bad[at + 8..at + 12].copy_from_slice(&2u32.to_be_bytes());
        assert!(fragment(&bad, &a).is_err());
        let mut bad = AAC.to_vec();
        let at = bad
            .windows(4)
            .position(|v| v == b"mp4a")
            .ok_or(Error::StateUnavailable)?;
        bad[at..at + 4].copy_from_slice(b"alac");
        assert!(initialization(&bad, "aac").is_err());
        let mut bad = AAC.to_vec();
        let at = bad
            .windows(4)
            .position(|v| v == b"soun")
            .ok_or(Error::StateUnavailable)?;
        bad[at..at + 4].copy_from_slice(b"vide");
        assert!(initialization(&bad, "aac").is_err());
        let mut harmless = AAC.to_vec();
        harmless.extend_from_slice(&[0, 0, 0, 8, b'f', b'r', b'e', b'e']);
        assert_eq!(initialization(&harmless, "aac")?, a);
        let moov = one(AAC, b"moov")?;
        let trak = one(moov.data, b"trak")?;
        let track_start = moov.start + moov.header + trak.start;
        let track_end = track_start + trak.header + trak.data.len();
        let mut duplicate = AAC.to_vec();
        duplicate.extend_from_slice(&AAC[track_start..track_end]);
        let size = moov.header + moov.data.len() + track_end - track_start;
        duplicate[moov.start..moov.start + 4].copy_from_slice(&(size as u32).to_be_bytes());
        assert!(initialization(&duplicate, "aac").is_err());
        let mut nested = vec![0, 0, 0, 8, b'f', b'r', b'e', b'e'];
        for _ in 0..10 {
            let mut parent = ((nested.len() + 8) as u32).to_be_bytes().to_vec();
            parent.extend_from_slice(b"moov");
            parent.extend(nested);
            nested = parent;
        }
        assert!(tree(&nested, 0, &mut 0).is_err());
        Ok(())
    }
    proptest::proptest! {
        #[test]
        fn arbitrary_bounded_mp4_never_panics(data in proptest::collection::vec(proptest::prelude::any::<u8>(),0..16384)) {
            let _=initialization(&data,"aac");let _=initialization(&data,"flac");
            let init=initialization(AAC,"aac").map_err(|e|proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            let _=fragment(&data,&init);
        }
    }
}
