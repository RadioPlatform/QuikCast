//! PROXY protocol v1/v2 header parsing for trusted layer-4 proxies. Only the
//! header is consumed (never any following bytes) and every size is bounded.
use crate::error::Error;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt};

const V1_MAX: usize = 107;
const V2_SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
/// Addresses need at most 36 bytes; the rest is TLV data, bounded and discarded.
const V2_MAX_PAYLOAD: usize = 512;

/// Reads one PROXY header. `Some(addr)` is the original client; `None` means
/// the proxy sent LOCAL/UNKNOWN (for example a health check), so the transport
/// peer stays authoritative.
pub(crate) async fn read<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<SocketAddr>, Error> {
    let mut start = [0; 6];
    reader.read_exact(&mut start).await.map_err(eof)?;
    if &start == b"PROXY " {
        return version1(reader).await;
    }
    if start != V2_SIGNATURE[..6] {
        return Err(Error::MalformedRequest);
    }
    let mut rest = [0; 6];
    reader.read_exact(&mut rest).await.map_err(eof)?;
    if rest != V2_SIGNATURE[6..] {
        return Err(Error::MalformedRequest);
    }
    version2(reader).await
}

fn eof(error: std::io::Error) -> Error {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        Error::ClientDisconnected
    } else {
        Error::Io(error)
    }
}

async fn version1<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<SocketAddr>, Error> {
    let mut line = Vec::with_capacity(V1_MAX);
    line.extend_from_slice(b"PROXY ");
    loop {
        if line.len() >= V1_MAX {
            return Err(Error::MalformedRequest);
        }
        let mut byte = [0];
        reader.read_exact(&mut byte).await.map_err(eof)?;
        line.push(byte[0]);
        if line.ends_with(b"\r\n") {
            break;
        }
    }
    let text =
        std::str::from_utf8(&line[6..line.len() - 2]).map_err(|_| Error::MalformedRequest)?;
    let mut fields = text.split(' ');
    match fields.next() {
        Some("UNKNOWN") => Ok(None),
        Some(family @ ("TCP4" | "TCP6")) => {
            let (Some(source), Some(destination), Some(source_port), Some(destination_port), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(Error::MalformedRequest);
            };
            let source: IpAddr = source.parse().map_err(|_| Error::MalformedRequest)?;
            let destination: IpAddr = destination.parse().map_err(|_| Error::MalformedRequest)?;
            if source.is_ipv4() != (family == "TCP4") || source.is_ipv4() != destination.is_ipv4() {
                return Err(Error::MalformedRequest);
            }
            let port = |value: &str| -> Result<u16, Error> {
                // Reject signs and leading zeros the specification does not allow.
                if value.is_empty()
                    || value.len() > 5
                    || !value.bytes().all(|b| b.is_ascii_digit())
                    || (value.len() > 1 && value.starts_with('0'))
                {
                    return Err(Error::MalformedRequest);
                }
                value.parse().map_err(|_| Error::MalformedRequest)
            };
            let source_port = port(source_port)?;
            port(destination_port)?;
            Ok(Some(SocketAddr::new(source, source_port)))
        }
        _ => Err(Error::MalformedRequest),
    }
}

async fn version2<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<SocketAddr>, Error> {
    let mut fixed = [0; 4];
    reader.read_exact(&mut fixed).await.map_err(eof)?;
    let [version_command, family_protocol, high, low] = fixed;
    let length = usize::from(u16::from_be_bytes([high, low]));
    if version_command >> 4 != 2 || length > V2_MAX_PAYLOAD {
        return Err(Error::MalformedRequest);
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).await.map_err(eof)?;
    match version_command & 0x0f {
        0 => Ok(None),
        1 => match family_protocol {
            0x11 if length >= 12 => {
                let address = Ipv4Addr::new(payload[0], payload[1], payload[2], payload[3]);
                let port = u16::from_be_bytes([payload[8], payload[9]]);
                Ok(Some(SocketAddr::new(IpAddr::V4(address), port)))
            }
            0x21 if length >= 36 => {
                let mut octets = [0; 16];
                octets.copy_from_slice(&payload[..16]);
                let port = u16::from_be_bytes([payload[32], payload[33]]);
                Ok(Some(SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::from(octets)),
                    port,
                )))
            }
            0x11 | 0x21 => Err(Error::MalformedRequest),
            // UNSPEC, datagram and UNIX families carry no usable TCP client address.
            _ => Ok(None),
        },
        _ => Err(Error::MalformedRequest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn parse(input: &[u8]) -> Result<(Option<SocketAddr>, Vec<u8>), Error> {
        let mut reader = input;
        let address = read(&mut reader).await?;
        Ok((address, reader.to_vec()))
    }
    fn v2(command: u8, family: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = V2_SIGNATURE.to_vec();
        bytes.push(0x20 | command);
        bytes.push(family);
        bytes.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    #[tokio::test]
    async fn v1_addresses_unknown_and_trailing_bytes_are_preserved() -> TestResult {
        let (address, rest) =
            parse(b"PROXY TCP4 203.0.113.9 10.0.0.1 51234 8000\r\nGET / HTTP/1.1\r\n").await?;
        assert_eq!(address, Some("203.0.113.9:51234".parse()?));
        assert_eq!(rest, b"GET / HTTP/1.1\r\n");
        let (address, _) = parse(b"PROXY TCP6 2001:db8::7 2001:db8::1 1 2\r\n").await?;
        assert_eq!(address, Some("[2001:db8::7]:1".parse()?));
        let (address, rest) = parse(b"PROXY UNKNOWN\r\nrest").await?;
        assert_eq!((address, rest.as_slice()), (None, b"rest".as_slice()));
        Ok(())
    }

    #[tokio::test]
    async fn v1_malformed_headers_are_rejected() {
        for input in [
            b"PROXY TCP4 203.0.113.9 10.0.0.1 51234\r\n".as_slice(),
            b"PROXY TCP4 2001:db8::7 2001:db8::1 1 2\r\n",
            b"PROXY TCP6 203.0.113.9 10.0.0.1 1 2\r\n",
            b"PROXY TCP4 203.0.113.9 10.0.0.1 65536 2\r\n",
            b"PROXY TCP4 203.0.113.9 10.0.0.1 +1 2\r\n",
            b"PROXY TCP4 203.0.113.9 10.0.0.1 01 2\r\n",
            b"PROXY TCP4 203.0.113.9 10.0.0.1 1 2 3\r\n",
            b"PROXY UDP4 203.0.113.9 10.0.0.1 1 2\r\n",
            b"GET / HTTP/1.1\r\n\r\n",
        ] {
            assert!(
                parse(input).await.is_err(),
                "{:?}",
                String::from_utf8_lossy(input)
            );
        }
        let mut long = b"PROXY UNKNOWN ".to_vec();
        long.extend(std::iter::repeat_n(b'x', 200));
        long.extend_from_slice(b"\r\n");
        assert!(parse(&long).await.is_err());
        // A truncated header is a disconnect, not a hang.
        assert!(matches!(
            parse(b"PROXY TCP4 203.0.113.9").await,
            Err(Error::ClientDisconnected)
        ));
    }

    #[tokio::test]
    async fn v2_addresses_local_tlvs_and_trailing_bytes() -> TestResult {
        let mut v4 = vec![203, 0, 113, 9, 10, 0, 0, 1];
        v4.extend_from_slice(&51234u16.to_be_bytes());
        v4.extend_from_slice(&8000u16.to_be_bytes());
        let mut input = v2(1, 0x11, &v4);
        input.extend_from_slice(b"tail");
        let (address, rest) = parse(&input).await?;
        assert_eq!(address, Some("203.0.113.9:51234".parse()?));
        assert_eq!(rest, b"tail");

        let mut v6 = "2001:db8::7".parse::<Ipv6Addr>()?.octets().to_vec();
        v6.extend_from_slice(&"2001:db8::1".parse::<Ipv6Addr>()?.octets());
        v6.extend_from_slice(&7u16.to_be_bytes());
        v6.extend_from_slice(&8u16.to_be_bytes());
        v6.extend_from_slice(&[0xee, 0, 3, 1, 2, 3]); // TLV is skipped.
        let (address, _) = parse(&v2(1, 0x21, &v6)).await?;
        assert_eq!(address, Some("[2001:db8::7]:7".parse()?));

        assert_eq!(parse(&v2(0, 0x00, &[])).await?.0, None);
        assert_eq!(parse(&v2(1, 0x00, &[])).await?.0, None);
        assert_eq!(parse(&v2(1, 0x31, &[0; 20])).await?.0, None);
        Ok(())
    }

    #[tokio::test]
    async fn v2_malformed_headers_are_rejected() {
        let mut bad_version = v2(1, 0x11, &[0; 12]);
        bad_version[12] = 0x11;
        let mut bad_signature = v2(1, 0x11, &[0; 12]);
        bad_signature[8] ^= 1;
        for input in [
            v2(1, 0x11, &[0; 11]),
            v2(1, 0x21, &[0; 35]),
            v2(2, 0x11, &[0; 12]),
            v2(1, 0x11, &vec![0; V2_MAX_PAYLOAD + 1]),
            bad_version,
            bad_signature,
        ] {
            assert!(parse(&input).await.is_err());
        }
        // Declared payload longer than the stream is a disconnect.
        let mut short = v2(1, 0x11, &[0; 12]);
        short.truncate(short.len() - 3);
        assert!(matches!(
            parse(&short).await,
            Err(Error::ClientDisconnected)
        ));
    }
}
