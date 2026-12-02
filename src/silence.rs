//! What a mount plays to its listeners while it has no source: silence, or an audio file the
//! operator supplies, in a loop.
//!
//! Nothing is encoded or decoded here. A silent frame is a valid frame header followed by an
//! all-zero payload, which every decoder plays as silence, and a file is played back frame by
//! frame exactly as it was written. The frames are real frames, so listeners move on to the
//! live stream at an ordinary frame boundary.
use crate::{error::Error, media::Media};
use bytes::Bytes;
use std::{path::Path, sync::Arc};

/// Largest fallback file, as for an intro.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Shortest fallback file. A loop shorter than this cannot be joined or paced sensibly.
const MIN_FILE_SECONDS: f64 = 1.0;

/// What one mount plays instead of a source.
#[derive(Clone)]
pub(crate) struct Setting {
    /// Format of the generated silence until a source has been heard.
    pub format: Format,
    /// An audio file to loop instead of silence, when its format fits the stream.
    pub track: Option<Arc<Track>>,
}
impl From<Format> for Setting {
    fn from(format: Format) -> Self {
        Self {
            format,
            track: None,
        }
    }
}

/// A fallback audio file, cut into whole frames, played in a loop.
pub(crate) struct Track {
    pub format: Format,
    data: Bytes,
    /// Offset and length of every frame.
    frames: Vec<(usize, usize)>,
    samples: u32,
}
impl Track {
    pub(crate) fn load(path: &Path) -> Result<Self, Error> {
        let file = std::fs::File::open(path)
            .map_err(|e| Error::caused("silence file: cannot open file", e))?;
        let length = file.metadata().map_err(Error::from)?.len();
        if length == 0 || length > MAX_FILE_BYTES {
            return Err(Error::Configuration(
                "silence file: must be between 1 byte and 8 MiB",
            ));
        }
        let data =
            std::fs::read(path).map_err(|e| Error::caused("silence file: cannot read file", e))?;
        Self::parse(data)
    }
    pub(crate) fn parse(mut data: Vec<u8>) -> Result<Self, Error> {
        crate::intro::strip_tags(&mut data);
        let first: [u8; 7] = data
            .get(..7)
            .and_then(|head| head.try_into().ok())
            .ok_or(Error::Configuration("silence file: file is too short"))?;
        let media = if crate::media::mp3(&first).is_some() {
            Media::Mp3
        } else if crate::media::adts(&first).is_some() {
            Media::Aac
        } else {
            return Err(Error::Configuration(
                "silence file: must be MP3 or AAC (ADTS) audio",
            ));
        };
        let mut frames: Vec<(usize, usize, u16)> = Vec::new();
        let mut at = 0;
        while let Some(header) = data
            .get(at..at + 7)
            .and_then(|head| <[u8; 7]>::try_from(head).ok())
        {
            let Some((length, key)) = crate::media::transition_header(media, &header) else {
                break;
            };
            if at + length > data.len() {
                break;
            }
            frames.push((at, length, key));
            at += length;
        }
        // Encoders put a "Xing" or "Info" frame first: a frame of silence that describes the
        // file, often with another channel mode. It is not audio and is not played.
        if media == Media::Mp3
            && let Some(&(offset, length, _)) = frames.first()
            && data[offset..offset + length.min(64)]
                .windows(4)
                .any(|tag| tag == b"Xing" || tag == b"Info")
        {
            frames.remove(0);
        }
        let Some(&(offset, _, key)) = frames.first() else {
            return Err(Error::Configuration("silence file: holds no audio frames"));
        };
        if frames.iter().any(|(_, _, other)| *other != key) {
            return Err(Error::Configuration(
                "silence file: sample rate and channel mode must not change within the file",
            ));
        }
        let head: [u8; 7] = data[offset..offset + 7]
            .try_into()
            .map_err(|_| Error::StateUnavailable)?;
        let format = Format::of_stream(media, &head).ok_or(Error::Configuration(
            "silence file: the first frame is not a valid MP3 or AAC (ADTS) frame",
        ))?;
        let samples = format.frame_samples()
            * if media == Media::Aac {
                u32::from(head[6] & 3) + 1
            } else {
                1
            };
        let seconds = frames.len() as f64 * f64::from(samples) / f64::from(format.rate);
        if seconds < MIN_FILE_SECONDS {
            return Err(Error::Configuration(
                "silence file: must hold at least one second of audio",
            ));
        }
        let data = Bytes::from(data);
        Ok(Self {
            format,
            data,
            frames: frames.into_iter().map(|(o, l, _)| (o, l)).collect(),
            samples,
        })
    }
}

/// The audio format of the silence: it must match the encoder's, or players glitch when the
/// live stream replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub media: Media,
    pub rate: u32,
    pub channels: u8,
}

const MP3_RATES: [u32; 6] = [16000, 22050, 24000, 32000, 44100, 48000];
const AAC_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

impl Format {
    /// `media` is `"mp3"` or `"aac"`.
    pub(crate) fn parse(media: &str, rate: u32, channels: u8) -> Result<Self, Error> {
        let media = match media.to_ascii_lowercase().as_str() {
            "mp3" => Media::Mp3,
            "aac" => Media::Aac,
            _ => {
                return Err(Error::Configuration(
                    "silence format must be \"mp3\" or \"aac\"",
                ));
            }
        };
        Self {
            media,
            rate,
            channels,
        }
        .checked()
    }
    pub(crate) fn checked(self) -> Result<Self, Error> {
        let rates: &[u32] = match self.media {
            Media::Mp3 => &MP3_RATES,
            Media::Aac => &AAC_RATES,
            _ => {
                return Err(Error::Configuration(
                    "silence is only available for MP3 and AAC",
                ));
            }
        };
        if !rates.contains(&self.rate) {
            return Err(Error::Configuration(
                "silence sample_rate is not valid for the chosen format",
            ));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(Error::Configuration("silence channels must be 1 or 2"));
        }
        Ok(self)
    }
    /// The format of a live stream, read from one of its frame headers.
    pub(crate) fn of_stream(media: Media, header: &[u8; 7]) -> Option<Self> {
        let media = match media {
            Media::Mp3 => Media::Mp3,
            Media::Aac | Media::AacPlus => Media::Aac,
            _ => return None,
        };
        let (rate, channels, _) = crate::media::stream_format(media, header)?;
        Self {
            media,
            rate,
            channels: channels.min(2),
        }
        .checked()
        .ok()
    }
    /// Samples per second of audio carried by one frame.
    fn frame_samples(self) -> u32 {
        match self.media {
            Media::Mp3 if self.rate >= 32000 => 1152,
            Media::Mp3 => 576,
            _ => 1024,
        }
    }
}

/// Makes consecutive frames: silent ones, or those of a looped file.
pub(crate) struct Generator {
    format: Format,
    /// Fractional bytes carried between MP3 frames; decides each frame's padding bit.
    carry: u32,
    track: Option<(Arc<Track>, usize)>,
}

/// 64 kbit/s: low enough to cost almost nothing, and a rate every MPEG layer III version has.
const MP3_KBPS: u32 = 64;

impl Generator {
    pub(crate) fn new(format: Format) -> Result<Self, Error> {
        Ok(Self {
            format: format.checked()?,
            carry: 0,
            track: None,
        })
    }
    /// Plays `track` over and over.
    pub(crate) fn looping(track: Arc<Track>) -> Self {
        Self {
            format: track.format,
            carry: 0,
            track: Some((track, 0)),
        }
    }
    /// How many samples of audio each frame holds.
    pub(crate) fn frame_samples(&self) -> u32 {
        self.track
            .as_ref()
            .map_or_else(|| self.format.frame_samples(), |(track, _)| track.samples)
    }
    /// Appends one more frame.
    pub(crate) fn frame(&mut self, out: &mut Vec<u8>) {
        if let Some((track, next)) = &mut self.track {
            let (offset, length) = track.frames[*next];
            out.extend_from_slice(&track.data[offset..offset + length]);
            *next = (*next + 1) % track.frames.len();
            return;
        }
        match self.format.media {
            Media::Mp3 => self.mp3(out),
            _ => self.aac(out),
        }
    }
    fn mp3(&mut self, out: &mut Vec<u8>) {
        let Format { rate, channels, .. } = self.format;
        let mpeg1 = rate >= 32000;
        let (version, bitrate_index, numerator) = if mpeg1 {
            (3u8, 5u8, 144_000 * MP3_KBPS)
        } else {
            (2u8, 8u8, 72_000 * MP3_KBPS)
        };
        let rate_index = match rate {
            44100 | 22050 => 0u8,
            48000 | 24000 => 1,
            _ => 2,
        };
        self.carry += numerator % rate;
        let padding = u8::from(self.carry >= rate);
        if padding == 1 {
            self.carry -= rate;
        }
        let length = (numerator / rate) as usize + usize::from(padding);
        let start = out.len();
        out.extend_from_slice(&[
            0xff,
            0xe0 | (version << 3) | 0b011,
            (bitrate_index << 4) | (rate_index << 2) | (padding << 1),
            if channels == 1 { 0xc0 } else { 0 },
        ]);
        out.resize(start + length, 0);
    }
    fn aac(&mut self, out: &mut Vec<u8>) {
        let Format { rate, channels, .. } = self.format;
        // One raw data block with no coded spectrum: a single or channel pair element whose
        // `max_sfb` is zero, then the end marker.
        let block: &[u8] = if channels == 1 {
            &[0x00, 0x00, 0x00, 0x07]
        } else {
            &[0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0e]
        };
        let index = AAC_RATES
            .iter()
            .position(|candidate| *candidate == rate)
            .unwrap_or(4) as u8;
        let length = 7 + block.len();
        out.extend_from_slice(&[
            0xff,
            0xf1,
            0x40 | (index << 2) | (channels >> 2),
            ((channels & 3) << 6) | ((length >> 11) & 3) as u8,
            (length >> 3) as u8,
            (((length & 7) << 5) as u8) | 0x1f,
            0xfc,
        ]);
        out.extend_from_slice(block);
    }
}

/// Paces silence at the speed of real audio.
pub(crate) struct Clock {
    started: std::time::Instant,
    produced: u64,
    rate: u64,
}
impl Clock {
    pub(crate) fn new(format: Format) -> Self {
        Self {
            started: std::time::Instant::now(),
            produced: 0,
            rate: u64::from(format.rate),
        }
    }
    /// How many more samples to make so that audio stays `lead` ahead of real time.
    pub(crate) fn due(&self, lead: std::time::Duration) -> u64 {
        let wanted = (self.started.elapsed() + lead).as_micros() as u64 * self.rate / 1_000_000;
        wanted.saturating_sub(self.produced)
    }
    pub(crate) fn made(&mut self, samples: u64) {
        self.produced += samples;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(format: Format, frames: usize) -> Result<Vec<u8>, Error> {
        let mut generator = Generator::new(format)?;
        let mut out = Vec::new();
        for _ in 0..frames {
            generator.frame(&mut out);
        }
        Ok(out)
    }
    fn header(bytes: &[u8]) -> Result<[u8; 7], Error> {
        bytes
            .get(..7)
            .and_then(|head| head.try_into().ok())
            .ok_or(Error::StateUnavailable)
    }
    fn mp3(rate: u32, channels: u8) -> Format {
        Format {
            media: Media::Mp3,
            rate,
            channels,
        }
    }
    fn aac(rate: u32, channels: u8) -> Format {
        Format {
            media: Media::Aac,
            rate,
            channels,
        }
    }

    /// Every frame must parse as the same stream, and the stream must consist of
    /// whole frames only.
    fn assert_whole_frames(media: Media, bytes: &[u8], frames: usize) -> Result<(), Error> {
        let mut at = 0;
        let mut keys = std::collections::BTreeSet::new();
        let mut count = 0;
        while at < bytes.len() {
            let (length, key) = crate::media::transition_header(media, &header(&bytes[at..])?)
                .ok_or(Error::StateUnavailable)?;
            keys.insert(key);
            at += length;
            count += 1;
        }
        assert_eq!(at, bytes.len(), "frames must end exactly at the end");
        assert_eq!(count, frames);
        assert_eq!(keys.len(), 1, "one format throughout");
        Ok(())
    }

    #[test]
    fn mp3_frames_are_whole_and_average_the_right_size() -> Result<(), Error> {
        for (rate, channels) in [
            (44100, 2),
            (44100, 1),
            (48000, 2),
            (32000, 2),
            (22050, 2),
            (24000, 1),
            (16000, 1),
        ] {
            let format = mp3(rate, channels);
            let bytes = make(format, 1000)?;
            assert_whole_frames(Media::Mp3, &bytes, 1000)?;
            // The padding bit keeps the byte rate exact: 64 kbit/s over the audio's duration.
            let seconds = 1000.0 * f64::from(format.frame_samples()) / f64::from(rate);
            let rate_out = bytes.len() as f64 * 8.0 / seconds;
            assert!(
                (rate_out - 64000.0).abs() < 64.0,
                "{rate} Hz: {rate_out} bit/s"
            );
            assert_eq!(
                Format::of_stream(Media::Mp3, &header(&bytes)?),
                Some(format),
                "{rate} Hz {channels} ch"
            );
        }
        Ok(())
    }

    #[test]
    fn aac_frames_are_whole_adts_in_every_valid_format() -> Result<(), Error> {
        for rate in AAC_RATES {
            for channels in [1, 2] {
                let format = aac(rate, channels);
                let bytes = make(format, 20)?;
                assert_whole_frames(Media::Aac, &bytes, 20)?;
                assert_eq!(
                    Format::of_stream(Media::Aac, &header(&bytes)?),
                    Some(format)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn formats_are_checked() {
        assert!(Format::parse("mp3", 44100, 2).is_ok());
        assert!(Format::parse("AAC", 48000, 1).is_ok());
        assert!(Format::parse("ogg", 44100, 2).is_err());
        assert!(Format::parse("mp3", 96000, 2).is_err());
        assert!(Format::parse("mp3", 44100, 3).is_err());
        assert!(Format::parse("aac", 44100, 0).is_err());
    }

    #[test]
    fn clock_keeps_audio_ahead_by_the_lead() {
        let format = mp3(44100, 2);
        let mut clock = Clock::new(format);
        let lead = std::time::Duration::from_millis(500);
        let first = clock.due(lead);
        // About half a second of samples, give or take the time this test took to run.
        assert!((21_000..23_000).contains(&first), "{first}");
        clock.made(first);
        assert!(clock.due(lead) < 1000);
    }

    fn file_of(format: Format, frames: usize) -> Result<Vec<u8>, Error> {
        make(format, frames)
    }

    #[test]
    fn a_file_is_cut_into_whole_frames_and_loops_without_gaps() -> Result<(), Error> {
        let format = mp3(44100, 2);
        let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x04abcd".to_vec();
        data.extend(file_of(format, 100)?);
        // A cut-off last frame, and a trailing ID3v1 tag, are dropped.
        let mut cut = file_of(format, 1)?;
        cut.truncate(100);
        data.extend(cut);
        let track = Track::parse(data)?;
        assert_eq!(track.format, format);
        assert_eq!(track.frames.len(), 100);
        let mut generator = Generator::looping(Arc::new(track));
        let mut out = Vec::new();
        for _ in 0..250 {
            generator.frame(&mut out);
        }
        assert_whole_frames(Media::Mp3, &out, 250)?;
        assert_eq!(generator.frame_samples(), 1152);
        Ok(())
    }

    #[test]
    fn a_file_must_be_audio_of_one_kind_and_long_enough() -> Result<(), Error> {
        assert!(Track::parse(b"RIFFWAVEfmt ................".to_vec()).is_err());
        assert!(Track::parse(vec![0xff]).is_err());
        // Under a second.
        assert!(Track::parse(file_of(mp3(44100, 2), 20)?).is_err());
        // The channel mode changes halfway.
        let mut mixed = file_of(mp3(44100, 2), 60)?;
        mixed.extend(file_of(mp3(44100, 1), 60)?);
        assert!(Track::parse(mixed).is_err());
        // AAC works too, and counts its own frame length.
        let track = Track::parse(file_of(aac(44100, 2), 100)?)?;
        assert_eq!(track.format, aac(44100, 2));
        assert_eq!(Generator::looping(Arc::new(track)).frame_samples(), 1024);
        Ok(())
    }

    #[test]
    fn an_info_frame_in_another_channel_mode_is_not_part_of_the_audio() -> Result<(), Error> {
        // As LAME writes files: a plain-stereo "Info" frame, then joint-stereo audio.
        let mut data = make(mp3(44100, 2), 1)?;
        data[36..40].copy_from_slice(b"Info");
        let mut audio = make(mp3(44100, 2), 60)?;
        let mut at = 0;
        while at < audio.len() {
            audio[at + 3] = 0x40;
            at += crate::media::transition_header(Media::Mp3, &header(&audio[at..])?)
                .ok_or(Error::StateUnavailable)?
                .0;
        }
        data.extend(audio);
        let track = Track::parse(data)?;
        assert_eq!(track.frames.len(), 60);
        Ok(())
    }
}
