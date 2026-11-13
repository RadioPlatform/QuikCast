//! Closed producer-declared HLS media identity; extensions are consistency checks.
use crate::error::Error;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Format {
    #[default]
    MpegTs,
    PackedAac,
    PackedMp3,
    Fmp4,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Playlist,
    Initialization,
    MediaSegment,
}
impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Self::MpegTs => "video/mp2t",
            Self::PackedAac => "audio/aac",
            Self::PackedMp3 => "audio/mpeg",
            Self::Fmp4 => "audio/mp4",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::MpegTs => "ts",
            Self::PackedAac => "aac",
            Self::PackedMp3 => "mp3",
            Self::Fmp4 => "m4s",
        }
    }
    pub fn container(self) -> &'static str {
        match self {
            Self::MpegTs => "mpeg-ts",
            Self::PackedAac | Self::PackedMp3 => "packed",
            Self::Fmp4 => "fmp4",
        }
    }
    pub fn codec(self, declaration: &str) -> Result<&'static str, Error> {
        match (self, declaration) {
            // Keep the legacy TS producer declaration contract; TS validation is unchanged.
            (Self::MpegTs, _) => Ok("aac"),
            // AAC-LC, HE-AAC (SBR) and HE-AACv2 (SBR+PS).
            (Self::PackedAac | Self::Fmp4, "mp4a.40.2" | "mp4a.40.5" | "mp4a.40.29") => Ok("aac"),
            (Self::PackedMp3, "mp4a.40.34" | "mp3") => Ok("mp3"),
            (Self::Fmp4, "fLaC" | "flac") => Ok("flac"),
            _ => Err(Error::UnsupportedMedia),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aac_declarations_cover_lc_and_he() {
        for codec in ["mp4a.40.2", "mp4a.40.5", "mp4a.40.29"] {
            assert!(matches!(Format::PackedAac.codec(codec), Ok("aac")));
            assert!(matches!(Format::Fmp4.codec(codec), Ok("aac")));
        }
        assert!(Format::PackedAac.codec("mp4a.40.34").is_err());
    }
}
