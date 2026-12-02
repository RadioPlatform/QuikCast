//! Per-mount intro clips (Icecast `<intro>`): an MP3 or AAC (ADTS) file sent to each
//! new listener before the live stream.
use crate::{error::Error, media::Media};
use bytes::Bytes;
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) const MAX_LISTENER_DURATION: u64 = 31_536_000;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Remove ID3v2 and ID3v1 tags from the ends of an audio file.
pub(crate) fn strip_tags(data: &mut Vec<u8>) {
    if data.len() >= 10 && &data[..3] == b"ID3" {
        let size = data[6..10]
            .iter()
            .fold(0usize, |size, b| (size << 7) | usize::from(b & 0x7f));
        let end = 10 + size + if data[5] & 0x10 != 0 { 10 } else { 0 };
        data.drain(..end.min(data.len()));
    }
    if data.len() >= 128 && &data[data.len() - 128..data.len() - 125] == b"TAG" {
        data.truncate(data.len() - 128);
    }
}

pub(crate) struct Intro {
    pub bytes: Bytes,
    media: Media,
    format: (u32, u8, u8),
    warned: AtomicBool,
}

impl Intro {
    pub(crate) fn load(path: &Path) -> Result<Self, Error> {
        let file =
            std::fs::File::open(path).map_err(|e| Error::caused("intro: cannot open file", e))?;
        let length = file.metadata().map_err(Error::from)?.len();
        if length == 0 || length > MAX_BYTES {
            return Err(Error::Configuration(
                "intro: file must be between 1 byte and 8 MiB",
            ));
        }
        let data = std::fs::read(path).map_err(|e| Error::caused("intro: cannot read file", e))?;
        Self::parse(data)
    }
    /// Tags are metadata, not audio: strip them so players never see them mid-stream.
    pub(crate) fn parse(mut data: Vec<u8>) -> Result<Self, Error> {
        strip_tags(&mut data);
        Self::parse_clean(data)
    }
    fn parse_clean(data: Vec<u8>) -> Result<Self, Error> {
        let media = match data.get(..2) {
            Some([0xff, second]) if second & 0xe0 == 0xe0 => {
                if (second >> 1) & 3 == 0 {
                    Media::Aac
                } else {
                    Media::Mp3
                }
            }
            _ => {
                return Err(Error::Configuration(
                    "intro: file must be MP3 or AAC (ADTS) audio",
                ));
            }
        };
        let header: [u8; 7] = data
            .get(..7)
            .and_then(|head| head.try_into().ok())
            .ok_or(Error::Configuration("intro: file is too short"))?;
        let format = crate::media::stream_format(media, &header).ok_or(Error::Configuration(
            "intro: the first frame is not a valid MP3 or AAC (ADTS) frame",
        ))?;
        Ok(Self {
            bytes: Bytes::from(data),
            media,
            format,
            warned: AtomicBool::new(false),
        })
    }
    /// Whether the live stream's first frame has the intro's sample rate, channel count
    /// and AAC profile. An unreadable live header is given the benefit of the doubt.
    pub(crate) fn agrees(&self, mount: &str, live: Media, first_frame: &[u8]) -> bool {
        let Some(header) = first_frame
            .get(..7)
            .and_then(|head| <[u8; 7]>::try_from(head).ok())
        else {
            return true;
        };
        let Some(live_format) = crate::media::stream_format(live, &header) else {
            return true;
        };
        if live_format == self.format {
            return true;
        }
        if !self.warned.swap(true, Ordering::Relaxed) {
            let show = |(rate, channels, _): (u32, u8, u8)| format!("{rate} Hz, {channels} ch");
            tracing::warn!(
                mount,
                intro = show(self.format),
                stream = show(live_format),
                "intro skipped: it does not match the live stream's sample rate or channels"
            );
        }
        false
    }
    /// An intro is only valid ahead of a live stream of the same format.
    pub(crate) fn matches(&self, live: Media) -> bool {
        matches!(
            (self.media, live),
            (Media::Mp3, Media::Mp3) | (Media::Aac, Media::Aac | Media::AacPlus)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_tags_and_detects_format() -> Result<(), Error> {
        let mp3 = [0xff, 0xfb, 0x90, 0x00, 1, 2, 3];
        let mono_48k = [0xff, 0xfb, 0x94, 0xc0, 0, 0, 0];
        let mut tagged = b"ID3\x04\x00\x00\x00\x00\x00\x04abcd".to_vec();
        tagged.extend_from_slice(&mp3);
        let intro = Intro::parse(tagged)?;
        assert_eq!(&intro.bytes[..], &mp3);
        assert!(intro.matches(Media::Mp3) && !intro.matches(Media::Aac));
        // 44.1 kHz stereo intro: same parameters pass, a different rate or channel count does not.
        assert!(intro.agrees("/m", Media::Mp3, &[0xff, 0xfb, 0x50, 0x00, 0, 0, 0]));
        assert!(!intro.agrees("/m", Media::Mp3, &mono_48k));
        assert!(intro.agrees("/m", Media::Mp3, &[0xff]));
        let aac = Intro::parse(vec![0xff, 0xf1, 0x50, 0x80, 1, 0x5f, 0xfc, 0])?;
        assert!(aac.matches(Media::Aac) && aac.matches(Media::AacPlus));
        assert!(Intro::parse(b"RIFFWAVE".to_vec()).is_err());
        Ok(())
    }
}
