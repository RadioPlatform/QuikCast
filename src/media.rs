//! Container/framing awareness only. Encoded payloads are never decoded.
#[path = "media/flac.rs"]
pub(crate) mod flac;
#[path = "media/ogg.rs"]
pub(crate) mod ogg;
pub(crate) use ogg::{MAX_HEADERS, MAX_PAGE, Ogg};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    #[default]
    Mp3,
    Aac,
    AacPlus,
    Ogg,
    ApplicationOgg,
    Flac,
}
impl Media {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value
            .split(';')
            .next()?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "audio/flac" => Some(Self::Flac),
            "audio/mpeg" => Some(Self::Mp3),
            "audio/aac" => Some(Self::Aac),
            "audio/aacp" => Some(Self::AacPlus),
            "audio/ogg" => Some(Self::Ogg),
            "application/ogg" => Some(Self::ApplicationOgg),
            _ => None,
        }
    }
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::Flac => "audio/flac",
            Self::Mp3 => "audio/mpeg",
            Self::Aac => "audio/aac",
            Self::AacPlus => "audio/aacp",
            Self::Ogg => "audio/ogg",
            Self::ApplicationOgg => "application/ogg",
        }
    }
    pub(crate) fn is_ogg(self) -> bool {
        matches!(self, Self::Ogg | Self::ApplicationOgg)
    }
    pub(crate) fn supports_icy(self) -> bool {
        matches!(self, Self::Mp3 | Self::Aac | Self::AacPlus)
    }
    pub(crate) fn codec(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Mp3 => "mp3",
            Self::Aac | Self::AacPlus => "aac-adts",
            Self::Ogg | Self::ApplicationOgg => "ogg-audio",
        }
    }
}

pub(crate) struct Boundaries {
    media: Media,
    window: [u8; 7],
    filled: usize,
    candidate: Option<(u64, usize, u16)>,
}
impl Boundaries {
    pub(crate) fn new(media: Media) -> Self {
        Self {
            media,
            window: [0; 7],
            filled: 0,
            candidate: None,
        }
    }
    pub(crate) fn byte(&mut self, byte: u8, position: u64) -> Option<(u64, u64)> {
        let width = if self.media == Media::Mp3 { 4 } else { 7 };
        self.window.copy_within(1..width, 0);
        self.window[width - 1] = byte;
        self.filled = (self.filled + 1).min(width);
        if self.filled < width {
            return None;
        }
        let start = position + 1 - width as u64;
        if self
            .candidate
            .is_some_and(|(previous, length, _)| start < previous.saturating_add(length as u64))
        {
            return None;
        }
        let parsed = if self.media == Media::Mp3 {
            mp3(&self.window)
        } else {
            adts(&self.window)
        };
        let marker = match (self.candidate, parsed) {
            (Some((previous, length, key)), Some((_, next_key)))
                if Some(start) == previous.checked_add(length as u64) && key == next_key =>
            {
                Some((previous, start))
            }
            _ => None,
        };
        self.candidate = parsed.map(|(length, key)| (start, length, key));
        marker
    }
}

pub(crate) fn mp3(h: &[u8; 7]) -> Option<(usize, u16)> {
    if h[0] != 0xff || h[1] & 0xe0 != 0xe0 || (h[1] >> 1) & 3 != 1 {
        return None;
    }
    let version = (h[1] >> 3) & 3;
    let rate = (h[2] >> 2) & 3;
    let bitrate = h[2] >> 4;
    if version == 1 || rate == 3 || !(1..=14).contains(&bitrate) || h[3] & 3 == 2 {
        return None;
    }
    let sample = [44100, 48000, 32000][usize::from(rate)]
        / match version {
            3 => 1,
            2 => 2,
            _ => 4,
        };
    let bitrate = if version == 3 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ][usize::from(bitrate)]
    } else {
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][usize::from(bitrate)]
    };
    let length =
        if version == 3 { 144000 } else { 72000 } * bitrate / sample + usize::from((h[2] >> 1) & 1);
    Some((length, u16::from(version) * 4 + u16::from(rate)))
}
pub(crate) fn adts(h: &[u8; 7]) -> Option<(usize, u16)> {
    if h[0] != 0xff || h[1] & 0xf6 != 0xf0 {
        return None;
    }
    let rate = (h[2] >> 2) & 15;
    let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
    let length = (usize::from(h[3] & 3) << 11) | (usize::from(h[4]) << 3) | usize::from(h[5] >> 5);
    let header = if h[1] & 1 == 1 { 7 } else { 9 };
    if rate > 12 || channels == 0 || length <= header {
        return None;
    }
    Some((
        length,
        (u16::from(h[2] >> 6) << 8) | (u16::from(rate) << 4) | u16::from(channels),
    ))
}

/// Decoder-relevant parameters read from a frame header: (sample rate, channels, profile).
/// Bitrate is deliberately absent; frames may differ in it freely.
pub(crate) fn stream_format(media: Media, h: &[u8; 7]) -> Option<(u32, u8, u8)> {
    match media {
        Media::Mp3 => {
            mp3(h)?;
            let divisor = match (h[1] >> 3) & 3 {
                3 => 1,
                2 => 2,
                _ => 4,
            };
            let rate = [44100, 48000, 32000][usize::from((h[2] >> 2) & 3)] / divisor;
            Some((rate, if h[3] >> 6 == 3 { 1 } else { 2 }, 0))
        }
        Media::Aac | Media::AacPlus => {
            adts(h)?;
            const RATES: [u32; 13] = [
                96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
                7350,
            ];
            let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
            Some((
                RATES[usize::from((h[2] >> 2) & 15)],
                if channels == 7 { 8 } else { channels },
                h[2] >> 6,
            ))
        }
        _ => None,
    }
}

/// Parameters that must remain stable across a continuous response. Bitrate and
/// padding may vary; channel mode is deliberately compared conservatively.
pub(crate) fn transition_header(media: Media, h: &[u8; 7]) -> Option<(usize, u16)> {
    match media {
        Media::Mp3 => mp3(h).map(|(length, key)| (length, key | (u16::from(h[3] >> 6) << 8))),
        // ADTS cannot prove the implicit SBR/PS configuration of HE-AAC.
        Media::Aac if h[1] & 8 == 0 && h[2] >> 6 == 1 && h[6] & 3 == 0 => adts(h),
        _ => None,
    }
}

/// Constant-space observation of bytes actually emitted. A partial frame at
/// source EOF cannot be spliced safely and retains the legacy disconnect path.
pub(crate) struct Seam {
    media: Media,
    header: [u8; 7],
    filled: usize,
    remaining: usize,
    pub key: Option<u16>,
    valid: bool,
}
impl Seam {
    pub(crate) fn new(media: Media) -> Self {
        Self {
            media,
            header: [0; 7],
            filled: 0,
            remaining: 0,
            key: None,
            valid: true,
        }
    }
    pub(crate) fn boundary(&self) -> bool {
        self.valid && self.filled == 0 && self.remaining == 0
    }
    /// Stop each body frame at an audio boundary when possible, giving failback
    /// a chance even when the source publishes chunks spanning many frames.
    pub(crate) fn consume(&mut self, bytes: &[u8]) -> usize {
        if !self.valid {
            return bytes.len();
        }
        for (i, byte) in bytes.iter().enumerate() {
            if self.remaining != 0 {
                self.remaining -= 1;
                if self.remaining == 0 {
                    return i + 1;
                }
            } else {
                self.header[self.filled] = *byte;
                self.filled += 1;
                if self.filled == 7 {
                    if let Some((length, key)) = transition_header(self.media, &self.header) {
                        if self.key.is_some_and(|old| old != key) {
                            self.valid = false;
                            return bytes.len();
                        }
                        self.key = Some(key);
                        self.remaining = length - 7;
                        self.filled = 0;
                    } else {
                        self.valid = false;
                        return bytes.len();
                    }
                }
            }
        }
        bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seams_require_complete_consistent_frames_and_supported_profiles() {
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let mut seam = Seam::new(Media::Mp3);
        assert_eq!(seam.consume(&frame[..100]), 100);
        assert!(!seam.boundary());
        assert_eq!(seam.consume(&frame[100..]), 317);
        assert!(seam.boundary());
        assert_eq!(seam.key, Some(12));
        frame[3] = 0xc0;
        seam.consume(&frame);
        assert!(!seam.boundary());
        let h = [0xff, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfc];
        assert!(transition_header(Media::Aac, &h).is_some());
        for media in [
            Media::AacPlus,
            Media::Ogg,
            Media::ApplicationOgg,
            Media::Flac,
        ] {
            assert!(transition_header(media, &h).is_none());
        }
        let mut multi = h;
        multi[6] |= 1;
        assert!(transition_header(Media::Aac, &multi).is_none());
    }
    #[test]
    fn frame_headers_and_split_boundaries() {
        assert_eq!(mp3(&[0xff, 0xfb, 0x90, 0, 0, 0, 0]), Some((417, 12)));
        assert!(mp3(&[0xff, 0xfb, 0, 0, 0, 0, 0]).is_none());
        assert!(mp3(&[0xff, 0xfb, 0x9c, 0, 0, 0, 0]).is_none());
        assert_eq!(
            adts(&[0xff, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfc]),
            Some((10, 306))
        );
        assert!(adts(&[0xff, 0xf1, 0x7c, 0x80, 1, 0x5f, 0xfc]).is_none());
        let mut data = vec![0; 13 + 417 * 3];
        for start in [13, 430, 847] {
            data[start..start + 4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        }
        let mut detector = Boundaries::new(Media::Mp3);
        let markers: Vec<_> = data
            .iter()
            .enumerate()
            .filter_map(|(i, b)| detector.byte(*b, i as u64))
            .collect();
        assert_eq!(markers, [(13, 430), (430, 847)]);
    }
    proptest::proptest! {
        #[test]
        fn arbitrary_bytes_have_bounded_markers(data in proptest::collection::vec(proptest::prelude::any::<u8>(),0..20000)) {
            for media in [Media::Mp3,Media::Aac] {
                let mut detector=Boundaries::new(media);
                for (position,byte) in data.iter().enumerate() {
                    if let Some((a,b))=detector.byte(*byte,position as u64) {
                        proptest::prop_assert!(a<b && b<=position as u64);
                    }
                }
            }
            let mut ogg=Ogg::new().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?;
            let _=ogg.feed(&data, |_| Ok(()));
            let _=ogg.finish();
        }
    }
}
