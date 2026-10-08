//! Native FLAC framing only (RFC 9639); no subframe or PCM decoding.
//! A successor must have a valid CRC-8 header, consistent audio properties and
//! consecutive coded number, AND the preceding frame must have CRC-16 residue 0.
//! Each byte is scanned/CRC'd once, with at most 16 bytes of header lookahead.
use crate::error::Error;
use bytes::Bytes;

pub(crate) const HEADER_LOOKAHEAD: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StreamInfo {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
    pub min_block: u16,
    pub max_block: u16,
    pub min_frame: usize,
    pub max_frame: usize,
    pub total_samples: u64,
}
fn u24(b: &[u8]) -> usize {
    (usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2])
}
pub(crate) fn streaminfo(b: &[u8]) -> Result<StreamInfo, Error> {
    if b.len() != 34 {
        return Err(Error::MalformedMedia);
    }
    let packed = u64::from_be_bytes(b[10..18].try_into().map_err(|_| Error::MalformedMedia)?);
    let info = StreamInfo {
        min_block: u16::from_be_bytes([b[0], b[1]]),
        max_block: u16::from_be_bytes([b[2], b[3]]),
        min_frame: u24(&b[4..7]),
        max_frame: u24(&b[7..10]),
        sample_rate_hz: (packed >> 44) as u32,
        channels: ((packed >> 41) & 7) as u8 + 1,
        bits_per_sample: ((packed >> 36) & 31) as u8 + 1,
        total_samples: packed & 0xf_ffff_ffff,
    };
    if info.min_block < 16
        || info.max_block < info.min_block
        || info.sample_rate_hz == 0
        || info.bits_per_sample < 4
        || (info.min_frame != 0 && info.max_frame != 0 && info.min_frame > info.max_frame)
    {
        return Err(Error::MalformedMedia);
    }
    Ok(info)
}
fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0_u8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 != 0 { 7 } else { 0 };
        }
    }
    crc
}
fn crc16(mut crc: u16, byte: u8) -> u16 {
    crc ^= u16::from(byte) << 8;
    for _ in 0..8 {
        crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x8005 } else { 0 };
    }
    crc
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    length: usize,
    variable: bool,
    number: u64,
    block: u32,
}
// None means incomplete; Err means invalid. FLAC's extended UTF-8 codes are
// numeric, so Unicode scalar/surrogate restrictions do not apply.
fn header(b: &[u8], info: StreamInfo) -> Result<Option<Header>, Error> {
    let invalid = || Error::MalformedMedia;
    if b.len() < 4 {
        return Ok(None);
    }
    if b[0] != 255
        || b[1] & 0xfe != 0xf8
        || b[2] >> 4 == 0
        || b[2] & 15 == 15
        || b[3] & 1 != 0
        || b[3] >> 4 > 10
        || (b[3] >> 1) & 7 == 3
    {
        return Err(invalid());
    }
    let variable = b[1] & 1 != 0;
    if b.len() < 5 {
        return Ok(None);
    }
    let lead = b[4];
    let width = if lead < 128 {
        1
    } else {
        lead.leading_ones() as usize
    };
    if !(1..=7).contains(&width) || width == 1 && lead >= 128 || width == 7 && !variable {
        return Err(invalid());
    }
    if b.len() < 4 + width {
        return Ok(None);
    }
    let mut number = u64::from(lead & if width == 1 { 127 } else { 0x7f >> width });
    for byte in &b[5..4 + width] {
        if byte & 0xc0 != 0x80 {
            return Err(invalid());
        }
        number = (number << 6) | u64::from(byte & 63);
    }
    let minima = [0, 0, 128, 2048, 65536, 2097152, 67108864, 2147483648];
    if number < minima[width] || number > if variable { 0xf_ffff_ffff } else { 0x7fff_ffff } {
        return Err(invalid());
    }
    let block_code = b[2] >> 4;
    let rate_code = b[2] & 15;
    let block_extra = match block_code {
        6 => 1,
        7 => 2,
        _ => 0,
    };
    let rate_extra = match rate_code {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    let length = 4 + width + block_extra + rate_extra + 1;
    if b.len() < length {
        return Ok(None);
    }
    let mut offset = 4 + width;
    let block = match block_code {
        1 => 192,
        2..=5 => 576 << (block_code - 2),
        6 => u32::from(b[offset]) + 1,
        7 => u32::from(u16::from_be_bytes([b[offset], b[offset + 1]])) + 1,
        _ => 256 << (block_code - 8),
    };
    offset += block_extra;
    let rate = match rate_code {
        0 => info.sample_rate_hz,
        1..=11 => [
            0, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
        ][usize::from(rate_code)],
        12 => u32::from(b[offset]) * 1000,
        13 => u32::from(u16::from_be_bytes([b[offset], b[offset + 1]])),
        14 => u32::from(u16::from_be_bytes([b[offset], b[offset + 1]])) * 10,
        _ => return Err(invalid()),
    };
    let channels = if b[3] >> 4 <= 7 { (b[3] >> 4) + 1 } else { 2 };
    let depth = [info.bits_per_sample, 8, 12, 0, 16, 20, 24, 32][usize::from((b[3] >> 1) & 7)];
    if rate != info.sample_rate_hz
        || channels != info.channels
        || depth != info.bits_per_sample
        || block > u32::from(info.max_block)
        || crc8(&b[..length]) != 0
    {
        return Err(invalid());
    }
    Ok(Some(Header {
        length,
        variable,
        number,
        block,
    }))
}

pub(crate) enum Unit<'a> {
    Initialization(Bytes, StreamInfo),
    Frame(&'a [u8]),
}
pub(crate) struct Flac {
    initialization: Vec<u8>,
    metadata_offset: usize,
    metadata_end: Option<usize>,
    seen: u8,
    info: Option<StreamInfo>,
    ready: bool,
    frame: Vec<u8>,
    current: Option<Header>,
    scan: usize,
    crc: u16,
    init_limit: usize,
    frame_limit: usize,
    failed: bool,
}
fn buffer(limit: usize) -> Result<Vec<u8>, Error> {
    let mut b = Vec::new();
    b.try_reserve_exact(limit)
        .map_err(|_| Error::CapacityExhausted)?;
    if b.capacity() > limit {
        return Err(Error::CapacityExhausted);
    }
    Ok(b)
}
impl Flac {
    pub(crate) fn new(init_limit: usize, frame_limit: usize) -> Result<Self, Error> {
        Ok(Self {
            initialization: buffer(init_limit)?,
            metadata_offset: 4,
            metadata_end: None,
            seen: 0,
            info: None,
            ready: false,
            frame: buffer(
                frame_limit
                    .checked_add(HEADER_LOOKAHEAD)
                    .ok_or(Error::CapacityExhausted)?,
            )?,
            current: None,
            scan: 0,
            crc: 0,
            init_limit,
            frame_limit,
            failed: false,
        })
    }
    pub(crate) fn feed(
        &mut self,
        input: &[u8],
        mut publish: impl FnMut(Unit<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.failed {
            return Err(Error::MalformedMedia);
        }
        let result = self.feed_inner(input, &mut publish);
        if result.is_err() {
            self.release();
        }
        result
    }
    fn release(&mut self) {
        self.failed = true;
        self.initialization = Vec::new();
        self.frame = Vec::new();
    }
    fn feed_inner(
        &mut self,
        input: &[u8],
        publish: &mut impl FnMut(Unit<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for byte in input {
            if !self.ready {
                if self.initialization.len() == self.init_limit {
                    return Err(Error::FlacLimit("initialization"));
                }
                self.initialization.push(*byte);
                self.metadata(publish)?;
            } else {
                if self.frame.len() == self.frame_limit + HEADER_LOOKAHEAD {
                    return Err(Error::FlacLimit("frame staging"));
                }
                self.frame.push(*byte);
                self.audio(publish)?;
            }
        }
        Ok(())
    }
    fn metadata(
        &mut self,
        publish: &mut impl FnMut(Unit<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let b = &self.initialization;
        if b.len() <= 4 {
            if b.as_slice() != &b"fLaC"[..b.len()] {
                return Err(Error::MalformedMedia);
            }
            return Ok(());
        }
        if self.metadata_end.is_none() {
            if b.len() < self.metadata_offset + 4 {
                return Ok(());
            }
            let h = &b[self.metadata_offset..];
            let kind = h[0] & 127;
            let length = u24(&h[1..4]);
            if kind == 127
                || (self.metadata_offset == 4 && (kind != 0 || length != 34))
                || (self.metadata_offset != 4 && kind == 0)
                || (kind == 2 && length < 4)
                || (kind == 3 && !length.is_multiple_of(18))
            {
                return Err(Error::MalformedMedia);
            }
            if matches!(kind, 0 | 3 | 4 | 5) {
                let bit = 1 << kind;
                if self.seen & bit != 0 {
                    return Err(Error::MalformedMedia);
                }
                self.seen |= bit;
            }
            let end = self
                .metadata_offset
                .checked_add(4)
                .and_then(|v| v.checked_add(length))
                .ok_or(Error::MalformedMedia)?;
            if end > self.init_limit {
                return Err(Error::FlacLimit("initialization"));
            }
            self.metadata_end = Some(end);
        }
        let end = self.metadata_end.ok_or(Error::StateUnavailable)?;
        if b.len() < end {
            return Ok(());
        }
        if self.metadata_offset == 4 {
            self.info = Some(streaminfo(&b[8..42])?);
        }
        let last = b[self.metadata_offset] & 128 != 0;
        self.metadata_offset = end;
        self.metadata_end = None;
        if last {
            self.ready = true;
            publish(Unit::Initialization(
                Bytes::from(std::mem::take(&mut self.initialization)),
                self.info.ok_or(Error::MalformedMedia)?,
            ))?;
        }
        Ok(())
    }
    fn audio(
        &mut self,
        publish: &mut impl FnMut(Unit<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let info = self.info.ok_or(Error::MalformedMedia)?;
        if self.current.is_none() {
            let Some(h) = header(&self.frame, info)? else {
                return Ok(());
            };
            if h.number != 0 {
                return Err(Error::MalformedMedia);
            }
            self.current = Some(h);
            self.scan = h.length + 2;
            self.crc = 0;
            // CRC prefix is initialized once enough bytes are available below.
        }
        let current = self.current.ok_or(Error::StateUnavailable)?;
        if self.frame.len() < self.scan {
            return Ok(());
        }
        if self.scan == current.length + 2 && self.crc == 0 {
            self.crc = self.frame[..self.scan].iter().fold(0, |c, b| crc16(c, *b));
        }
        while self.frame.len() > self.scan {
            if self.scan > self.frame_limit {
                return Err(Error::FlacLimit("frame staging"));
            }
            let candidate = header(&self.frame[self.scan..], info);
            if matches!(candidate, Ok(None)) {
                break;
            }
            if let Ok(Some(next)) = candidate {
                let expected = current.number.checked_add(if current.variable {
                    u64::from(current.block)
                } else {
                    1
                });
                if self.crc == 0 {
                    if next.variable != current.variable || Some(next.number) != expected {
                        return Err(Error::MalformedMedia);
                    }
                    if current.block < u32::from(info.min_block) {
                        return Err(Error::MalformedMedia);
                    }
                    self.validate_size(self.scan)?;
                    publish(Unit::Frame(&self.frame[..self.scan]))?;
                    self.frame.drain(..self.scan);
                    self.current = Some(next);
                    self.scan = next.length + 2;
                    self.crc = 0;
                    // Resume on the next incoming byte, so prefix initialization
                    // never reads beyond the candidate header.
                    return Ok(());
                }
            }
            self.crc = crc16(self.crc, self.frame[self.scan]);
            self.scan += 1;
        }
        Ok(())
    }
    fn validate_size(&self, length: usize) -> Result<(), Error> {
        let info = self.info.ok_or(Error::MalformedMedia)?;
        if length > self.frame_limit {
            return Err(Error::FlacLimit("frame staging"));
        }
        if (info.min_frame != 0 && length < info.min_frame)
            || (info.max_frame != 0 && length > info.max_frame)
        {
            return Err(Error::MalformedMedia);
        }
        Ok(())
    }
    pub(crate) fn finish(
        &mut self,
        mut publish: impl FnMut(Unit<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let result = (|| {
            if self.failed || !self.ready {
                return Err(Error::MalformedMedia);
            }
            let h = self.current.ok_or(Error::MalformedMedia)?;
            if self.frame.len() < h.length + 2 {
                return Err(Error::MalformedMedia);
            }
            self.validate_size(self.frame.len())?;
            if self.frame.iter().fold(0, |c, b| crc16(c, *b)) != 0 {
                return Err(Error::MalformedMedia);
            }
            publish(Unit::Frame(&self.frame))?;
            self.frame.clear();
            Ok(())
        })();
        self.release();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(crate) const REAL: &[u8] = include_bytes!("../../fixtures/flac/ffmpeg-native.flac");
    fn init() -> Vec<u8> {
        let mut b = b"fLaC\x80\0\0\x22".to_vec();
        let mut info = [0; 34];
        info[..4].copy_from_slice(&[0, 16, 0x10, 0]);
        let packed = (48000_u64 << 44) | (1 << 41) | (15 << 36);
        info[10..18].copy_from_slice(&packed.to_be_bytes());
        b.extend(info);
        b
    }
    fn frame(number: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![255, 248, 0x8a, 0x18, number];
        b.push(crc8(&b));
        b.extend(payload);
        let crc = b.iter().fold(0, |c, b| crc16(c, *b));
        b.extend(crc.to_be_bytes());
        b
    }
    fn parse(input: &[u8], chunk: usize) -> Result<(Vec<u8>, Vec<Vec<u8>>), Error> {
        let mut parser = Flac::new(65536, 1024 * 1024)?;
        let mut initialization = Vec::new();
        let mut frames = Vec::new();
        let mut publish = |unit: Unit<'_>| {
            match unit {
                Unit::Initialization(b, info) => {
                    initialization.extend_from_slice(&b);
                    assert_eq!(info.sample_rate_hz, 48000);
                    assert_eq!(info.channels, 2);
                    assert_eq!(info.bits_per_sample, 16);
                }
                Unit::Frame(b) => frames.push(b.to_vec()),
            }
            Ok(())
        };
        for b in input.chunks(chunk) {
            parser.feed(b, &mut publish)?;
        }
        parser.finish(&mut publish)?;
        Ok((initialization, frames))
    }
    #[test]
    fn real_encoder_exact_bytes_all_chunk_sizes_and_final_crc() -> Result<(), Error> {
        let baseline = parse(REAL, REAL.len())?;
        assert!(baseline.1.len() > 20);
        for chunk in [1, 2, 7, 16, 255, 4096, 16384] {
            assert_eq!(parse(REAL, chunk)?, baseline);
        }
        let mut bytes = baseline.0;
        for frame in baseline.1 {
            bytes.extend(frame);
        }
        assert_eq!(bytes, REAL);
        for cut in [1, 2, 6, 17] {
            assert!(parse(&REAL[..REAL.len() - cut], 7).is_err());
        }
        Ok(())
    }
    #[test]
    fn metadata_unknown_blocks_and_declared_length_limits() -> Result<(), Error> {
        let mut b = init();
        b[4] = 0;
        b.extend([7, 0, 0, 3, 1, 2, 3]); // future block preserved
        b.extend([0x83, 0, 0, 0]); // empty seek table preserved
        let initialization = b.clone();
        b.extend(frame(0, &[0; 30]));
        b.extend(frame(1, &[0; 30]));
        assert_eq!(parse(&b, 1)?.0, initialization);
        let mut parser = Flac::new(42, 1024)?;
        assert!(parser.feed(&b, |_| Ok(())).is_err());
        assert_eq!(parser.frame.capacity(), 0);
        assert_eq!(parser.initialization.capacity(), 0);
        let mut huge = init();
        huge[4] = 0;
        huge.extend([0x86, 255, 255, 255]);
        assert!(Flac::new(65536, 1024)?.feed(&huge, |_| Ok(())).is_err());
        for cut in 0..initialization.len() {
            let mut parser = Flac::new(65536, 1024)?;
            let _ = parser.feed(&initialization[..cut], |_| Ok(()));
            assert!(parser.finish(|_| Ok(())).is_err());
        }
        for offset in [0, 4, 7, 8] {
            let mut invalid = init();
            invalid[offset] = 0xff;
            assert!(Flac::new(65536, 1024)?.feed(&invalid, |_| Ok(())).is_err());
        }
        let mut duplicate = init();
        duplicate[4] = 0;
        duplicate.extend_from_slice(&init()[4..]);
        assert!(
            Flac::new(65536, 1024)?
                .feed(&duplicate, |_| Ok(()))
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn header_crc_reserved_utf8_extensions_and_false_sync() -> Result<(), Error> {
        let info = streaminfo(&init()[8..])?;
        let good = frame(0, &[0; 30]);
        assert_eq!(header(&good, info)?.ok_or(Error::MalformedMedia)?.length, 6);
        for (offset, mask) in [(0, 1), (1, 2), (2, 0x80), (3, 1), (3, 0xe0), (5, 1)] {
            let mut bad = good.clone();
            bad[offset] ^= mask;
            assert!(header(&bad, info).is_err());
        }
        for code in [
            &[0xc0, 0x80][..],
            &[0x80][..],
            &[0xff][..],
            &[0xe0, 0x81, 0x80][..],
            &[0xc2, 0][..],
        ] {
            let mut bad = good[..4].to_vec();
            bad.extend(code);
            bad.extend([0; 16]);
            assert!(header(&bad, info).is_err());
        }
        // uncommon block (256 samples), sample rate (48000 Hz), number 128
        let mut extended = vec![255, 248, 0x7d, 0x18, 0xc2, 0x80, 0, 255, 0xbb, 0x80];
        extended.push(crc8(&extended));
        assert_eq!(
            header(&extended, info)?
                .ok_or(Error::MalformedMedia)?
                .number,
            128
        );
        for cut in 0..extended.len() {
            assert_eq!(header(&extended[..cut], info)?, None);
        }
        // Even a valid successor-looking header in payload cannot split a frame
        // without the preceding CRC-16 and consecutive coded number.
        let false_candidate = frame(1, &[0; 12]);
        let mut payload = vec![9; 40];
        payload.extend(&false_candidate);
        payload.extend([0xff, 0xf8, 0, 0, 7]);
        let first = frame(0, &payload);
        let second = frame(1, &[0; 12]);
        let mut bytes = init();
        bytes.extend(&first);
        bytes.extend(&second);
        assert_eq!(parse(&bytes, 1)?.1, [first, second]);
        Ok(())
    }
    #[test]
    fn unresolved_frames_are_bounded_and_errors_terminal() -> Result<(), Error> {
        let mut parser = Flac::new(42, 64)?;
        parser.feed(&init(), |_| Ok(()))?;
        let large = frame(0, &[0; 100]);
        assert!(parser.feed(&large, |_| Ok(())).is_err());
        assert_eq!(parser.frame.capacity(), 0);
        assert!(parser.feed(&init(), |_| Ok(())).is_err());
        let mut corrupt = init();
        corrupt.extend(frame(0, &[0; 30]));
        let end = corrupt.len() - 1;
        corrupt[end] ^= 1;
        assert!(parse(&corrupt, 1).is_err());
        Ok(())
    }
    #[test]
    fn variable_block_number_limits_and_discontinuous_frames() -> Result<(), Error> {
        let info = streaminfo(&init()[8..])?;
        let mut h = vec![
            255, 249, 0x8a, 0x18, 0xfe, 0x82, 0x80, 0x80, 0x80, 0x80, 0x80,
        ];
        h.push(crc8(&h));
        let parsed = header(&h, info)?.ok_or(Error::MalformedMedia)?;
        assert!(parsed.variable);
        assert_eq!(parsed.number, 1 << 31);
        h[1] = 248;
        assert!(header(&h, info).is_err()); // fixed frame numbers are at most 31 bits
        let mut bytes = init();
        bytes.extend(frame(0, &[0; 30]));
        bytes.extend(frame(2, &[0; 30]));
        assert!(parse(&bytes, 1).is_err());
        Ok(())
    }
    proptest::proptest! {
        #[test]
        fn mutated_real_streams_keep_bounded_state(index in 0..REAL.len(), value in proptest::prelude::any::<u8>(), chunk in 1..1024usize) {
            let mut input = REAL.to_vec(); input[index] = value;
            let run = |split: usize| -> Result<(bool, Vec<u8>), Error> {
                let mut p = Flac::new(65536, 65536)?;
                let mut audio = Vec::new();
                let mut ok = true;
                for b in input.chunks(split) {
                    if p.feed(b, |u| { if let Unit::Frame(b) = u { audio.extend(b); } Ok(()) }).is_err() { ok=false; break; }
                    assert!(p.frame.len() <= 65536 + HEADER_LOOKAHEAD);
                    assert!(p.initialization.len() <= 65536);
                }
                if ok { ok = p.finish(|u| { if let Unit::Frame(b) = u { audio.extend(b); } Ok(()) }).is_ok(); }
                assert!(audio.len() <= input.len());
                Ok((ok,audio))
            };
            proptest::prop_assert_eq!(run(chunk)?, run(1)?);
        }
        #[test]
        fn arbitrary_bytes_are_bounded_deterministic(data in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..8192), chunk in 1..64usize, initialized in proptest::prelude::any::<bool>()) {
            let run = |split: usize| -> Result<(bool, Vec<Vec<u8>>), Error> {
                let mut p = Flac::new(256, 512)?;
                if initialized { p.feed(&init(), |_| Ok(()))?; }
                let mut emitted = Vec::new();
                let mut ok = true;
                for b in data.chunks(split) {
                    if p.feed(b, |u| { if let Unit::Frame(b) = u { emitted.push(b.to_vec()); } Ok(()) }).is_err() { ok=false; break; }
                    assert!(p.frame.len() <= 512 + HEADER_LOOKAHEAD);
                    assert!(p.initialization.len() <= 256);
                    assert!(p.frame.capacity() <= 512 + HEADER_LOOKAHEAD);
                }
                Ok((ok, emitted))
            };
            proptest::prop_assert_eq!(run(chunk)?, run(1)?);
        }
    }
}
