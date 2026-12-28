use crate::{
    config::{HEADER_BYTES, MAX_HEADERS},
    error::Error,
};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Uri};
use tokio::io::AsyncReadExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    Raw,
    Length(u64),
    Chunked,
}
pub(crate) struct Head {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub framing: Framing,
    pub expect: bool,
    pub connection: crate::client::ConnectionInfo,
}
pub(crate) struct Preface {
    pub head: Head,
    pub replay: Bytes,
    pub body: Bytes,
}

/// Bounded form queries with unique decoded keys. Signed URLs use a stricter parser.
pub(crate) fn form_query(query: &str, max_fields: usize) -> Result<Vec<(String, String)>, Error> {
    form_query_bytes(query, max_fields)?
        .into_iter()
        .map(|(key, value)| {
            Ok((
                key,
                String::from_utf8(value).map_err(|_| Error::MalformedRequest)?,
            ))
        })
        .collect()
}
/// Like `form_query`, but values stay raw bytes so a caller can apply a legacy charset.
pub(crate) fn form_query_bytes(
    query: &str,
    max_fields: usize,
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    if query.len() > 2048 {
        return Err(Error::MalformedRequest);
    }
    let mut fields = Vec::new();
    if query.is_empty() {
        return Ok(fields);
    }
    for pair in query.split('&') {
        if fields.len() == max_fields {
            return Err(Error::MalformedRequest);
        }
        let (key, value) = pair.split_once('=').ok_or(Error::MalformedRequest)?;
        let key =
            String::from_utf8(decode_form_value(key)?).map_err(|_| Error::MalformedRequest)?;
        if fields.iter().any(|(existing, _)| existing == &key) {
            return Err(Error::MalformedRequest);
        }
        fields.push((key, decode_form_value(value)?));
    }
    Ok(fields)
}

fn decode_form_value(value: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(value.len());
    let mut input = value.bytes();
    while let Some(byte) = input.next() {
        out.push(match byte {
            b'+' => b' ',
            b'%' => {
                let hi = input.next().and_then(|b| char::from(b).to_digit(16));
                let lo = input.next().and_then(|b| char::from(b).to_digit(16));
                match (hi, lo) {
                    (Some(hi), Some(lo)) => (hi * 16 + lo) as u8,
                    _ => return Err(Error::MalformedRequest),
                }
            }
            _ => byte,
        });
    }
    Ok(out)
}

pub(crate) async fn preface(socket: &mut crate::transport::Stream) -> Result<Preface, Error> {
    let mut buffer = Vec::with_capacity(HEADER_BYTES);
    let mut scratch = [0_u8; 1024];
    let mut scanned = 0;
    let end = loop {
        if let Some(index) = buffer[scanned..].windows(4).position(|w| w == b"\r\n\r\n") {
            break scanned + index + 4;
        }
        scanned = buffer.len().saturating_sub(3);
        if buffer.len() == HEADER_BYTES {
            return Err(Error::HeadersTooLarge);
        }
        let allowed = (HEADER_BYTES - buffer.len()).min(scratch.len());
        let read = socket.read(&mut scratch[..allowed]).await?;
        if read == 0 {
            return Err(Error::ClientDisconnected);
        }
        buffer.extend_from_slice(&scratch[..read]);
    };
    let head = parse(&buffer[..end])?;
    let body = Bytes::copy_from_slice(&buffer[end..]);
    Ok(Preface {
        head,
        replay: Bytes::from(buffer),
        body,
    })
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Head, Error> {
    if bytes.len() > HEADER_BYTES {
        return Err(Error::HeadersTooLarge);
    }
    let line_end = bytes
        .windows(2)
        .position(|w| w == b"\r\n")
        .ok_or(Error::MalformedRequest)?;
    let legacy = bytes[..line_end].ends_with(b" ICE/1.0");
    let normalized;
    let input = if legacy {
        if !bytes.starts_with(b"SOURCE ") {
            return Err(Error::MalformedRequest);
        }
        let mut value = Vec::with_capacity(bytes.len() + 1);
        value.extend_from_slice(&bytes[..line_end - 7]);
        value.extend_from_slice(b"HTTP/1.0");
        value.extend_from_slice(&bytes[line_end..]);
        normalized = value;
        normalized.as_slice()
    } else {
        bytes
    };
    let mut fields = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut fields);
    match parsed.parse(input) {
        Ok(httparse::Status::Complete(_)) => {}
        Err(httparse::Error::TooManyHeaders) => return Err(Error::HeadersTooLarge),
        _ => return Err(Error::MalformedRequest),
    }
    let method = Method::from_bytes(parsed.method.ok_or(Error::MalformedRequest)?.as_bytes())
        .map_err(|_| Error::MalformedRequest)?;
    let target = parsed.path.ok_or(Error::MalformedRequest)?;
    let path = canonical_path(target)?;
    let mut headers = HeaderMap::with_capacity(parsed.headers.len());
    for field in parsed.headers {
        let name =
            HeaderName::from_bytes(field.name.as_bytes()).map_err(|_| Error::MalformedRequest)?;
        if headers.contains_key(&name)
            && [
                "content-length",
                "transfer-encoding",
                "authorization",
                "content-type",
                "expect",
                "host",
                "icy-metadata",
            ]
            .contains(&name.as_str())
        {
            return Err(Error::MalformedRequest);
        }
        headers.append(
            name,
            HeaderValue::from_bytes(field.value).map_err(|_| Error::MalformedRequest)?,
        );
    }
    if parsed.version == Some(1) && headers.get("host").is_none_or(|value| value.is_empty()) {
        return Err(Error::MalformedRequest);
    }
    let length = headers.get("content-length");
    let transfer = headers.get("transfer-encoding");
    let framing = match (length, transfer) {
        (Some(_), Some(_)) => return Err(Error::MalformedRequest),
        (Some(value), None) => {
            let text = value.to_str().map_err(|_| Error::MalformedRequest)?;
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::MalformedRequest);
            }
            Framing::Length(text.parse().map_err(|_| Error::MalformedRequest)?)
        }
        (None, Some(value)) if value.as_bytes().eq_ignore_ascii_case(b"chunked") => {
            Framing::Chunked
        }
        (None, Some(_)) => return Err(Error::MalformedRequest),
        (None, None) => Framing::Raw,
    };
    if method.as_str() == "SOURCE" && framing != Framing::Raw {
        return Err(Error::MalformedRequest);
    }
    let expect = match headers.get("expect") {
        None => false,
        Some(value) if value.as_bytes().eq_ignore_ascii_case(b"100-continue") => true,
        Some(_) => return Err(Error::ExpectationFailed),
    };
    Ok(Head {
        connection: crate::client::ConnectionInfo::default(),
        method,
        path,
        query: target
            .split_once('?')
            .map_or("", |(_, query)| query)
            .to_owned(),
        headers,
        framing,
        expect,
    })
}

pub(crate) fn canonical_path(target: &str) -> Result<String, Error> {
    if target.len() > 2048 || !target.starts_with('/') {
        return Err(Error::MalformedRequest);
    }
    let uri: Uri = target.parse().map_err(|_| Error::MalformedRequest)?;
    if uri.scheme().is_some() || uri.authority().is_some() {
        return Err(Error::MalformedRequest);
    }
    let bytes = uri.path().as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(Error::MalformedRequest);
            }
            let hi = char::from(bytes[index + 1])
                .to_digit(16)
                .ok_or(Error::MalformedRequest)?;
            let lo = char::from(bytes[index + 2])
                .to_digit(16)
                .ok_or(Error::MalformedRequest)?;
            index += 2;
            let decoded = (hi * 16 + lo) as u8;
            if !decoded.is_ascii_alphanumeric() && !b"._-~".contains(&decoded) {
                return Err(Error::MalformedRequest);
            }
            decoded
        } else {
            bytes[index]
        };
        if !byte.is_ascii_alphanumeric() && !b"/._-~".contains(&byte) {
            return Err(Error::MalformedRequest);
        }
        out.push(char::from(byte));
        index += 1;
    }
    if out
        .split('/')
        .skip(1)
        .any(|part| part == "." || part == ".." || part.is_empty())
        && out != "/"
    {
        return Err(Error::MalformedRequest);
    }
    Ok(out)
}

/// Shared configured/dynamic mount restrictions after request canonicalization.
pub(crate) fn valid_mount_path(path: &str) -> Result<bool, Error> {
    Ok(canonical_path(path)? == path
        && path != "/"
        && ![
            "/api",
            "/admin",
            "/internal",
            "/health",
            "/metrics",
            "/hls",
            "/ui",
            "/console",
        ]
        .iter()
        .any(|prefix| {
            path == *prefix
                || path
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        }))
}

#[derive(Default)]
pub(crate) struct SourceMetadata {
    pub headers: HeaderMap,
    pub media: crate::media::Media,
    pub connection: crate::client::ConnectionInfo,
}
impl SourceMetadata {
    pub(crate) fn from_headers(source: &HeaderMap) -> Result<Self, Error> {
        let mut headers = HeaderMap::new();
        let mut size = 0;
        for (input, output) in [
            ("ice-name", "icy-name"),
            ("ice-description", "icy-description"),
            ("ice-genre", "icy-genre"),
            ("ice-url", "icy-url"),
            ("ice-public", "icy-pub"),
            ("ice-audio-info", "ice-audio-info"),
        ] {
            // Encoders such as Liquidsoap send empty ice-* fields; echoing them adds nothing.
            if let Some(value) = source.get(input)
                && !value.as_bytes().trim_ascii().is_empty()
            {
                size += value.as_bytes().len();
                headers.insert(HeaderName::from_static(output), value.clone());
            }
        }
        if size > 8192 {
            return Err(Error::HeadersTooLarge);
        }
        if let Some(info) = source.get("ice-audio-info").and_then(|v| v.to_str().ok()) {
            for member in info.split(';') {
                if let Some((key, value)) = member.split_once('=')
                    && key.trim().eq_ignore_ascii_case("bitrate")
                    && let Ok(bitrate) = value.trim().parse::<u32>()
                    && bitrate > 0
                {
                    let value = HeaderValue::from_str(&bitrate.to_string())
                        .map_err(|_| Error::MalformedRequest)?;
                    headers.insert("icy-br", value);
                    break;
                }
            }
        }
        Ok(Self {
            headers,
            media: crate::media::Media::Mp3,
            connection: crate::client::ConnectionInfo::default(),
        })
    }
}

#[derive(serde::Serialize)]
pub(crate) struct StationMetadata {
    name: Option<String>,
    description: Option<String>,
    genre: Option<String>,
    url: Option<String>,
    public: Option<bool>,
    pub(crate) declared_bitrate_kbps: Option<u32>,
    declared_sample_rate_hz: Option<u32>,
    declared_channels: Option<u32>,
}
impl StationMetadata {
    /// The announced station name, unless blank.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }
}
impl SourceMetadata {
    pub(crate) fn station(&self) -> StationMetadata {
        // `HeaderValue::to_str` accepts visible ASCII only; station text is often not.
        let text = |key: &str| {
            self.headers
                .get(key)
                .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
                .map(str::to_owned)
        };
        let declared = |key: &str| {
            self.headers
                .get("ice-audio-info")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| {
                    s.split(';').find_map(|member| {
                        let (k, v) = member.split_once('=')?;
                        if k.trim().eq_ignore_ascii_case(key) {
                            v.trim().parse::<u32>().ok().filter(|n| *n > 0)
                        } else {
                            None
                        }
                    })
                })
        };
        StationMetadata {
            name: text("icy-name"),
            description: text("icy-description"),
            genre: text("icy-genre"),
            url: text("icy-url"),
            public: text("icy-pub").and_then(|s| match s.as_str() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            }),
            declared_bitrate_kbps: text("icy-br").and_then(|s| s.parse().ok()),
            declared_sample_rate_hz: declared("samplerate"),
            declared_channels: declared("channels"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_source_headers_are_not_echoed() -> Result<(), Error> {
        let mut source = HeaderMap::new();
        source.insert("ice-name", HeaderValue::from_static("Station"));
        for empty in ["ice-description", "ice-genre", "ice-audio-info"] {
            source.insert(empty, HeaderValue::from_static(" "));
        }
        let headers = SourceMetadata::from_headers(&source)?.headers;
        assert_eq!(
            headers.get("icy-name").map(|v| v.as_bytes()),
            Some(&b"Station"[..])
        );
        assert!(headers.get("icy-description").is_none());
        assert!(headers.get("icy-genre").is_none());
        assert!(headers.get("ice-audio-info").is_none());
        Ok(())
    }
    #[test]
    fn station_status_keeps_utf8_values() -> Result<(), Error> {
        let mut source = HeaderMap::new();
        for (name, value) in [
            ("ice-name", "Radio Ünïcode"),
            ("ice-description", "Today’s café mix"),
            ("ice-genre", "Électro"),
        ] {
            source.insert(
                name,
                HeaderValue::from_str(value).map_err(|_| Error::MalformedRequest)?,
            );
        }
        // Bytes that are not UTF-8 stay out of status output.
        source.insert(
            "ice-url",
            HeaderValue::from_bytes(b"caf\xe9").map_err(|_| Error::MalformedRequest)?,
        );
        let station = SourceMetadata::from_headers(&source)?.station();
        assert_eq!(station.name.as_deref(), Some("Radio Ünïcode"));
        assert_eq!(station.description.as_deref(), Some("Today’s café mix"));
        assert_eq!(station.genre.as_deref(), Some("Électro"));
        assert_eq!(station.url, None);
        Ok(())
    }
    #[test]
    fn form_queries_preserve_values_and_enforce_decoded_key_and_size_bounds() -> Result<(), Error> {
        assert!(form_query("", 4)?.is_empty());
        assert_eq!(
            form_query("title=Beyonc%C3%A9+mix&empty=&value=a=b", 4)?,
            vec![
                ("title".into(), "Beyoncé mix".into()),
                ("empty".into(), "".into()),
                ("value".into(), "a=b".into()),
            ]
        );
        for query in ["a=%", "a=%0", "a=%GG", "a=%FF", "a=1&%61=2", "a", "a=1&"] {
            assert!(form_query(query, 4).is_err(), "{query}");
        }
        let fields = (0..16)
            .map(|n| format!("k{n}=v"))
            .collect::<Vec<_>>()
            .join("&");
        assert!(form_query(&fields, 16).is_ok());
        assert!(form_query(&fields, 4).is_err());
        assert!(form_query(&(fields + "&extra=v"), 16).is_err());
        assert!(form_query(&format!("a={}", "x".repeat(2046)), 4).is_ok());
        assert!(form_query(&format!("a={}", "x".repeat(2047)), 4).is_err());
        Ok(())
    }

    #[test]
    fn paths_and_ambiguous_framing() -> Result<(), Error> {
        assert_eq!(canonical_path("/station%2emp3?cache=1")?, "/station.mp3");
        for path in [
            "/%2fetc",
            "/../secret",
            "/a//b",
            "/%00",
            "/%252e",
            "/x\\y",
            "http://x/foo",
        ] {
            assert!(canonical_path(path).is_err(), "{path}");
        }
        for fields in [
            "Content-Length: 2\r\nTransfer-Encoding: chunked",
            "Content-Length: 2\r\ncontent-length: 2",
            "Transfer-Encoding: gzip, chunked",
        ] {
            let request = format!("PUT /x HTTP/1.1\r\nHost: localhost\r\n{fields}\r\n\r\n");
            assert!(parse(request.as_bytes()).is_err());
        }
        let legacy = parse(b"SOURCE /x ICE/1.0\r\nContent-Type: audio/mpeg\r\n\r\n")?;
        assert_eq!(legacy.method.as_str(), "SOURCE");
        Ok(())
    }
    #[test]
    fn metadata_is_bounded_case_insensitive_and_defensive() -> Result<(), Error> {
        let head=parse(b"PUT /x HTTP/1.1\r\nHost: localhost\r\nContent-Type: audio/mpeg\r\nICE-NAME: Test\r\nice-audio-info: bitrate=overflow;samplerate=44100;bitrate=128\r\nIce-Unknown: harmless\r\n\r\n")?;
        let metadata = SourceMetadata::from_headers(&head.headers)?;
        assert_eq!(
            metadata.headers.get("icy-name"),
            Some(&HeaderValue::from_static("Test"))
        );
        assert_eq!(
            metadata.headers.get("icy-br"),
            Some(&HeaderValue::from_static("128"))
        );
        assert!(!metadata.headers.contains_key("icy-url"));
        Ok(())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2048))]
        #[test]
        fn arbitrary_prefaces_never_panic_and_accept_only_canonical_paths(input in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..=HEADER_BYTES + 1)) {
            if let Ok(head) = parse(&input) {
                proptest::prop_assert!(head.path.len() <= 2048);
                proptest::prop_assert_eq!(canonical_path(&head.path).ok(), Some(head.path.clone()));
                proptest::prop_assert!(head.headers.len() <= MAX_HEADERS);
                if let Ok(metadata) = SourceMetadata::from_headers(&head.headers) {
                    proptest::prop_assert!(metadata.headers.values().map(|value| value.as_bytes().len()).sum::<usize>() <= 8202);
                }
            }
        }
        #[test]
        fn percent_decoding_is_idempotent_or_rejected(path in "[a-zA-Z0-9%/._~-]{0,2049}") {
            if let Ok(canonical) = canonical_path(&path) {
                proptest::prop_assert!(!canonical.contains('%'));
                proptest::prop_assert_eq!(canonical_path(&canonical).ok(), Some(canonical.clone()));
            }
        }
        #[test]
        fn valid_requests_with_mutated_bytes_do_not_escape_bounds(index in 0usize..512, byte in proptest::prelude::any::<u8>()) {
            let mut input = b"PUT /station.mp3 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic c291cmNlOjAxMjM0NTY3ODlhYmNkZWY=\r\nContent-Type: audio/mpeg\r\nIce-Audio-Info: bitrate=128;samplerate=44100\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n".to_vec();
            let position = index % input.len();
            input[position] = byte;
            if let Ok(head) = parse(&input) {
                proptest::prop_assert!(head.path.len() <= 2048);
                let _ = SourceMetadata::from_headers(&head.headers);
            }
        }
    }
}
