//! Per-mount intro clips (Icecast `<intro>`): an MP3 or AAC (ADTS) file sent to each
//! new listener before the live stream.
use crate::{error::Error, media::Media};
use bytes::Bytes;
use std::path::Path;

pub(crate) const MAX_LISTENER_DURATION: u64 = 31_536_000;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Intro {
    pub bytes: Bytes,
    media: Media,
}

impl Intro {
    pub(crate) fn load(path: &Path) -> Result<Self, Error> {
        let file = std::fs::File::open(path)
            .map_err(|e| Error::caused("intro: cannot open file", e))?;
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
        Ok(Self {
            bytes: Bytes::from(data),
            media,
        })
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
        let mut tagged = b"ID3\x04\x00\x00\x00\x00\x00\x04abcd".to_vec();
        tagged.extend_from_slice(&mp3);
        let intro = Intro::parse(tagged)?;
        assert_eq!(&intro.bytes[..], &mp3);
        assert!(intro.matches(Media::Mp3) && !intro.matches(Media::Aac));
        let aac = Intro::parse(vec![0xff, 0xf1, 0x50, 0x80, 0, 0])?;
        assert!(aac.matches(Media::Aac) && aac.matches(Media::AacPlus));
        assert!(Intro::parse(b"RIFFWAVE".to_vec()).is_err());
        Ok(())
    }
}
