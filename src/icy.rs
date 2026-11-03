//! Narrow, bounded ICY title and Icecast metadata-query handling.
use crate::{error::Error, protocol::canonical_path};
use bytes::Bytes;

pub(crate) const INTERVAL: usize = 16_000;
pub(crate) const MAX_TITLE: usize = 1024;
pub(crate) const MAX_BLOCK: usize = 1 + (MAX_TITLE + 15).div_ceil(16) * 16;

pub(crate) struct Update {
    pub mount: String,
    pub block: Bytes,
}

pub(crate) fn block(title: &str) -> Result<Bytes, Error> {
    if title.len() > MAX_TITLE || title.chars().any(|c| c.is_control() || c == ';') {
        return Err(Error::MalformedRequest);
    }
    let length = (title.len() + 15).div_ceil(16) * 16;
    let mut bytes = vec![0; 1 + length];
    bytes[0] = (length / 16) as u8;
    bytes[1..14].copy_from_slice(b"StreamTitle='");
    bytes[14..14 + title.len()].copy_from_slice(title.as_bytes());
    bytes[14 + title.len()..16 + title.len()].copy_from_slice(b"';");
    Ok(Bytes::from(bytes))
}

pub(crate) fn empty_block() -> Bytes {
    Bytes::from_static(b"\x01StreamTitle='';\0")
}

impl Update {
    /// `default_charset` names the charset configured for a mount; a `charset=` query
    /// field overrides it. With neither, text must be UTF-8.
    pub(crate) fn parse(
        query: &str,
        default_charset: impl Fn(&str) -> Option<&'static encoding_rs::Encoding>,
    ) -> Result<Self, Error> {
        let fields = crate::protocol::form_query_bytes(query, 16)?;
        let raw = |key: &str| {
            fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_slice())
        };
        let ascii = |key: &str| {
            raw(key)
                .map(|value| std::str::from_utf8(value).map_err(|_| Error::MalformedRequest))
                .transpose()
        };
        if ascii("mode")? != Some("updinfo") {
            return Err(Error::MalformedRequest);
        }
        let mount = ascii("mount")?.ok_or(Error::MalformedRequest)?;
        if canonical_path(mount)? != mount || mount.contains('?') {
            return Err(Error::MalformedRequest);
        }
        let encoding = match ascii("charset")? {
            Some(label) => crate::charset::lookup(label).ok_or(Error::MalformedRequest)?,
            None => default_charset(mount).unwrap_or(encoding_rs::UTF_8),
        };
        let text = |key: &str| {
            raw(key)
                .map(|value| crate::charset::decode(encoding, value).ok_or(Error::MalformedRequest))
                .transpose()
        };
        let title = if let Some(song) = text("song")? {
            song
        } else {
            match (text("artist")?, text("title")?) {
                (Some(artist), Some(title)) if !artist.is_empty() => format!("{artist} - {title}"),
                (_, Some(title)) => title,
                _ => return Err(Error::MalformedRequest),
            }
        };
        Ok(Self {
            mount: mount.to_owned(),
            block: block(&title)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_query_and_wire_bounds() -> Result<(), Error> {
        assert_eq!(block("")?, empty_block());
        assert_eq!(block(&"x".repeat(MAX_TITLE))?.len(), MAX_BLOCK);
        assert!(block(&"x".repeat(MAX_TITLE + 1)).is_err());
        let update = Update::parse(
            "mount=%2Fstation.mp3&mode=updinfo&song=Beyonc%C3%A9%27s+%5C+Mix",
            |_| None,
        )?;
        assert_eq!(update.block, block("Beyoncé's \\ Mix")?);
        let prefix = "mount=%2Fx&mode=updinfo&";
        for suffix in [
            "song=%ZZ",
            "song=%FF",
            "song=%00",
            "song=a%3Bb",
            "song=first&song=second",
            "song=x&charset=no-such-charset",
            "song=x&charset=utf-16le",
        ] {
            assert!(Update::parse(&format!("{prefix}{suffix}"), |_| None).is_err());
        }
        // A legacy charset, named per request or defaulted per mount, becomes UTF-8.
        let latin1 = crate::charset::lookup("ISO-8859-1");
        assert_eq!(
            Update::parse(
                &format!("{prefix}song=Beyonc%E9&charset=ISO-8859-1"),
                |_| None
            )?
            .block,
            block("Beyoncé")?
        );
        assert_eq!(
            Update::parse(&format!("{prefix}song=Beyonc%E9"), |_| latin1)?.block,
            block("Beyoncé")?
        );
        assert!(Update::parse(&format!("{prefix}song=Beyonc%E9"), |_| None).is_err());
        assert_eq!(
            Update::parse(&format!("{prefix}song=&artist=A&title=B"), |_| None)?.block,
            empty_block()
        );
        assert_eq!(
            Update::parse(&format!("{prefix}artist=A&title=B"), |_| None)?.block,
            block("A - B")?
        );
        Ok(())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2048))]
        #[test]
        fn query_never_panics_or_exceeds_wire_ceiling(query in ".{0,2200}") {
            if let Ok(update) = Update::parse(&query, |_| None) {
                proptest::prop_assert!(update.block.len() <= MAX_BLOCK);
                proptest::prop_assert_eq!(update.block.len(), 1 + usize::from(update.block[0]) * 16);
            }
        }
    }
}
