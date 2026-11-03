//! Metadata character sets (Icecast `<charset>`). Titles are always UTF-8 on the wire.
use encoding_rs::Encoding;

/// Resolve a charset label such as `ISO-8859-1` or `windows-1252`. Only ASCII-compatible
/// encodings are accepted, because ICY framing (`StreamTitle='...';`) is ASCII.
pub(crate) fn lookup(label: &str) -> Option<&'static Encoding> {
    Encoding::for_label(label.trim().as_bytes()).filter(|e| e.is_ascii_compatible())
}

/// Strict decode: malformed input is rejected rather than replaced.
pub(crate) fn decode(encoding: &'static Encoding, bytes: &[u8]) -> Option<String> {
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(|text| text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latin1_decodes_and_unsafe_encodings_are_refused() {
        let latin1 = lookup("ISO8859-1").or_else(|| lookup("ISO-8859-1"));
        assert_eq!(
            latin1.and_then(|e| decode(e, b"Beyonc\xe9")),
            Some("Beyoncé".into())
        );
        assert!(lookup("UTF-16LE").is_none());
        assert!(lookup("no-such-charset").is_none());
        assert!(decode(encoding_rs::UTF_8, b"\xff").is_none());
    }
}
