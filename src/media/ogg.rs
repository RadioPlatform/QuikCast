use crate::error::Error;
use bytes::Bytes;

pub(crate) const MAX_PAGE: usize = 65_307;
pub(crate) const MAX_HEADERS: usize = 64 * 1024;
// Mapping counts exclude identification. Zero means unknown, bounded by this cap.
pub(crate) const MAX_FLAC_HEADERS: u16 = 128;
pub(crate) const MAX_FLAC_PACKET: usize = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Codec {
    Vorbis,
    Opus,
    Flac,
}

pub(crate) struct Page<'a> {
    pub bytes: &'a [u8],
    pub chain_start: bool,
    pub initialization: Option<Bytes>,
    pub joinable: bool,
    pub ended: bool,
}

pub(crate) struct Ogg {
    page: Vec<u8>,
    headers: Vec<u8>,
    serial: Option<u32>,
    sequence: u32,
    ended: bool,
    continued: bool,
    // Icecast serves cached header pages and then the current live page, so the
    // first page after headers may jump ahead in sequence and continue a packet.
    joined: bool,
    flac_continued_skipped: bool,
    codec: Option<Codec>,
    packets: u16,
    prefix: [u8; 51],
    previous_codec: Option<Codec>,
    flac_info: Option<super::flac::StreamInfo>,
    flac_headers: u16,
    flac_ready: bool,
    flac_seen: u8,
    prefix_len: usize,
    packet_len: usize,
}

fn buffer(capacity: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| Error::CapacityExhausted)?;
    if bytes.capacity() > capacity {
        return Err(Error::CapacityExhausted);
    }
    Ok(bytes)
}

pub(crate) fn checksum(page: &[u8]) -> u32 {
    let mut crc = 0_u32;
    for (index, byte) in page.iter().enumerate() {
        crc ^= u32::from(if (22..26).contains(&index) { 0 } else { *byte }) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    }
    crc
}
fn integer(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
impl Ogg {
    pub(crate) fn new() -> Result<Self, Error> {
        Ok(Self {
            page: buffer(MAX_PAGE)?,
            headers: buffer(MAX_HEADERS)?,
            serial: None,
            sequence: 0,
            ended: false,
            continued: false,
            joined: false,
            flac_continued_skipped: false,
            codec: None,
            packets: 0,
            prefix: [0; 51],
            previous_codec: None,
            flac_info: None,
            flac_headers: 0,
            flac_ready: false,
            flac_seen: 0,
            prefix_len: 0,
            packet_len: 0,
        })
    }
    fn needed(&self) -> Result<usize, Error> {
        if self.page.len() < 27 {
            return Ok(27);
        }
        if &self.page[..4] != b"OggS" || self.page[4] != 0 || self.page[5] & !7 != 0 {
            return Err(Error::MalformedMedia);
        }
        let header = 27 + usize::from(self.page[26]);
        if self.page.len() < header {
            return Ok(header);
        }
        Ok(header
            + self.page[27..header]
                .iter()
                .map(|b| usize::from(*b))
                .sum::<usize>())
    }
    pub(crate) fn feed(
        &mut self,
        input: &[u8],
        publish: impl FnMut(Page<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let result = self.feed_inner(input, publish);
        if result.is_err() {
            self.flac_info = None;
        }
        result
    }
    fn feed_inner(
        &mut self,
        mut input: &[u8],
        mut publish: impl FnMut(Page<'_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        while !input.is_empty() {
            let target = self.needed()?;
            let take = (target - self.page.len()).min(input.len());
            self.page.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.page.len() < self.needed()? {
                continue;
            }
            // All declared page bytes are present before any are accepted or published.
            let (chain_start, initialization, joinable) = self.validate()?;
            publish(Page {
                bytes: &self.page,
                chain_start,
                initialization,
                joinable,
                ended: self.ended,
            })?;
            self.page.clear();
        }
        Ok(())
    }
    pub(crate) fn codec(&self) -> Option<&'static str> {
        match self.codec {
            Some(Codec::Vorbis) => Some("vorbis"),
            Some(Codec::Opus) => Some("opus"),
            Some(Codec::Flac) => Some("flac"),
            None => None,
        }
    }
    pub(crate) fn audio_properties(&self) -> Option<super::flac::StreamInfo> {
        self.flac_info
    }
    pub(crate) fn finish(&self) -> Result<(), Error> {
        if !self.page.is_empty() || self.codec.is_none() || !self.ready() || self.continued {
            Err(Error::MalformedMedia)
        } else {
            Ok(())
        }
    }
    fn ready(&self) -> bool {
        match self.codec {
            Some(Codec::Vorbis) => self.packets == 3,
            Some(Codec::Opus) => self.packets == 2,
            Some(Codec::Flac) => self.flac_ready,
            None => false,
        }
    }
    fn complete_header(&mut self) -> Result<(), Error> {
        let p = &self.prefix[..self.prefix_len];
        if self.packets != 0 && self.codec == Some(Codec::Flac) {
            self.complete_flac_metadata()?;
        } else {
            match self.packets {
                0 if p.starts_with(b"\x01vorbis") && self.packet_len == 30 => {
                    if p[7..11] != [0; 4]
                        || p[11] == 0
                        || integer(&p[12..16]) == 0
                        || !(6..=13).contains(&(p[28] & 15))
                        || p[28] & 15 > p[28] >> 4
                        || p[28] >> 4 > 13
                        || p[29] & 1 == 0
                    {
                        return Err(Error::MalformedMedia);
                    }
                    self.codec = Some(Codec::Vorbis);
                }
                0 if p.starts_with(b"OpusHead") && self.packet_len >= 19 => {
                    if !(1..=15).contains(&p[8])
                        || !(1..=2).contains(&p[9])
                        || p[18] != 0
                        || self.packet_len != 19
                    {
                        return Err(Error::UnsupportedMedia);
                    }
                    self.codec = Some(Codec::Opus);
                }
                0 if p.starts_with(b"\x7fFLAC") && self.packet_len == 51 => {
                    if p[5..7] != [1, 0] {
                        return Err(Error::UnsupportedMedia);
                    }
                    let count = u16::from_be_bytes([p[7], p[8]]);
                    if count > MAX_FLAC_HEADERS
                        || &p[9..13] != b"fLaC"
                        || p[13..17] != [0, 0, 0, 34]
                    {
                        return Err(Error::MalformedMedia);
                    }
                    self.flac_info = Some(super::flac::streaminfo(&p[17..51])?);
                    self.flac_headers = count;
                    self.codec = Some(Codec::Flac);
                }
                1 => match self.codec {
                    Some(Codec::Vorbis)
                        if p.starts_with(b"\x03vorbis") && self.packet_len >= 16 => {}
                    Some(Codec::Opus) if p.starts_with(b"OpusTags") && self.packet_len >= 16 => {}
                    _ => return Err(Error::MalformedMedia),
                },
                2 if matches!(self.codec, Some(Codec::Vorbis))
                    && p.starts_with(b"\x05vorbis")
                    && self.packet_len > 7 => {}
                _ => return Err(Error::UnsupportedMedia),
            }
        }
        if self.packets == 0
            && self.previous_codec.is_some_and(|old| {
                (old == Codec::Flac || self.codec == Some(Codec::Flac)) && Some(old) != self.codec
            })
        {
            return Err(Error::UnsupportedMedia);
        }
        self.packets = self.packets.checked_add(1).ok_or(Error::MalformedMedia)?;
        self.prefix_len = 0;
        self.packet_len = 0;
        Ok(())
    }
    fn complete_flac_metadata(&mut self) -> Result<(), Error> {
        let p = &self.prefix[..self.prefix_len];
        if self.packets > MAX_FLAC_HEADERS || p.len() < 4 {
            return Err(Error::MalformedMedia);
        }
        let kind = p[0] & 127;
        let length = (usize::from(p[1]) << 16) | (usize::from(p[2]) << 8) | usize::from(p[3]);
        if !(1..=126).contains(&kind)
            || self.packet_len != length + 4
            || (self.packets == 1 && (kind != 4 || length < 8))
            || (kind == 2 && length < 4)
            || (kind == 3 && !length.is_multiple_of(18))
        {
            return Err(Error::MalformedMedia);
        }
        if matches!(kind, 3..=5) {
            let bit = 1 << kind;
            if self.flac_seen & bit != 0 {
                return Err(Error::MalformedMedia);
            }
            self.flac_seen |= bit;
        }
        let last = p[0] & 128 != 0;
        if self.flac_headers != 0
            && (last != (self.packets == self.flac_headers) || self.packets > self.flac_headers)
        {
            return Err(Error::MalformedMedia);
        }
        if !last && self.packets == MAX_FLAC_HEADERS {
            return Err(Error::MalformedMedia);
        }
        self.flac_ready = last;
        Ok(())
    }
    fn validate(&mut self) -> Result<(bool, Option<Bytes>, bool), Error> {
        if checksum(&self.page) != integer(&self.page[22..26]) {
            return Err(Error::MalformedMedia);
        }
        let flags = self.page[5];
        let serial = integer(&self.page[14..18]);
        let sequence = integer(&self.page[18..22]);
        let start = self.serial.is_none() || self.ended;
        if start {
            if flags & 3 != 2 || sequence != 0 {
                return Err(Error::MalformedMedia);
            }
            self.serial = Some(serial);
            self.sequence = 0;
            self.ended = false;
            self.continued = false;
            self.joined = false;
            self.flac_continued_skipped = false;
            self.previous_codec = self.codec;
            self.codec = None;
            self.flac_info = None;
            self.flac_headers = 0;
            self.flac_ready = false;
            self.flac_seen = 0;
            self.packets = 0;
            self.prefix_len = 0;
            self.packet_len = 0;
            if self.headers.capacity() == 0 {
                self.headers = buffer(MAX_HEADERS)?;
            } else {
                self.headers.clear();
            }
        } else if flags & 2 != 0 || self.serial != Some(serial) {
            return Err(Error::MalformedMedia);
        }
        // A relay attaches to a live stream after the producer's headers, so the
        // first page received after them legitimately jumps ahead in sequence and
        // may resume a packet that started before the attachment. Every following
        // page must be contiguous again.
        // Only a forward jump is tolerated; a contiguous page is validated strictly.
        let jumped = !start
            && self.joined
            && sequence != self.sequence
            && sequence.wrapping_sub(self.sequence) < 1 << 31;
        if !start && !jumped && (sequence != self.sequence || (flags & 1 != 0) != self.continued) {
            return Err(Error::MalformedMedia);
        }
        if jumped && flags & 1 != 0 && self.codec == Some(Codec::Flac) {
            self.flac_continued_skipped = true;
            self.packet_len = 0;
            self.prefix_len = 0;
        }
        self.sequence = sequence.wrapping_add(1); // Ogg page counters are modulo 2^32.
        let was_ready = self.ready();
        let segments = usize::from(self.page[26]);
        let mut offset = 27 + segments;
        for index in 0..segments {
            let length = usize::from(self.page[27 + index]);
            if !self.ready() {
                self.packet_len = self
                    .packet_len
                    .checked_add(length)
                    .ok_or(Error::MalformedMedia)?;
                if self.packet_len > MAX_HEADERS {
                    return Err(Error::MalformedMedia);
                }
                let copy = length.min(self.prefix.len() - self.prefix_len);
                self.prefix[self.prefix_len..self.prefix_len + copy]
                    .copy_from_slice(&self.page[offset..offset + copy]);
                self.prefix_len += copy;
                if length < 255 {
                    self.complete_header()?;
                    if self.ready() && index + 1 != segments {
                        return Err(Error::MalformedMedia);
                    }
                }
            }
            if was_ready && self.codec == Some(Codec::Flac) {
                self.packet_len = self
                    .packet_len
                    .checked_add(length)
                    .ok_or(Error::MalformedMedia)?;
                if self.packet_len > MAX_FLAC_PACKET {
                    return Err(Error::MalformedMedia);
                }
                if self.flac_continued_skipped {
                    if length < 255 {
                        self.flac_continued_skipped = false;
                        self.prefix_len = 0;
                        self.packet_len = 0;
                    }
                } else {
                    if self.prefix_len == 0 && length != 0 {
                        if self.page[offset] != 255 {
                            return Err(Error::MalformedMedia);
                        }
                        self.prefix_len = 1;
                    }
                    if length < 255 {
                        if self.packet_len < 8 || self.prefix_len == 0 {
                            return Err(Error::MalformedMedia);
                        }
                        self.prefix_len = 0;
                        self.packet_len = 0;
                    }
                }
            }
            self.continued = length == 255;
            offset += length;
        }
        if self.codec == Some(Codec::Flac)
            && !was_ready
            && (self.page[6..14] != [0; 8] || flags & 4 != 0 || (start && self.page.len() != 79))
        {
            return Err(Error::MalformedMedia);
        }
        if start && (self.packets != 1 || self.continued) {
            return Err(Error::MalformedMedia);
        }
        let initialization = if !was_ready {
            if self.headers.len() + self.page.len() > MAX_HEADERS {
                return Err(Error::MalformedMedia);
            }
            self.headers.extend_from_slice(&self.page);
            if self.ready() {
                Some(Bytes::from(std::mem::take(&mut self.headers)))
            } else {
                None
            }
        } else {
            None
        };
        if !was_ready && self.ready() {
            self.joined = true;
        } else if was_ready {
            self.joined = false;
        }
        if flags & 4 != 0 {
            if !self.ready() || self.continued {
                return Err(Error::MalformedMedia);
            }
            self.ended = true;
        }
        Ok((start, initialization, was_ready && flags & 1 == 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OPUS: &[u8] = include_bytes!("../../fixtures/icecast/2.4.4-media-complete/opus.ogg");
    const VORBIS: &[u8] = include_bytes!("../../fixtures/icecast/2.4.4-media-complete/vorbis.ogg");
    fn page(serial: u32, sequence: u32, flags: u8, laces: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut result = vec![0; 27];
        result[..4].copy_from_slice(b"OggS");
        result[5] = flags;
        result[14..18].copy_from_slice(&serial.to_le_bytes());
        result[18..22].copy_from_slice(&sequence.to_le_bytes());
        result[26] = laces.len() as u8;
        result.extend_from_slice(laces);
        result.extend_from_slice(payload);
        let crc = checksum(&result);
        result[22..26].copy_from_slice(&crc.to_le_bytes());
        result
    }
    #[test]
    fn real_streams_split_headers_pages_and_chains() -> Result<(), Error> {
        for input in [OPUS, VORBIS] {
            for chunk in [1, 7, 255, 4096, 16384] {
                let mut parser = Ogg::new()?;
                let mut delivered = Vec::new();
                let mut init = None;
                let mut boundaries = 0;
                for bytes in input.chunks(chunk) {
                    parser.feed(bytes, |p| {
                        delivered.extend_from_slice(p.bytes);
                        if let Some(bytes) = p.initialization {
                            init = Some(bytes);
                        }
                        boundaries += usize::from(p.joinable);
                        Ok(())
                    })?;
                }
                parser.finish()?;
                assert_eq!(delivered, input);
                assert!(init.ok_or(Error::StateUnavailable)?.len() <= MAX_HEADERS);
                assert!(boundaries > 0);
            }
        }
        let mut parser = Ogg::new()?;
        let mut starts = 0;
        for input in [OPUS, VORBIS, OPUS] {
            parser.feed(input, |p| {
                starts += usize::from(p.chain_start);
                Ok(())
            })?;
        }
        assert_eq!(starts, 3);
        parser.finish()?;
        Ok(())
    }
    #[test]
    fn corruption_truncation_multiplex_and_header_ceiling() -> Result<(), Error> {
        let mut broken = OPUS.to_vec();
        broken[35] ^= 1;
        assert!(Ogg::new()?.feed(&broken, |_| Ok(())).is_err());
        let mut truncated = Ogg::new()?;
        truncated.feed(&OPUS[..OPUS.len() - 1], |_| Ok(()))?;
        assert!(truncated.finish().is_err());
        let first_size = 27
            + usize::from(OPUS[26])
            + OPUS[27..27 + usize::from(OPUS[26])]
                .iter()
                .map(|b| usize::from(*b))
                .sum::<usize>();
        let first = &OPUS[..first_size];
        let serial = integer(&first[14..18]);
        for invalid in [
            page(serial + 1, 1, 0, &[1], &[0]),
            page(serial, 9, 0, &[1], &[0]),
            page(serial, 1, 1, &[1], &[0]),
        ] {
            let mut parser = Ogg::new()?;
            parser.feed(first, |_| Ok(()))?;
            assert!(parser.feed(&invalid, |_| Ok(())).is_err());
        }
        let mut parser = Ogg::new()?;
        parser.feed(first, |_| Ok(()))?;
        let mut huge = vec![0; 65025];
        huge[..8].copy_from_slice(b"OpusTags");
        let maximum = page(serial, 1, 0, &[255; 255], &huge);
        assert_eq!(maximum.len(), MAX_PAGE);
        parser.feed(&maximum, |_| Ok(()))?;
        assert!(
            parser
                .feed(&page(serial, 2, 1, &[255, 245], &[0; 500]), |_| Ok(()))
                .is_err()
        );
        Ok(())
    }
    fn pages(input: &[u8]) -> Vec<&[u8]> {
        let mut result = Vec::new();
        let mut offset = 0;
        while offset < input.len() {
            let header = 27 + usize::from(input[offset + 26]);
            let size = header
                + input[offset + 27..offset + header]
                    .iter()
                    .map(|b| usize::from(*b))
                    .sum::<usize>();
            result.push(&input[offset..offset + size]);
            offset += size;
        }
        result
    }
    fn resequence(source: &[u8], sequence: u32, continued: bool) -> Vec<u8> {
        let mut bytes = source.to_vec();
        bytes[18..22].copy_from_slice(&sequence.to_le_bytes());
        if continued {
            bytes[5] |= 1;
        }
        let crc = checksum(&bytes);
        bytes[22..26].copy_from_slice(&crc.to_le_bytes());
        bytes
    }
    #[test]
    fn relay_attachment_resyncs_after_cached_headers() -> Result<(), Error> {
        for (input, expected) in [(OPUS, "opus"), (VORBIS, "vorbis")] {
            let source = pages(input);
            for continued in [false, true] {
                let mut stream = source[0].to_vec();
                stream.extend_from_slice(source[1]);
                stream.extend_from_slice(&resequence(source[5], 90_000, continued));
                stream.extend_from_slice(&resequence(source[6], 90_001, false));
                for chunk in [1, 7, 255, 4096, stream.len()] {
                    let mut parser = Ogg::new()?;
                    let mut delivered = Vec::new();
                    let mut joins = 0;
                    for bytes in stream.chunks(chunk) {
                        parser.feed(bytes, |page| {
                            delivered.extend_from_slice(page.bytes);
                            joins += usize::from(page.joinable);
                            Ok(())
                        })?;
                    }
                    assert_eq!(delivered, stream);
                    assert_eq!(parser.codec(), Some(expected));
                    assert!(joins > 0);
                }
            }
        }
        Ok(())
    }
    #[test]
    fn backward_or_repeated_sequence_after_headers_is_fatal() -> Result<(), Error> {
        let source = pages(OPUS);
        for sequence in [1, 2] {
            let mut parser = Ogg::new()?;
            parser.feed(source[0], |_| Ok(()))?;
            parser.feed(source[1], |_| Ok(()))?;
            // Contiguous is 2; 1 is a replay, and a continued flag on a
            // contiguous page must still match the previous packet state.
            let page = resequence(source[2], sequence, sequence == 2);
            assert!(parser.feed(&page, |_| Ok(())).is_err(), "{sequence}");
        }
        Ok(())
    }
    #[test]
    fn sequence_gaps_after_the_attachment_page_remain_fatal() -> Result<(), Error> {
        let source = pages(OPUS);
        let mut parser = Ogg::new()?;
        parser.feed(source[0], |_| Ok(()))?;
        parser.feed(source[1], |_| Ok(()))?;
        parser.feed(&resequence(source[2], 50, false), |_| Ok(()))?;
        assert!(
            parser
                .feed(&resequence(source[3], 99, false), |_| Ok(()))
                .is_err()
        );
        Ok(())
    }
}

#[cfg(test)]
mod flac_tests {
    use super::*;
    const REAL: &[u8] = include_bytes!("../../fixtures/ogg-flac/ffmpeg.ogg");
    const MONO: &[u8] = include_bytes!("../../fixtures/ogg-flac/ffmpeg-mono.ogg");
    const OPUS: &[u8] = include_bytes!("../../fixtures/icecast/2.4.4-media-complete/opus.ogg");
    fn pages(input: &[u8]) -> Vec<&[u8]> {
        let mut result = Vec::new();
        let mut offset = 0;
        while offset < input.len() {
            let h = 27 + usize::from(input[offset + 26]);
            let len = h + input[offset + 27..offset + h]
                .iter()
                .map(|b| usize::from(*b))
                .sum::<usize>();
            result.push(&input[offset..offset + len]);
            offset += len;
        }
        result
    }
    fn page(sequence: u32, flags: u8, laces: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0; 27];
        b[..4].copy_from_slice(b"OggS");
        b[5] = flags;
        b[14..18].copy_from_slice(&REAL[14..18]);
        b[18..22].copy_from_slice(&sequence.to_le_bytes());
        b[26] = laces.len() as u8;
        b.extend(laces);
        b.extend(payload);
        checksum_page(&mut b);
        b
    }
    fn checksum_page(b: &mut [u8]) {
        let crc = checksum(b);
        b[22..26].copy_from_slice(&crc.to_le_bytes());
    }
    fn id(count: u16) -> Vec<u8> {
        let mut payload = REAL[28..79].to_vec();
        payload[7..9].copy_from_slice(&count.to_be_bytes());
        page(0, 2, &[51], &payload)
    }
    fn comment(last: bool, length: usize) -> Vec<u8> {
        let mut b = vec![
            if last { 0x84 } else { 4 },
            (length >> 16) as u8,
            (length >> 8) as u8,
            length as u8,
        ];
        b.extend(vec![0; length]);
        b
    }
    fn parse(input: &[u8], chunk: usize) -> Result<(Vec<u8>, Vec<Bytes>, usize), Error> {
        let mut p = Ogg::new()?;
        let mut bytes = Vec::new();
        let mut headers = Vec::new();
        let mut joins = 0;
        for b in input.chunks(chunk) {
            p.feed(b, |page| {
                bytes.extend(page.bytes);
                if let Some(h) = page.initialization {
                    headers.push(h);
                }
                joins += usize::from(page.joinable);
                Ok(())
            })?;
        }
        p.finish()?;
        assert_eq!(p.codec(), Some("flac"));
        Ok((bytes, headers, joins))
    }
    #[test]
    fn real_flac_pages_properties_and_split_ingress_are_exact() -> Result<(), Error> {
        for (input, rate, channels, depth) in [(REAL, 48000, 2, 16), (MONO, 44100, 1, 24)] {
            let expected = parse(input, input.len())?;
            for chunk in [1, 2, 7, 51, 255, 4096, 16384] {
                assert_eq!(parse(input, chunk)?, expected);
            }
            assert_eq!(expected.0, input);
            assert_eq!(expected.1, [Bytes::copy_from_slice(&input[..162])]);
            assert!(expected.2 > 0);
            let mut p = Ogg::new()?;
            p.feed(input, |_| Ok(()))?;
            let info = p.audio_properties().ok_or(Error::MalformedMedia)?;
            assert_eq!(info.sample_rate_hz, rate);
            assert_eq!(info.channels, channels);
            assert_eq!(info.bits_per_sample, depth);
        }
        Ok(())
    }
    #[test]
    fn mapping_signature_version_streaminfo_count_and_granule_rejections() -> Result<(), Error> {
        for offset in [28, 29, 33, 34, 37, 41, 44, 45] {
            let mut broken = id(1);
            broken[offset] ^= 0x80;
            checksum_page(&mut broken);
            assert!(
                Ogg::new()?.feed(&broken, |_| Ok(())).is_err(),
                "offset {offset}"
            );
        }
        for count in [129, 65535] {
            assert!(Ogg::new()?.feed(&id(count), |_| Ok(())).is_err());
        }
        for length in [0, 1, 5, 30, 50, 52] {
            let mut payload = REAL[28..79].to_vec();
            payload.resize(length, 0);
            assert!(
                Ogg::new()?
                    .feed(&page(0, 2, &[length as u8], &payload), |_| Ok(()))
                    .is_err()
            );
        }
        let mut granule = id(1);
        granule[6] = 1;
        checksum_page(&mut granule);
        assert!(Ogg::new()?.feed(&granule, |_| Ok(())).is_err());
        let mut p = Ogg::new()?;
        p.feed(&id(2), |_| Ok(()))?;
        assert!(
            p.feed(&page(1, 0, &[12], &comment(true, 8)), |_| Ok(()))
                .is_err()
        );
        let mut p = Ogg::new()?;
        p.feed(&id(1), |_| Ok(()))?;
        assert!(
            p.feed(&page(1, 0, &[12], &comment(false, 8)), |_| Ok(()))
                .is_err()
        );
        let mut p = Ogg::new()?;
        p.feed(&id(1), |_| Ok(()))?;
        assert!(!p.ready());
        assert!(p.finish().is_err());
        let mut wrong = comment(true, 8);
        wrong[0] = 0x81;
        assert!(p.feed(&page(1, 0, &[12], &wrong), |_| Ok(())).is_err());
        Ok(())
    }
    #[test]
    fn continued_metadata_unknown_count_and_cache_completion() -> Result<(), Error> {
        for count in [0, 1] {
            let mut p = Ogg::new()?;
            let mut cache = None;
            let header = id(count);
            p.feed(&header, |_| Ok(()))?;
            let metadata = comment(true, 300);
            let first = page(1, 0, &[255], &metadata[..255]);
            p.feed(&first, |_| Ok(()))?;
            assert!(!p.ready());
            let last = page(2, 1, &[49], &metadata[255..]);
            p.feed(&last, |p| {
                cache = p.initialization;
                Ok(())
            })?;
            assert!(p.ready());
            assert_eq!(cache, Some(Bytes::from([header, first, last].concat())));
            p.finish()?;
        }
        let mut p = Ogg::new()?;
        p.feed(&id(1), |_| Ok(()))?;
        assert!(
            p.feed(&page(1, 1, &[12], &comment(true, 8)), |_| Ok(()))
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn initialization_byte_packet_and_unknown_count_bounds() -> Result<(), Error> {
        let mut p = Ogg::new()?;
        p.feed(&id(0), |_| Ok(()))?;
        p.feed(&page(1, 0, &[12], &comment(false, 8)), |_| Ok(()))?;
        for seq in 2..=128 {
            let padding = vec![1, 0, 0, 0];
            let result = p.feed(&page(seq, 0, &[4], &padding), |_| Ok(()));
            if seq == 128 {
                assert!(result.is_err());
            } else {
                result?;
            }
        }
        let mut p = Ogg::new()?;
        p.feed(&id(1), |_| Ok(()))?;
        let huge = comment(true, 65535);
        p.feed(&page(1, 0, &[255; 255], &huge[..65025]), |_| Ok(()))?;
        assert!(
            p.feed(&page(2, 1, &[255, 255, 4], &huge[65025..]), |_| Ok(()))
                .is_err()
        );
        let mut p = Ogg::new()?;
        p.feed(&REAL[..162], |_| Ok(()))?;
        let mut audio = vec![0; 65025];
        audio[0] = 255;
        for seq in 2..20 {
            let result = p.feed(
                &page(seq, if seq == 2 { 0 } else { 1 }, &[255; 255], &audio),
                |_| Ok(()),
            );
            if result.is_err() {
                assert!(p.packet_len > MAX_FLAC_PACKET);
                return Ok(());
            }
        }
        panic!("unbounded FLAC audio packet");
    }
    #[test]
    fn relay_attachment_resyncs_after_headers_and_skips_continued_packet() -> Result<(), Error> {
        let source = pages(REAL);
        let mut stream = source[0].to_vec();
        stream.extend_from_slice(source[1]);
        let mut join = source[2].to_vec();
        join[5] |= 1;
        join[18..22].copy_from_slice(&500u32.to_le_bytes());
        checksum_page(&mut join);
        stream.extend_from_slice(&join);
        let mut next = source[3].to_vec();
        next[18..22].copy_from_slice(&501u32.to_le_bytes());
        checksum_page(&mut next);
        stream.extend_from_slice(&next);
        for chunk in [1, 7, 162, 4096, stream.len()] {
            let mut parser = Ogg::new()?;
            let mut delivered = Vec::new();
            for bytes in stream.chunks(chunk) {
                parser.feed(bytes, |page| {
                    delivered.extend_from_slice(page.bytes);
                    Ok(())
                })?;
            }
            assert_eq!(delivered, stream);
            assert_eq!(parser.codec(), Some("flac"));
            assert!(parser.audio_properties().is_some());
        }
        Ok(())
    }
    #[test]
    fn flac_chains_reset_properties_and_reject_codec_changes() -> Result<(), Error> {
        let mut p = Ogg::new()?;
        for (input, rate) in [(REAL, 48000), (MONO, 44100), (REAL, 48000)] {
            let mut starts = 0;
            p.feed(input, |page| {
                starts += usize::from(page.chain_start);
                Ok(())
            })?;
            assert_eq!(starts, 1);
            assert_eq!(
                p.audio_properties()
                    .ok_or(Error::MalformedMedia)?
                    .sample_rate_hz,
                rate
            );
        }
        assert!(p.feed(OPUS, |_| Ok(())).is_err());
        assert!(p.audio_properties().is_none());
        let mut p = Ogg::new()?;
        p.feed(OPUS, |_| Ok(()))?;
        assert!(p.feed(REAL, |_| Ok(())).is_err());
        let mut p = Ogg::new()?;
        p.feed(REAL, |_| Ok(()))?;
        let mut bad = id(1);
        bad[33] = 2;
        checksum_page(&mut bad);
        assert!(p.feed(&bad, |_| Ok(())).is_err());
        assert!(p.audio_properties().is_none());
        Ok(())
    }
    #[test]
    fn complete_headers_end_page_and_audio_packets_require_flac_type() -> Result<(), Error> {
        let mut p = Ogg::new()?;
        p.feed(&id(1), |_| Ok(()))?;
        let mut metadata = comment(true, 8);
        metadata.extend([255; 8]);
        assert!(
            p.feed(&page(1, 0, &[12, 8], &metadata), |_| Ok(()))
                .is_err()
        );
        let mut p = Ogg::new()?;
        p.feed(&REAL[..162], |_| Ok(()))?;
        assert!(p.feed(&page(2, 0, &[8], &[0; 8]), |_| Ok(())).is_err());
        for cut in [1, 20, 80, 161, REAL.len() - 1] {
            let mut p = Ogg::new()?;
            let _ = p.feed(&REAL[..cut], |_| Ok(()));
            assert!(p.finish().is_err());
        }
        let mut corrupted = REAL.to_vec();
        corrupted[200] ^= 1;
        assert!(Ogg::new()?.feed(&corrupted, |_| Ok(())).is_err());
        let real_pages = pages(REAL);
        let mut attached = real_pages[2].to_vec();
        attached[18] = 9;
        checksum_page(&mut attached);
        let mut p = Ogg::new()?;
        p.feed(&REAL[..162], |_| Ok(()))?;
        p.feed(&attached, |_| Ok(()))?;
        let mut sequence = real_pages[3].to_vec();
        sequence[18] = 11;
        checksum_page(&mut sequence);
        assert!(p.feed(&sequence, |_| Ok(())).is_err());
        Ok(())
    }
    proptest::proptest! {
        #[test]
        fn mutated_mapping_states_are_bounded_and_chunk_independent(index in 0..REAL.len(), value in proptest::prelude::any::<u8>(), chunk in 1..1024usize, initialized in proptest::prelude::any::<bool>()) {
            let mut b=REAL.to_vec();b[index]=value;
            // Recompute page CRC to exercise mapping semantics rather than just CRC rejection.
            let mut offset=0;
            for page_bytes in pages(REAL) {checksum_page(&mut b[offset..offset+page_bytes.len()]);offset+=page_bytes.len();}
            let run=|split:usize| -> Result<(bool,Vec<u8>,Option<super::super::flac::StreamInfo>),Error>{
                let mut p=Ogg::new()?;let mut output=Vec::new();let mut ok=true;
                if initialized{p.feed(REAL, |_|Ok(()))?;}
                for part in b.chunks(split) {
                    if p.feed(part, |page|{output.extend(page.bytes);Ok(())}).is_err(){ok=false;break;}
                    assert!(p.page.len()<=MAX_PAGE);
                    assert!(p.headers.len()<=MAX_HEADERS);
                    assert!(p.prefix_len<=51);
                    assert!(p.packets<=MAX_FLAC_HEADERS+1);
                }
                if ok{ok=p.finish().is_ok();}
                Ok((ok,output,p.audio_properties()))
            };
            proptest::prop_assert_eq!(run(chunk)?,run(1)?);
        }
    }
}
