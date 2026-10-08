//! RFC 8216 packed audio: producer-owned ID3 timestamp and complete encoded frames.
use super::format::Format;
use crate::{error::Error, media};
const OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";
fn syncsafe(b: &[u8]) -> Result<usize, Error> {
    if b.len() != 4 || b.iter().any(|v| v & 128 != 0) {
        return Err(Error::MalformedMedia);
    }
    Ok(b.iter().fold(0, |n, v| (n << 7) | usize::from(*v)))
}
fn id3(b: &[u8]) -> Result<(usize, bool), Error> {
    if b.len() < 10 || &b[..3] != b"ID3" || !matches!(b[3], 3 | 4) || b[4] != 0 || b[5] != 0 {
        return Err(Error::MalformedMedia);
    }
    let size = syncsafe(&b[6..10])?;
    if size > 64 * 1024 {
        return Err(Error::MalformedMedia);
    }
    let end = 10 + size;
    let data = b.get(10..end).ok_or(Error::MalformedMedia)?;
    let mut pos = 0;
    let mut timestamp = false;
    let mut count = 0;
    while pos < data.len() {
        if data[pos..].iter().all(|v| *v == 0) {
            break;
        }
        let h = data.get(pos..pos + 10).ok_or(Error::MalformedMedia)?;
        if !h[..4]
            .iter()
            .all(|v| v.is_ascii_uppercase() || v.is_ascii_digit())
            || h[8..10] != [0, 0]
        {
            return Err(Error::MalformedMedia);
        }
        let n = if b[3] == 4 {
            syncsafe(&h[4..8])?
        } else {
            u32::from_be_bytes(h[4..8].try_into().map_err(|_| Error::MalformedMedia)?) as usize
        };
        pos += 10;
        let payload = data
            .get(pos..pos.checked_add(n).ok_or(Error::MalformedMedia)?)
            .ok_or(Error::MalformedMedia)?;
        if &h[..4] == b"PRIV" && payload.starts_with(OWNER) {
            if timestamp || payload.len() != OWNER.len() + 8 {
                return Err(Error::MalformedMedia);
            }
            let value = u64::from_be_bytes(
                payload[OWNER.len()..]
                    .try_into()
                    .map_err(|_| Error::MalformedMedia)?,
            );
            if value >> 33 != 0 {
                return Err(Error::MalformedMedia);
            }
            timestamp = true;
        }
        pos += n;
        count += 1;
        if count > 256 {
            return Err(Error::MalformedMedia);
        }
    }
    Ok((end, timestamp))
}
pub(super) fn validate(bytes: &[u8], format: Format) -> Result<super::mp4::Properties, Error> {
    let (mut pos, timestamp) = id3(bytes)?;
    if !timestamp {
        return Err(Error::MalformedMedia);
    }
    let mut key = None;
    let mut properties = None;
    let mut frames = 0;
    while pos < bytes.len() {
        if bytes[pos..].starts_with(b"ID3") {
            pos += id3(&bytes[pos..])?.0;
            continue;
        }
        let mut h = [0; 7];
        let width = if format == Format::PackedMp3 { 4 } else { 7 };
        h[..width].copy_from_slice(bytes.get(pos..pos + width).ok_or(Error::MalformedMedia)?);
        let parsed = match format {
            Format::PackedMp3 => media::mp3(&h),
            Format::PackedAac => media::adts(&h),
            _ => None,
        };
        let (length, identity) = parsed.ok_or(Error::MalformedMedia)?;
        if key.is_some_and(|k| k != identity) || pos + length > bytes.len() {
            return Err(Error::MalformedMedia);
        }
        // This initial packed-AAC contract is AAC-LC, one ADTS raw data block.
        if format == Format::PackedAac && (h[2] >> 6 != 1 || h[6] & 3 != 0) {
            return Err(Error::UnsupportedMedia);
        }
        let next = if format == Format::PackedAac {
            let ch = ((h[2] & 1) << 2) | (h[3] >> 6);
            super::mp4::Properties {
                sample_rate_hz: [
                    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025,
                    8000, 7350,
                ][usize::from((h[2] >> 2) & 15)],
                channels: if ch == 7 { 8 } else { ch },
                bits_per_sample: None,
            }
        } else {
            super::mp4::Properties {
                sample_rate_hz: [44100, 48000, 32000][usize::from((h[2] >> 2) & 3)]
                    / match (h[1] >> 3) & 3 {
                        3 => 1,
                        2 => 2,
                        _ => 4,
                    },
                channels: if h[3] >> 6 == 3 { 1 } else { 2 },
                bits_per_sample: None,
            }
        };
        if properties.is_some_and(|old| old != next) {
            return Err(Error::MalformedMedia);
        }
        properties = Some(next);
        key = Some(identity);
        pos += length;
        frames += 1;
    }
    if frames == 0 {
        return Err(Error::MalformedMedia);
    }
    properties.ok_or(Error::MalformedMedia)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn producer_timestamps_and_complete_frames_are_required() -> Result<(), Error> {
        let a = include_bytes!("../../fixtures/hls-audio/packed-aac-0.aac");
        let m = include_bytes!("../../fixtures/hls-audio/packed-mp3-0.mp3");
        validate(a, Format::PackedAac)?;
        validate(m, Format::PackedMp3)?;
        assert!(validate(a, Format::PackedMp3).is_err());
        assert!(validate(m, Format::PackedAac).is_err());
        for (data, format) in [(&a[..], Format::PackedAac), (&m[..], Format::PackedMp3)] {
            assert!(validate(&data[..data.len() - 1], format).is_err());
            let mut bad = data.to_vec();
            bad[10] = b'X';
            assert!(validate(&bad, format).is_err());
            let mut bad = data.to_vec();
            bad[6] = 0xff;
            assert!(validate(&bad, format).is_err());
            let mut bad = data.to_vec();
            let (len, _) = id3(&bad)?;
            bad[len - 8] = 0xff;
            assert!(validate(&bad, format).is_err());
            assert!(validate(&data[id3(data)?.0..], format).is_err());
        }
        Ok(())
    }
}
