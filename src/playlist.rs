//! Listener playlists (`.m3u`, `.pls`, `.xspf`) that point players at a mount's stream URL.
use crate::trusted_proxies::TrustedProxies;
use http::HeaderMap;
use std::net::SocketAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    M3u,
    Pls,
    Xspf,
}
impl Format {
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::M3u => "audio/x-mpegurl",
            Self::Pls => "audio/x-scpls",
            Self::Xspf => "application/xspf+xml",
        }
    }
}

/// Splits `/mount.m3u` into the mount path and playlist format.
pub(crate) fn split(path: &str) -> Option<(&str, Format)> {
    let (base, format) = [
        (".m3u", Format::M3u),
        (".pls", Format::Pls),
        (".xspf", Format::Xspf),
    ]
    .into_iter()
    .find_map(|(suffix, format)| Some((path.strip_suffix(suffix)?, format)))?;
    (base.len() > 1 && !base.ends_with('/')).then_some((base, format))
}

/// The authority is echoed into the body, so only accept host:port, IPv4 and bracketed IPv6.
fn host(headers: &HeaderMap) -> Option<&str> {
    let host = headers.get("host")?.to_str().ok()?;
    (!host.is_empty()
        && host.len() <= 255
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')))
    .then_some(host)
}

/// Whether clients reach the `Host` address over HTTPS. A trusted proxy that ends TLS
/// says so in a single `X-Forwarded-Proto`; otherwise Quikcast's own TLS setting decides.
pub(crate) fn reached_over_https(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    trusted: &TrustedProxies,
    tls: bool,
) -> bool {
    if !peer.is_some_and(|peer| trusted.contains(peer.ip())) {
        return tls;
    }
    let mut values = headers.get_all("x-forwarded-proto").iter();
    match (values.next(), values.next()) {
        (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"https") => true,
        (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"http") => false,
        _ => tls,
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Renders a playlist for `mount`. `query` is a validated signed-auth grant, or empty.
pub(crate) fn render(
    format: Format,
    mount: &str,
    query: &str,
    headers: &HeaderMap,
    https: bool,
) -> Option<String> {
    let url = format!(
        "{}://{}{mount}{}{query}",
        if https { "https" } else { "http" },
        host(headers)?,
        if query.is_empty() { "" } else { "?" },
    );
    Some(match format {
        Format::M3u => format!("{url}\n"),
        Format::Pls => {
            format!(
                "[playlist]\nNumberOfEntries=1\nFile1={url}\nTitle1={mount}\nLength1=-1\nVersion=2\n"
            )
        }
        Format::Xspf => format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<playlist version=\"1\" xmlns=\"http://xspf.org/ns/0/\">\n  <trackList>\n    <track>\n      <location>{}</location>\n      <title>{}</title>\n    </track>\n  </trackList>\n</playlist>\n",
            xml_escape(&url),
            xml_escape(mount),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    fn headers(host: &str) -> Result<HeaderMap, http::header::InvalidHeaderValue> {
        let mut h = HeaderMap::new();
        h.insert("host", host.parse()?);
        Ok(h)
    }
    #[test]
    fn splits_suffixes() {
        assert_eq!(
            split("/musica/high.m3u"),
            Some(("/musica/high", Format::M3u))
        );
        assert_eq!(split("/a.pls"), Some(("/a", Format::Pls)));
        assert_eq!(split("/a.xspf"), Some(("/a", Format::Xspf)));
        assert_eq!(split("/.m3u"), None);
        assert_eq!(split("/a/.pls"), None);
        assert_eq!(split("/a.mp3"), None);
    }
    #[test]
    fn renders_each_format() -> TestResult {
        let h = headers("radio.example:8000")?;
        let m3u = render(Format::M3u, "/musica/high", "", &h, false).ok_or("m3u")?;
        assert_eq!(m3u, "http://radio.example:8000/musica/high\n");
        let pls = render(Format::Pls, "/a", "", &h, true).ok_or("pls")?;
        assert!(pls.contains("File1=https://radio.example:8000/a\n"));
        let xspf = render(Format::Xspf, "/a", "expires=1&sig=x", &h, false).ok_or("xspf")?;
        assert!(
            xspf.contains("<location>http://radio.example:8000/a?expires=1&amp;sig=x</location>")
        );
        Ok(())
    }
    #[test]
    fn only_a_trusted_proxy_can_report_the_scheme() -> TestResult {
        let trusted = TrustedProxies::manual(vec![crate::client::Network::parse("127.0.0.1")?]);
        let proxy = Some("[::ffff:127.0.0.1]:1234".parse()?);
        let stranger = Some("192.0.2.1:1234".parse()?);
        for tls in [false, true] {
            let mut h = HeaderMap::new();
            let check = |peer, h: &HeaderMap| reached_over_https(peer, h, &trusted, tls);
            assert_eq!(check(proxy, &h), tls);
            for (value, https) in [("https", true), ("HTTPS", true), ("http", false)] {
                h.insert("x-forwarded-proto", value.parse()?);
                assert_eq!(check(proxy, &h), https, "{value}");
                assert_eq!(check(stranger, &h), tls, "{value}");
                assert_eq!(check(None, &h), tls, "{value}");
            }
            for value in ["", "ftp", "https, http", "https://", "on"] {
                h.insert("x-forwarded-proto", value.parse()?);
                assert_eq!(check(proxy, &h), tls, "{value:?}");
            }
            h.insert("x-forwarded-proto", "https".parse()?);
            h.append("x-forwarded-proto", "https".parse()?);
            assert_eq!(check(proxy, &h), tls);
        }
        Ok(())
    }
    #[test]
    fn rejects_missing_or_hostile_host() -> TestResult {
        assert!(render(Format::M3u, "/a", "", &HeaderMap::new(), false).is_none());
        for bad in ["a/b", "a b", "a<b>", "a@b"] {
            assert!(render(Format::M3u, "/a", "", &headers(bad)?, false).is_none());
        }
        Ok(())
    }
}
