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
        // The seam is a frame boundary, not a configuration match. Any complete ADTS
        // frame is self-delimiting, so AAC-LC, HE-AAC and HE-AACv2 (whose implicit
        // SBR/PS ADTS cannot express and whose headers match AAC-LC at the core
        // rate) are all valid cut points, as are other profiles, several raw data
        // blocks per frame and CRC-protected frames. The key is constant, so a move
        // never depends on profile, rate, channels or SBR. The destination's media
        // must still equal the listener's (see `Lease::migrate`), so MP3 and AAC
        // never mix.
        Media::Aac => adts(h).map(|(length, _)| (length, 0)),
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
    /// The audio stopped looking like consistent frames, so no boundary will be found again.
    pub(crate) fn lost(&self) -> bool {
        !self.valid
    }
    /// How many bytes the frame in progress still lacks, once its header is known.
    pub(crate) fn torn(&self) -> Option<usize> {
        (self.valid && self.filled == 0 && self.remaining > 0).then_some(self.remaining)
    }
    /// Follow frames through bytes that are sent whole, without cutting them up.
    pub(crate) fn observe(&mut self, mut bytes: &[u8]) {
        while self.valid && !bytes.is_empty() {
            let used = self.consume(bytes);
            bytes = &bytes[used..];
        }
    }
    /// Stop each body frame at an audio boundary when possible, giving failback
    /// a chance even when the source publishes chunks spanning many frames.
    pub(crate) fn consume(&mut self, bytes: &[u8]) -> usize {
        let mut used = 0;
        while self.valid && used < bytes.len() {
            if self.remaining != 0 {
                // Only headers are read byte by byte; the payload is skipped in one step.
                let skip = self.remaining.min(bytes.len() - used);
                self.remaining -= skip;
                used += skip;
                if self.remaining == 0 {
                    return used;
                }
                continue;
            }
            self.header[self.filled] = bytes[used];
            self.filled += 1;
            used += 1;
            if self.filled == 7 {
                match transition_header(self.media, &self.header) {
                    Some((length, key)) if self.key.is_none_or(|old| old == key) => {
                        self.key = Some(key);
                        self.remaining = length - 7;
                        self.filled = 0;
                    }
                    _ => self.valid = false,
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
    fn a_seam_does_not_depend_on_how_the_audio_is_split() {
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        let audio = frame.repeat(5);
        for cut in 1..=audio.len() {
            for chunk in [1, 5, 7, 416, 417, 418, 1000] {
                let (mut cutting, mut watching) = (Seam::new(Media::Mp3), Seam::new(Media::Mp3));
                for piece in audio[..cut].chunks(chunk) {
                    watching.observe(piece);
                    let mut rest = piece;
                    while !rest.is_empty() {
                        rest = &rest[cutting.consume(rest)..];
                    }
                }
                for seam in [&cutting, &watching] {
                    assert_eq!(seam.boundary(), cut % 417 == 0, "{cut} by {chunk}");
                    let torn = (cut % 417 >= 7).then_some(417 - cut % 417);
                    assert_eq!(seam.torn(), torn, "{cut} by {chunk}");
                }
            }
        }
        let mut seam = Seam::new(Media::Mp3);
        assert_eq!(seam.consume(&audio), 417);
        seam.observe(b"not audio");
        assert!(seam.lost() && !seam.boundary());
    }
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
        assert!(transition_header(Media::Aac, &multi).is_some());
        // Not a complete frame header: no cut point.
        assert!(transition_header(Media::Aac, &[0xff, 0xf1, 0x4c, 0x80, 0, 0, 0]).is_none());
        assert!(transition_header(Media::Aac, &[0x47, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfc]).is_none());
    }
    /// Real FDK-AAC headers (see fixtures/hls-audio/README.md): the first two are
    /// indistinguishable on the wire, which is exactly why no AAC configuration is
    /// compared.
    const LC_22K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x80, 0x2e, 0x82, 0x44]; // AAC-LC 22.05 kHz stereo
    const HE1_44K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x80, 0x22, 0xc2, 0x74]; // HE-AAC v1 44.1 kHz (22.05 kHz core)
    const HE2_44K: [u8; 7] = [0xff, 0xf1, 0x5c, 0x40, 0x17, 0x22, 0x44]; // HE-AACv2 44.1 kHz (22.05 kHz mono core)
    const LC_44K: [u8; 7] = [0xff, 0xf1, 0x50, 0x80, 0x22, 0xe2, 0x74]; // AAC-LC 44.1 kHz stereo
    #[test]
    fn aac_cut_points_do_not_depend_on_the_configuration() {
        let main_profile = [0xff, 0xf1, 0x0c, 0x80, 1, 0x5f, 0xfc];
        let mpeg2_id = [0xff, 0xf9, 0x4c, 0x80, 1, 0x5f, 0xfc];
        let crc = [0xff, 0xf0, 0x4c, 0x80, 1, 0x5f, 0xfc]; // protection present: 9-byte header
        let mut keys = Vec::new();
        for h in [
            LC_22K,
            HE1_44K,
            HE2_44K,
            LC_44K,
            main_profile,
            mpeg2_id,
            crc,
            [0xff, 0xf1, 0x4c, 0x80, 1, 0x5f, 0xfd], // two raw data blocks
        ] {
            let Some((length, key)) = transition_header(Media::Aac, &h) else {
                panic!("valid ADTS cut point: {h:02x?}");
            };
            assert_eq!(length, adts(&h).map(|(l, _)| l).unwrap_or(0));
            keys.push(key);
        }
        assert!(keys.windows(2).all(|pair| pair[0] == pair[1]));
        // MP3 keeps comparing sample rate, version and channel mode.
        assert_ne!(
            transition_header(Media::Mp3, &[0xff, 0xfb, 0x90, 0, 0, 0, 0]).map(|k| k.1),
            transition_header(Media::Mp3, &[0xff, 0xfb, 0x90, 0xc0, 0, 0, 0]).map(|k| k.1)
        );
    }
    #[test]
    fn seams_stay_on_frame_boundaries_across_changing_aac_configurations() {
        // One listener whose source switches between configurations: every frame is
        // still delimited by its own length, so the seam stays valid, and it is
        // only ever at a boundary between whole frames.
        let frame = |h: [u8; 7]| {
            let Some((length, _)) = adts(&h) else {
                panic!("frame header");
            };
            let mut bytes = vec![0; length];
            bytes[..7].copy_from_slice(&h);
            bytes
        };
        let mut stream = Vec::new();
        for h in [LC_22K, LC_22K, HE1_44K, HE2_44K, HE2_44K, LC_44K] {
            stream.extend(frame(h));
        }
        let mut seam = Seam::new(Media::Aac);
        let mut at = 0;
        let mut boundaries = 0;
        while at < stream.len() {
            // Awkward chunking: the seam must stop each body frame at a boundary.
            let end = (at + 97).min(stream.len());
            let used = seam.consume(&stream[at..end]);
            at += used;
            if seam.boundary() {
                boundaries += 1;
            }
        }
        assert!(seam.boundary() && boundaries >= 6, "{boundaries}");
        assert_eq!(seam.key, Some(0));
        // A partial frame is never a cut point.
        let mut seam = Seam::new(Media::Aac);
        seam.consume(&frame(HE1_44K)[..100]);
        assert!(!seam.boundary());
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
