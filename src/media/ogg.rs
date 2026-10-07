use crate::error::Error;
use bytes::Bytes;

pub(crate) const MAX_PAGE: usize = 65_307;
pub(crate) const MAX_HEADERS: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum Codec {
    Vorbis,
    Opus,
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
    codec: Option<Codec>,
    packets: u8,
    prefix: [u8; 30],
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
            codec: None,
            packets: 0,
            prefix: [0; 30],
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
            None => None,
        }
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
            None => false,
        }
    }
    fn complete_header(&mut self) -> Result<(), Error> {
        let p = &self.prefix[..self.prefix_len];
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
            1 => match self.codec {
                Some(Codec::Vorbis) if p.starts_with(b"\x03vorbis") && self.packet_len >= 16 => {}
                Some(Codec::Opus) if p.starts_with(b"OpusTags") && self.packet_len >= 16 => {}
                _ => return Err(Error::MalformedMedia),
            },
            2 if matches!(self.codec, Some(Codec::Vorbis))
                && p.starts_with(b"\x05vorbis")
                && self.packet_len > 7 => {}
            _ => return Err(Error::UnsupportedMedia),
        }
        self.packets += 1;
        self.prefix_len = 0;
        self.packet_len = 0;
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
            self.codec = None;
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
        if sequence != self.sequence || (flags & 1 != 0) != self.continued {
            return Err(Error::MalformedMedia);
        }
        self.sequence = self.sequence.wrapping_add(1); // Ogg page counters are modulo 2^32.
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
            self.continued = length == 255;
            offset += length;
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
}
