//! Transport envelopes and single-program initialization only; no media decoding.
use crate::error::Error;
struct Section {
    bytes: [u8; 1024],
    len: usize,
    target: usize,
}
impl Section {
    fn new() -> Self {
        Self {
            bytes: [0; 1024],
            len: 0,
            target: 0,
        }
    }
    fn feed(&mut self, payload: &[u8], start: bool) -> Result<Option<&[u8]>, Error> {
        let mut data = payload;
        if start {
            let pointer = usize::from(*data.first().ok_or(Error::MalformedMedia)?);
            data = data.get(1 + pointer..).ok_or(Error::MalformedMedia)?;
            self.len = 0;
            self.target = 0;
        } else if self.len == 0 {
            return Ok(None);
        }
        for byte in data {
            if self.len == 0 && *byte == 0xff {
                break;
            }
            if self.len >= 1024 {
                return Err(Error::MalformedMedia);
            }
            self.bytes[self.len] = *byte;
            self.len += 1;
            if self.len == 3 {
                self.target =
                    3 + ((usize::from(self.bytes[1] & 15) << 8) | usize::from(self.bytes[2]));
                if !(12..=1024).contains(&self.target) {
                    return Err(Error::MalformedMedia);
                }
            }
            if self.target != 0 && self.len == self.target {
                let section = &self.bytes[..self.target];
                if crc(section) != 0 {
                    return Err(Error::MalformedMedia);
                }
                return Ok(Some(section));
            }
        }
        Ok(None)
    }
}
fn crc(input: &[u8]) -> u32 {
    let mut value = 0xffff_ffff_u32;
    for byte in input {
        value ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            value = if value & 0x8000_0000 != 0 {
                (value << 1) ^ 0x04c1_1db7
            } else {
                value << 1
            };
        }
    }
    value
}
pub(super) fn validate(input: &[u8]) -> Result<(), Error> {
    if input.is_empty() || !input.len().is_multiple_of(188) {
        return Err(Error::MalformedMedia);
    }
    let mut pat = Section::new();
    let mut pmt = Section::new();
    let mut program = None;
    let mut initialized = false;
    for packet in input.as_chunks::<188>().0 {
        if packet[0] != 0x47 || packet[1] & 0x80 != 0 || packet[3] & 0xc0 != 0 {
            return Err(Error::MalformedMedia);
        }
        let mode = (packet[3] >> 4) & 3;
        if mode == 0 {
            return Err(Error::MalformedMedia);
        }
        let mut offset = 4;
        if mode & 2 != 0 {
            offset = 5 + usize::from(packet[4]);
            if offset > 188 || (mode == 2 && offset != 188) || (mode == 3 && offset == 188) {
                return Err(Error::MalformedMedia);
            }
        }
        if mode & 1 == 0 {
            continue;
        }
        let pid = (u16::from(packet[1] & 31) << 8) | u16::from(packet[2]);
        let start = packet[1] & 0x40 != 0;
        if pid == 0 && program.is_none() {
            if let Some(section) = pat.feed(&packet[offset..], start)? {
                if section[0] != 0
                    || section[1] & 0x80 == 0
                    || section[5] & 1 == 0
                    || section[6] != 0
                    || section[7] != 0
                    || !(section.len() - 12).is_multiple_of(4)
                {
                    return Err(Error::MalformedMedia);
                }
                for entry in section[8..section.len() - 4].as_chunks::<4>().0 {
                    let number = u16::from_be_bytes([entry[0], entry[1]]);
                    if number == 0 {
                        continue;
                    }
                    if program.is_some() {
                        return Err(Error::MalformedMedia);
                    }
                    program = Some((
                        number,
                        (u16::from(entry[2] & 31) << 8) | u16::from(entry[3]),
                    ));
                }
                if program.is_none() {
                    return Err(Error::MalformedMedia);
                }
            }
        } else if program.is_some_and(|(_, p)| p == pid)
            && !initialized
            && let Some(section) = pmt.feed(&packet[offset..], start)?
        {
            if section.len() < 16
                || section[0] != 2
                || section[1] & 0x80 == 0
                || section[5] & 1 == 0
                || section[6] != 0
                || section[7] != 0
                || Some(u16::from_be_bytes([section[3], section[4]])) != program.map(|p| p.0)
            {
                return Err(Error::MalformedMedia);
            }
            let end = section.len() - 4;
            let mut pos = 12 + ((usize::from(section[10] & 15) << 8) | usize::from(section[11]));
            let mut entries = 0;
            while pos < end {
                if end - pos < 5 {
                    return Err(Error::MalformedMedia);
                }
                let n = (usize::from(section[pos + 3] & 15) << 8) | usize::from(section[pos + 4]);
                pos += 5 + n;
                entries += 1;
            }
            if pos != end || entries == 0 {
                return Err(Error::MalformedMedia);
            }
            initialized = true;
        }
    }
    if initialized {
        Ok(())
    } else {
        Err(Error::MalformedMedia)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TS: &[u8] = include_bytes!("../../fixtures/hls/tone-0.ts");
    #[test]
    fn real_transport_and_corrupt_envelopes() -> Result<(), Error> {
        validate(TS)?;
        for length in [0, 1, 187, TS.len() - 1] {
            assert!(validate(&TS[..length]).is_err());
        }
        let mut corrupt = TS.to_vec();
        corrupt[0] = 0;
        assert!(validate(&corrupt).is_err());
        let mut corrupt = TS.to_vec();
        corrupt[3] |= 0xc0;
        assert!(validate(&corrupt).is_err());
        let mut corrupt = TS.to_vec();
        corrupt[3] &= 0xcf;
        assert!(validate(&corrupt).is_err());
        Ok(())
    }
    proptest::proptest! {
        #[test]
        fn malformed_transport_never_panics(input in proptest::collection::vec(proptest::prelude::any::<u8>(),0..65536)) {let _=validate(&input);}
    }
}
