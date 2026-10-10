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
    pub(crate) fn parse(query: &str) -> Result<Self, Error> {
        let fields = crate::protocol::form_query(query, 16)?;
        let get = |key: &str| {
            fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        if get("mode") != Some("updinfo")
            || get("charset").is_some_and(|v| !v.eq_ignore_ascii_case("UTF-8"))
        {
            return Err(Error::MalformedRequest);
        }
        let mount = get("mount").ok_or(Error::MalformedRequest)?;
        if canonical_path(mount)? != mount || mount.contains('?') {
            return Err(Error::MalformedRequest);
        }
        let title = if let Some(song) = get("song") {
            song.to_owned()
        } else {
            match (get("artist"), get("title")) {
                (Some(artist), Some(title)) if !artist.is_empty() => format!("{artist} - {title}"),
                (_, Some(title)) => title.to_owned(),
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
        let update =
            Update::parse("mount=%2Fstation.mp3&mode=updinfo&song=Beyonc%C3%A9%27s+%5C+Mix")?;
        assert_eq!(update.block, block("Beyoncé's \\ Mix")?);
        let prefix = "mount=%2Fx&mode=updinfo&";
        for suffix in [
            "song=%ZZ",
            "song=%FF",
            "song=%00",
            "song=a%3Bb",
            "song=first&song=second",
            "song=x&charset=latin1",
        ] {
            assert!(Update::parse(&format!("{prefix}{suffix}")).is_err());
        }
        assert_eq!(
            Update::parse(&format!("{prefix}song=&artist=A&title=B"))?.block,
            empty_block()
        );
        assert_eq!(
            Update::parse(&format!("{prefix}artist=A&title=B"))?.block,
            block("A - B")?
        );
        Ok(())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2048))]
        #[test]
        fn query_never_panics_or_exceeds_wire_ceiling(query in ".{0,2200}") {
            if let Ok(update) = Update::parse(&query) {
                proptest::prop_assert!(update.block.len() <= MAX_BLOCK);
                proptest::prop_assert_eq!(update.block.len(), 1 + usize::from(update.block[0]) * 16);
            }
        }
    }
}
