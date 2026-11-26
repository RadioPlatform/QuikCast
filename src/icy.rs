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

/// Every title, from a metadata request or a relayed upstream, is framed here.
///
/// As in icecast-kh, the title goes out verbatim, `;` included (AzuraCast joins several
/// artists with "; "). The one exception is `';`, which readers take as the end of
/// the field: its `;` is served as `,`, so `Bustin'; Someone - Song` stays whole as
/// `Bustin', Someone - Song`. Both are one byte, and UTF-8 never uses 0x3B inside a
/// multi-byte character, so the text stays valid, its length is unchanged, and
/// `MAX_TITLE` bounds the served title exactly. The first `';` in the block is
/// therefore always the terminator, even when the title ends with `'`.
pub(crate) fn block(title: &str) -> Result<Bytes, Error> {
    if title.len() > MAX_TITLE || title.chars().any(char::is_control) {
        return Err(Error::MalformedRequest);
    }
    let length = (title.len() + 15).div_ceil(16) * 16;
    let mut bytes = vec![0; 1 + length];
    bytes[0] = (length / 16) as u8;
    bytes[1..14].copy_from_slice(b"StreamTitle='");
    let mut previous = 0;
    for (slot, byte) in bytes[14..14 + title.len()].iter_mut().zip(title.bytes()) {
        *slot = if byte == b';' && previous == b'\'' {
            b','
        } else {
            byte
        };
        previous = byte;
    }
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
            "song=a%0Ab",
            "song=a%7Fb",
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
    fn served(update: &Update) -> &[u8] {
        let text = &update.block[1..];
        &text[..text.iter().position(|b| *b == 0).unwrap_or(text.len())]
    }
    #[test]
    fn semicolons_in_titles_are_served_verbatim() -> Result<(), Error> {
        // AzuraCast joins several artists with "; ". These three titles were rejected.
        let prefix = "mount=%2Flofi&mode=updinfo&";
        for (raw, encoded, artist, title) in [
            (
                "Aso; Khadisma - Little Windy",
                "Aso%3B+Khadisma+-+Little+Windy",
                "Aso%3B+Khadisma",
                "Little+Windy",
            ),
            (
                "M e a d o w; Drxnk; Satyr - Leaves",
                "M+e+a+d+o+w%3B+Drxnk%3B+Satyr+-+Leaves",
                "M+e+a+d+o+w%3B+Drxnk%3B+Satyr",
                "Leaves",
            ),
            (
                "Odd Panda; Hikari - Idyllic Delight",
                "Odd+Panda%3B+Hikari+-+Idyllic+Delight",
                "Odd+Panda%3B+Hikari",
                "Idyllic+Delight",
            ),
        ] {
            let wire = format!("StreamTitle='{raw}';");
            // A raw, unencoded ";" stays inside the value; it is not a field separator.
            let unencoded = raw.replace(' ', "+");
            for query in [
                format!("{prefix}song={unencoded}"),
                format!("{prefix}song={encoded}"),
                format!("{prefix}artist={artist}&title={title}"),
                format!(
                    "{prefix}artist={}&title={title}",
                    artist.replace("%3B", ";")
                ),
            ] {
                let update = Update::parse(&query, |_| None)?;
                assert_eq!(update.mount, "/lofi");
                assert_eq!(served(&update), wire.as_bytes(), "{query}");
            }
        }
        let update = Update::parse(&format!("{prefix}song=;a;;b;&x=1"), |_| None)?;
        assert_eq!(served(&update), b"StreamTitle=';a;;b;';");
        assert_eq!(block(&";".repeat(MAX_TITLE))?.len(), MAX_BLOCK);
        assert!(block(&";".repeat(MAX_TITLE + 1)).is_err());
        assert!(block("a;\nb").is_err());
        Ok(())
    }
    #[test]
    fn quote_semicolon_in_a_request_title_cannot_end_the_field() -> Result<(), Error> {
        // Only the ";" of "';" changes; the update is accepted and the rest is kept.
        let prefix = "mount=%2Flofi&mode=updinfo&";
        for (query, wire) in [
            (
                "song=Bustin%27%3B+Someone+-+Song",
                b"StreamTitle='Bustin', Someone - Song';".as_slice(),
            ),
            (
                "song=Bustin';+Someone+-+Song",
                b"StreamTitle='Bustin', Someone - Song';",
            ),
            (
                "artist=Kids'&title=';StreamUrl='https://x.test/'",
                b"StreamTitle='Kids' - ',StreamUrl='https://x.test/'';",
            ),
            ("song=a';;b''';c", b"StreamTitle='a',;b''',c';"),
            ("song=a';", b"StreamTitle='a',';"),
            ("song=Rockin'", b"StreamTitle='Rockin'';"),
            ("song='", b"StreamTitle=''';"),
        ] {
            let update = Update::parse(&format!("{prefix}{query}"), |_| None)?;
            assert_eq!(served(&update), wire, "{query}");
        }
        // A 1024-byte title of "';" pairs still fits: the change keeps the length.
        let long = "';".repeat(MAX_TITLE / 2);
        assert_eq!(block(&long)?.len(), MAX_BLOCK);
        assert_eq!(block(&long)?, block(&"',".repeat(MAX_TITLE / 2))?);
        assert!(block(&format!("{long}x")).is_err());
        Ok(())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2048))]
        #[test]
        fn query_never_panics_or_exceeds_wire_ceiling(query in ".{0,2200}") {
            if let Ok(update) = Update::parse(&query, |_| None) {
                proptest::prop_assert!(update.block.len() <= MAX_BLOCK);
                proptest::prop_assert_eq!(update.block.len(), 1 + usize::from(update.block[0]) * 16);
                // The first "';" after the opening quote is the one that ends the field.
                let text = &update.block[14..];
                let used = text.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
                let first = text.windows(2).position(|w| w == b"';");
                proptest::prop_assert_eq!(first, Some(used - 2));
            }
        }
    }
}
