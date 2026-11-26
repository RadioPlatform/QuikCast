//! The remote ICY interval and payload size are independent of local ICY output.
use crate::{error::Error, icy, media::Media, protocol::SourceMetadata};
use http::HeaderMap;

pub(crate) const MAX_INTERVAL: usize = 16 * 1024 * 1024;
const MAX_REMOTE_BLOCK: usize = 255 * 16;

pub(crate) fn response_metadata(
    headers: &HeaderMap,
) -> Result<(SourceMetadata, Option<usize>), Error> {
    for name in [
        "content-type",
        "content-length",
        "transfer-encoding",
        "content-encoding",
        "icy-metaint",
    ] {
        if headers.get_all(name).iter().count() > 1 {
            return Err(Error::MalformedRequest);
        }
    }
    if headers.contains_key("content-length") && headers.contains_key("transfer-encoding") {
        return Err(Error::MalformedRequest);
    }
    if headers
        .get("transfer-encoding")
        .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"chunked"))
        || headers
            .get("content-encoding")
            .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(Error::MalformedRequest);
    }
    let media = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(Media::parse)
        .ok_or(Error::UnsupportedMedia)?;
    let mut station = HeaderMap::new();
    let mut total = 0;
    for name in [
        "icy-name",
        "icy-description",
        "icy-genre",
        "icy-url",
        "icy-pub",
        "icy-br",
    ] {
        if headers.get_all(name).iter().count() != 1 {
            continue;
        }
        if let Some(value) = headers.get(name) {
            let Ok(text) = value.to_str() else {
                continue;
            };
            if text.chars().any(char::is_control) {
                continue;
            }
            if name == "icy-br" && text.parse::<u32>().ok().is_none_or(|n| n == 0) {
                continue;
            }
            if name == "icy-pub" && !matches!(text, "0" | "1") {
                continue;
            }
            total += value.as_bytes().len();
            if total > 8192 {
                continue;
            }
            station.insert(name, value.clone());
        }
    }
    let interval = match headers.get("icy-metaint") {
        None => None,
        Some(value) => {
            let n = value
                .to_str()
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=MAX_INTERVAL).contains(n))
                .ok_or(Error::MalformedRequest)?;
            // Ogg and native FLAC carry their own metadata and never interleave ICY blocks.
            if media.is_ogg() || media == Media::Flac {
                return Err(Error::MalformedRequest);
            }
            Some(n)
        }
    };
    Ok((
        SourceMetadata {
            headers: station,
            media,
            connection: Default::default(),
        },
        interval,
    ))
}

pub(crate) struct Demux {
    interval: Option<usize>,
    audio_remaining: usize,
    metadata_remaining: usize,
    block: Vec<u8>,
    need_length: bool,
    encoding: &'static encoding_rs::Encoding,
}
pub(crate) enum Part<'a> {
    Audio(&'a [u8]),
    Title(bytes::Bytes),
    RejectedMetadata,
}
impl Demux {
    pub(crate) fn new(interval: Option<usize>, encoding: &'static encoding_rs::Encoding) -> Self {
        Self {
            interval,
            audio_remaining: interval.unwrap_or(usize::MAX),
            metadata_remaining: 0,
            block: Vec::with_capacity(MAX_REMOTE_BLOCK),
            need_length: false,
            encoding,
        }
    }
    pub(crate) fn feed(
        &mut self,
        mut data: &[u8],
        mut emit: impl FnMut(Part<'_>) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        let mut audio = 0;
        while !data.is_empty() {
            if self.metadata_remaining != 0 {
                let n = self.metadata_remaining.min(data.len());
                self.block.extend_from_slice(&data[..n]);
                self.metadata_remaining -= n;
                data = &data[n..];
                if self.metadata_remaining == 0 {
                    match parse_title(&self.block, self.encoding) {
                        Ok(Some(title)) => emit(Part::Title(title))?,
                        Ok(None) => {}
                        Err(()) => emit(Part::RejectedMetadata)?,
                    }
                    self.block.clear();
                    self.audio_remaining = self.interval.unwrap_or(usize::MAX);
                }
            } else if self.need_length {
                self.metadata_remaining = usize::from(data[0]) * 16;
                data = &data[1..];
                self.need_length = false;
                if self.metadata_remaining == 0 {
                    self.audio_remaining = self.interval.unwrap_or(usize::MAX);
                }
            } else {
                let n = self.audio_remaining.min(data.len());
                emit(Part::Audio(&data[..n]))?;
                audio += n;
                data = &data[n..];
                if self.interval.is_some() {
                    self.audio_remaining -= n;
                    self.need_length = self.audio_remaining == 0;
                }
            }
        }
        Ok(audio)
    }
    pub(crate) fn finish(&self) -> Result<(), Error> {
        if self.need_length || self.metadata_remaining != 0 {
            Err(Error::MalformedRequest)
        } else {
            Ok(())
        }
    }
}
fn parse_title(
    block: &[u8],
    encoding: &'static encoding_rs::Encoding,
) -> Result<Option<bytes::Bytes>, ()> {
    let end = block.iter().position(|b| *b == 0).unwrap_or(block.len());
    if block[end..].iter().any(|b| *b != 0) {
        return Err(());
    }
    let decoded = crate::charset::decode(encoding, &block[..end]).ok_or(())?;
    let mut text = decoded.as_str();
    let mut title = None;
    let mut first = true;
    // As in icecast-kh, a value ends at its first `';`, so `StreamTitle='a';b';` is
    // titled "a". What follows a field and is not itself a `key='` field (the rest of a
    // value that held `';`) is skipped up to its next `';`, or to the end. Only the first
    // field must be well formed.
    while !text.trim().is_empty() {
        text = text.trim_start();
        let field = text
            .split_once("='")
            .filter(|(key, _)| is_key(key))
            .and_then(|(key, rest)| Some((key, rest.split_once("';")?)));
        let Some((key, (value, rest))) = field else {
            if first {
                return Err(());
            }
            text = text.split_once("';").map_or("", |(_, rest)| rest);
            continue;
        };
        first = false;
        if key == "StreamTitle" {
            if title.is_some() {
                return Err(());
            }
            title = Some(if value.is_empty() {
                icy::empty_block()
            } else {
                icy::block(value).map_err(|_| ())?
            });
        }
        text = rest;
    }
    Ok(title)
}
fn is_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    #[test]
    fn split_reads_preserve_audio_skip_bad_text_and_clear() -> Result<(), Error> {
        let mut wire = Vec::new();
        for block in [
            b"StreamTitle='Track';".as_slice(),
            b"StreamTitle='bad\ttitle';".as_slice(),
            b"StreamTitle='Aso; Khadisma - Little Windy';".as_slice(),
            b"StreamTitle='';".as_slice(),
            b"".as_slice(),
        ] {
            wire.extend_from_slice(b"abc");
            let size = block.len().div_ceil(16) * 16;
            wire.push((size / 16) as u8);
            wire.extend_from_slice(block);
            wire.resize(wire.len() + size - block.len(), 0);
        }
        for width in 1..=wire.len() {
            let mut demux = Demux::new(Some(3), encoding_rs::UTF_8);
            let mut audio = Vec::new();
            let mut titles = Vec::new();
            let mut rejected = 0;
            for data in wire.chunks(width) {
                demux.feed(data, |part| {
                    match part {
                        Part::Audio(b) => audio.extend_from_slice(b),
                        Part::Title(t) => titles.push(t),
                        Part::RejectedMetadata => rejected += 1,
                    };
                    Ok(())
                })?;
            }
            demux.finish()?;
            assert_eq!(audio, b"abcabcabcabcabc");
            // A relayed ";" is kept and served unchanged.
            assert_eq!(
                titles,
                vec![
                    icy::block("Track")?,
                    icy::block("Aso; Khadisma - Little Windy")?,
                    icy::empty_block()
                ]
            );
            assert_eq!(rejected, 1);
        }
        Ok(())
    }
    #[test]
    fn legacy_charset_titles_are_converted_and_utf8_stays_strict() -> Result<(), Error> {
        let latin1 = crate::charset::lookup("ISO-8859-1").ok_or(Error::StateUnavailable)?;
        let block = b"StreamTitle='Beyonc\xe9';\0";
        assert_eq!(parse_title(block, latin1), Ok(Some(icy::block("Beyoncé")?)));
        assert!(parse_title(block, encoding_rs::UTF_8).is_err());
        Ok(())
    }
    #[test]
    fn truncation_and_ambiguous_titles_fail_without_injection() -> Result<(), Error> {
        let mut demux = Demux::new(Some(1), encoding_rs::UTF_8);
        demux.feed(b"x\x01short", |_| Ok(()))?;
        assert!(demux.finish().is_err());
        for b in [
            b"StreamTitle='a';StreamTitle='b';".as_slice(),
            b"StreamTitle='a\n';".as_slice(),
            b"StreamTitle='\xff';".as_slice(),
            b"StreamTitle='a';\0x".as_slice(),
        ] {
            assert!(parse_title(b, encoding_rs::UTF_8).is_err());
        }
        assert_eq!(
            parse_title(b"StreamUrl='https://station.test';", encoding_rs::UTF_8),
            Ok(None)
        );
        Ok(())
    }
    #[test]
    fn relayed_title_ends_at_the_first_quote_semicolon() -> Result<(), Error> {
        // As in icecast-kh: the title ends at its first `';` and the block is kept.
        let utf8 = encoding_rs::UTF_8;
        for (wire, title) in [
            (b"StreamTitle='a';b';".as_slice(), "a"),
            (b"StreamTitle='a';b';\0\0\0", "a"),
            (b"StreamTitle='a';b", "a"),
            (b"StreamTitle='a';\nb';", "a"),
            (b"StreamTitle='a';x y='b';", "a"),
            (b"StreamTitle='a';StreamUrl='x", "a"),
            (b"StreamTitle='It';s Mine';StreamUrl='x';", "It"),
            (b"StreamUrl='x';StreamTitle='a';b';c';", "a"),
            (
                b"StreamTitle='a';b';  StreamUrl='https://s.test/?a=1';",
                "a",
            ),
            (
                b"StreamTitle='Aso; Khadisma - Little Windy';",
                "Aso; Khadisma - Little Windy",
            ),
            (b"StreamTitle='';StreamUrl='x';", ""),
        ] {
            let expected = if title.is_empty() {
                icy::empty_block()
            } else {
                icy::block(title)?
            };
            assert_eq!(parse_title(wire, utf8), Ok(Some(expected)), "{wire:?}");
        }
        for wire in [
            b"StreamUrl='a';b';".as_slice(),
            b"StreamUrl='x';StreamTitle='a",
        ] {
            assert_eq!(parse_title(wire, utf8), Ok(None), "{wire:?}");
        }
        // Still rejected: a malformed first field, a duplicate title, control text.
        for wire in [
            b"StreamTitle='a'".as_slice(),
            b"Stream Title='a';",
            b"StreamTitle='a';StreamTitle='b';",
            b"StreamTitle='a';b';StreamTitle='c';",
            b"StreamTitle='a\tb';",
        ] {
            assert_eq!(parse_title(wire, utf8), Err(()), "{wire:?}");
        }
        Ok(())
    }
    #[test]
    fn validates_remote_interval_and_media_contract() -> Result<(), Error> {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", HeaderValue::from_static("audio/mpeg"));
        headers.insert("icy-name", HeaderValue::from_static("Station"));
        headers.insert("icy-metaint", HeaderValue::from_static("8192"));
        let (meta, interval) = response_metadata(&headers)?;
        assert_eq!(interval, Some(8192));
        assert_eq!(meta.headers["icy-name"], "Station");
        headers.insert("icy-metaint", HeaderValue::from_static("0"));
        assert!(response_metadata(&headers).is_err());
        headers.remove("icy-metaint");
        headers.insert(
            "content-type",
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        assert!(response_metadata(&headers).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(512))]
        #[test]
        fn arbitrary_remote_icy_is_bounded(data in proptest::collection::vec(proptest::prelude::any::<u8>(),0..8192), interval in 1usize..1024) {
            let mut demux=Demux::new(Some(interval), encoding_rs::UTF_8);
            for chunk in data.chunks(17) {
                demux.feed(chunk,|part| {if let Part::Title(title)=part {assert!(title.len()<=icy::MAX_BLOCK);}Ok(())}).map_err(|e|proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                proptest::prop_assert!(demux.block.len()<=MAX_REMOTE_BLOCK);
                proptest::prop_assert!(demux.metadata_remaining<=MAX_REMOTE_BLOCK);
            }
        }
    }
}
