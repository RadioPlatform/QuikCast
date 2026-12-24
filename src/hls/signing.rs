//! Adds a listener's signed query to the addresses inside playlists and manifests.
//!
//! Only the response bytes change, never the shared publication or the file on disk.
//! Playlists and manifests may come from a directory written by another program, so
//! the signature is never added to an address that could leave this server.

use super::dash::escape;
use crate::error::Error;

/// Most XML nodes a manifest may hold; real MPDs stay far below this.
const MAX_XML_NODES: u32 = 100_000;

/// Whether a player would resolve `uri` against the playlist's own server. A scheme
/// (`https:`, `data:`) or an authority (`//host`) can point anywhere.
fn same_server(uri: &str) -> bool {
    // Players drop some control characters before parsing, which could hide either form.
    if uri.chars().any(char::is_control) {
        return false;
    }
    let mut start = uri.chars();
    if matches!(
        (start.next(), start.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    ) {
        return false;
    }
    let first_segment = uri.split(['/', '?', '#']).next().unwrap_or("");
    !first_segment.contains(':')
}

/// `uri` with the signed query added, or `None` when it must not carry the signature.
/// Other query parameters are kept; stale `expires` and `sig` are replaced, since a
/// duplicate is refused.
fn sign(uri: &str, query: &str) -> Option<String> {
    let uri = uri.trim_matches(' ');
    if uri.is_empty() || !same_server(uri) {
        return None;
    }
    let (uri, fragment) = uri.split_at(uri.find('#').unwrap_or(uri.len()));
    let (path, existing) = uri.split_once('?').unwrap_or((uri, ""));
    let mut signed = format!("{path}?");
    for field in existing.split('&') {
        let name = field.split_once('=').map_or(field, |(name, _)| name);
        if !field.is_empty() && !matches!(name, "expires" | "sig") {
            signed.push_str(field);
            signed.push('&');
        }
    }
    signed.push_str(query);
    signed.push_str(fragment);
    Some(signed)
}

/// Sign every `URI="…"` attribute of one tag line.
fn sign_attributes(mut line: &str, query: &str, out: &mut String) -> Result<(), Error> {
    while let Some((before, rest)) = line.split_once("URI=\"") {
        let (uri, after) = rest.split_once('"').ok_or(Error::StateUnavailable)?;
        out.push_str(before);
        out.push_str("URI=\"");
        out.push_str(sign(uri, query).as_deref().unwrap_or(uri));
        out.push('"');
        line = after;
    }
    out.push_str(line);
    Ok(())
}

/// Sign the object lines and `URI` attributes of an HLS playlist. Line endings are
/// kept as written, and addresses on other servers are left alone.
pub(super) fn playlist(
    bytes: &[u8],
    query: &str,
    limit: usize,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::StateUnavailable)?;
    let mut rewritten = String::new();
    // A byte order mark is not part of the first line.
    let text = match text.strip_prefix('\u{feff}') {
        Some(rest) => {
            output.extend_from_slice("\u{feff}".as_bytes());
            rest
        }
        None => text,
    };
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let ending = &line[body.len()..];
        rewritten.clear();
        if body.starts_with('#') {
            sign_attributes(body, query, &mut rewritten)?;
        } else {
            rewritten.push_str(sign(body, query).as_deref().unwrap_or(body));
        }
        rewritten.push_str(ending);
        if output.len() + rewritten.len() > limit {
            return Err(Error::BodyTooLarge);
        }
        output.extend_from_slice(rewritten.as_bytes());
    }
    Ok(())
}

/// Sign the segment addresses of an MPD written by another program. Everything else
/// is copied byte for byte.
///
/// Only `SegmentTemplate` and `SegmentList` addressing is understood. Any layout
/// that would leave a request unsigned, or send the signature to another server,
/// is refused with the reason.
pub(super) fn manifest(
    bytes: &[u8],
    query: &str,
    limit: usize,
    output: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not UTF-8")?;
    let options = roxmltree::ParsingOptions {
        nodes_limit: MAX_XML_NODES,
        ..Default::default()
    };
    // DTDs stay disallowed, so there are no custom entities to expand.
    let document =
        roxmltree::Document::parse_with_options(text, options).map_err(|_| "not readable XML")?;
    if document.root_element().tag_name().name() != "MPD" {
        return Err("not an MPD");
    }
    let mut edits = Vec::new();
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        if node
            .attributes()
            .any(|a| a.namespace() == Some("http://www.w3.org/1999/xlink"))
        {
            return Err("remote element (xlink)");
        }
        let addresses: &[&str] = match node.tag_name().name() {
            "Location" | "PatchLocation" => return Err("manifest moves elsewhere"),
            // A relative folder is safe: the signed addresses below it resolve inside it.
            "BaseURL" => {
                // A comment splits the text in two, and `text()` returns only the first part.
                if node.children().any(|child| !child.is_text()) {
                    return Err("BaseURL is not plain text");
                }
                let base: String = node.children().filter_map(|child| child.text()).collect();
                let base = base.trim();
                if !(base.ends_with('/') && same_server(base) && !base.contains(['?', '#'])) {
                    return Err("BaseURL is not a relative folder");
                }
                &[]
            }
            "Representation" => {
                if !node.ancestors().any(|level| addresses_segments(&level)) {
                    return Err("Representation without SegmentTemplate or SegmentList");
                }
                &[]
            }
            "SegmentTemplate" => &["media", "initialization", "index", "bitstreamSwitching"],
            "SegmentURL" => {
                if node.attribute("media").is_none() {
                    return Err("SegmentURL without media");
                }
                &["media", "index"]
            }
            "Initialization" | "RepresentationIndex" | "BitstreamSwitching" => {
                if node.attribute("sourceURL").is_none() {
                    return Err("byte range without sourceURL");
                }
                &["sourceURL"]
            }
            _ => &[],
        };
        for attribute in node.attributes() {
            if attribute.namespace().is_none() && addresses.contains(&attribute.name()) {
                let signed =
                    sign(attribute.value(), query).ok_or("address points to another server")?;
                let mut escaped = String::new();
                escape(&signed, &mut escaped);
                edits.push((attribute.range_value(), escaped));
            }
        }
    }
    // Attributes are visited in document order, so the ranges only move forward.
    let mut copied = 0;
    for (range, value) in &edits {
        append(output, &bytes[copied..range.start], limit)?;
        append(output, value.as_bytes(), limit)?;
        copied = range.end;
    }
    append(output, &bytes[copied..], limit)
}

/// Copy into the pre-charged buffer without ever growing past it.
fn append(output: &mut Vec<u8>, part: &[u8], limit: usize) -> Result<(), &'static str> {
    if output.len() + part.len() > limit {
        return Err("manifest too large");
    }
    output.extend_from_slice(part);
    Ok(())
}

/// Whether this level of the MPD says where its segments are.
fn addresses_segments(level: &roxmltree::Node<'_, '_>) -> bool {
    level.children().any(|child| match child.tag_name().name() {
        "SegmentTemplate" => child.attribute("media").is_some(),
        "SegmentList" => child
            .children()
            .any(|entry| entry.tag_name().name() == "SegmentURL"),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUERY: &str = "expires=1&sig=a";
    const LIMIT: usize = 64 * 1024;

    fn hls(input: &str) -> Result<String, Box<dyn std::error::Error>> {
        let mut out = Vec::new();
        playlist(input.as_bytes(), QUERY, LIMIT, &mut out)?;
        Ok(String::from_utf8(out)?)
    }
    fn dash(input: &str) -> Result<String, Box<dyn std::error::Error>> {
        let mut out = Vec::new();
        manifest(input.as_bytes(), QUERY, LIMIT, &mut out)?;
        Ok(String::from_utf8(out)?)
    }
    fn mpd(body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?>\n<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\"><Period>{body}</Period></MPD>\n"
        )
    }

    #[test]
    fn playlist_line_endings_blank_lines_and_marks_are_kept()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            hls("\u{feff}#EXTM3U\r\n\r\n#EXTINF:2,\r\na.ts\r\n  \nb.ts")?,
            "\u{feff}#EXTM3U\r\n\r\n#EXTINF:2,\r\na.ts?expires=1&sig=a\r\n  \nb.ts?expires=1&sig=a"
        );
        Ok(())
    }

    #[test]
    fn existing_queries_and_fragments_are_merged() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            hls("a.ts?v=2\nb.ts?expires=9&sig=old&v=3#t\n/hls/radio/c.ts?\n")?,
            "a.ts?v=2&expires=1&sig=a\nb.ts?v=3&expires=1&sig=a#t\n/hls/radio/c.ts?expires=1&sig=a\n"
        );
        Ok(())
    }

    #[test]
    fn tag_attributes_are_signed_and_other_servers_are_not()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            hls("#EXT-X-MAP:URI=\"init.mp4\",X-URI=\"b.ts\"\n# URI in a comment\n")?,
            "#EXT-X-MAP:URI=\"init.mp4?expires=1&sig=a\",X-URI=\"b.ts?expires=1&sig=a\"\n# URI in a comment\n"
        );
        for line in [
            "https://cdn.example/a.ts\n",
            "//cdn.example/a.ts\n",
            "\\\\cdn.example\\a.ts\n",
            "/\t/cdn.example/a.ts\n",
            "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://key\"\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"data:text/plain;base64,AA==\"\n",
        ] {
            assert_eq!(hls(line)?, line);
        }
        assert!(hls("#EXT-X-MAP:URI=\"open\n").is_err());
        assert!(playlist(b"a.ts\n", QUERY, 4, &mut Vec::new()).is_err());
        Ok(())
    }

    #[test]
    fn segment_templates_and_lists_are_signed() -> Result<(), Box<dyn std::error::Error>> {
        let input = mpd(
            "<AdaptationSet><Representation id=\"0\"><SegmentTemplate timescale=\"1\" initialization=\"init-$RepresentationID$.m4s\" media='chunk-$Number%05d$.m4s?v=1&amp;x=2'/></Representation></AdaptationSet>\
             <AdaptationSet><BaseURL>sub/</BaseURL><Representation><SegmentList><Initialization sourceURL=\"i.mp4\"/><SegmentURL media=\"1.m4s\"/></SegmentList></Representation></AdaptationSet>",
        );
        let expected = input
            .replace(
                "init-$RepresentationID$.m4s",
                "init-$RepresentationID$.m4s?expires=1&amp;sig=a",
            )
            .replace("x=2'", "x=2&amp;expires=1&amp;sig=a'")
            .replace("i.mp4", "i.mp4?expires=1&amp;sig=a")
            .replace("1.m4s", "1.m4s?expires=1&amp;sig=a");
        assert_eq!(dash(&input)?, expected);
        Ok(())
    }

    #[test]
    fn layouts_that_would_break_or_leak_are_refused() {
        let template = "<SegmentTemplate media=\"a-$Number$.m4s\"/>";
        for body in [
            "<Representation/>".to_owned(),
            "<Representation><BaseURL>a.mp4</BaseURL><SegmentBase indexRange=\"0-9\"/></Representation>".to_owned(),
            format!("<BaseURL>https://cdn.example/</BaseURL>{template}"),
            format!("<BaseURL>//cdn.example/</BaseURL>{template}"),
            format!("<BaseURL>/<!-- x -->/cdn.example/</BaseURL>{template}"),
            format!("<BaseURL>/<?x y?>/cdn.example/</BaseURL>{template}"),
            format!("<BaseURL>/<![CDATA[/cdn.example/]]></BaseURL>{template}"),
            "<SegmentTemplate media=\"https://cdn.example/$Number$.m4s\"/>".to_owned(),
            "<SegmentList><SegmentURL mediaRange=\"0-9\"/></SegmentList>".to_owned(),
            "<SegmentList><Initialization range=\"0-9\"/></SegmentList>".to_owned(),
            "<AdaptationSet xmlns:x=\"http://www.w3.org/1999/xlink\" x:href=\"p.xml\"/>".to_owned(),
        ] {
            assert!(dash(&mpd(&body)).is_err(), "{body}");
        }
        for text in [
            "<MPD><Location>x.mpd</Location></MPD>",
            "<!DOCTYPE MPD [<!ENTITY a \"b\">]><MPD/>",
            "<html/>",
            "<MPD>",
        ] {
            assert!(dash(text).is_err(), "{text}");
        }
    }
}
