use crate::error::Error;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};

#[derive(Clone, Default, Serialize)]
pub(crate) struct ConnectionInfo {
    pub remote_address: Option<SocketAddr>,
    pub client_ip: Option<IpAddr>,
    pub user_agent: Option<String>,
    /// The walk of a trusted proxy's `X-Forwarded-For` broke off at an unusable or
    /// excess entry, so `client_ip` is a trusted hop rather than the client.
    #[serde(skip)]
    pub forwarding_rejected: bool,
}
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Network {
    address: IpAddr,
    prefix: u8,
}
impl Network {
    pub(crate) fn parse(value: &str) -> Result<Self, Error> {
        let (ip, prefix) = value
            .split_once('/')
            .map_or((value, None), |(ip, p)| (ip, Some(p)));
        let address: IpAddr = ip
            .parse()
            .map_err(|e| Error::caused("invalid IP address", e))?;
        let bits = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .map_err(|e| Error::caused("invalid CIDR prefix", e))?,
            None => bits,
        };
        if prefix > bits {
            return Err(Error::Configuration("CIDR prefix exceeds address width"));
        }
        let (address, prefix) = match address {
            IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some() => {
                if prefix < 96 {
                    return Err(Error::Configuration(
                        "mapped IPv6 CIDR requires prefix >= 96",
                    ));
                }
                (canonical_ip(address), prefix - 96)
            }
            _ => (address, prefix),
        };
        Ok(Self::masked(address, prefix))
    }
    /// The canonical base address and prefix length.
    pub(crate) fn parts(&self) -> (IpAddr, u8) {
        (self.address, self.prefix)
    }
    /// Network of `prefix` bits containing `address`; `prefix` must fit the family.
    fn masked(address: IpAddr, prefix: u8) -> Self {
        let address = match address {
            IpAddr::V4(ip) => IpAddr::V4(
                (u32::from(ip) & u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0)).into(),
            ),
            IpAddr::V6(ip) => IpAddr::V6(
                (u128::from(ip) & u128::MAX.checked_shl(u32::from(128 - prefix)).unwrap_or(0))
                    .into(),
            ),
        };
        Self { address, prefix }
    }
    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        match (self.address, ip) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                self.prefix == 0
                    || (u32::from(a) >> (32 - self.prefix)) == (u32::from(b) >> (32 - self.prefix))
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                self.prefix == 0
                    || (u128::from(a) >> (128 - self.prefix))
                        == (u128::from(b) >> (128 - self.prefix))
            }
            _ => false,
        }
    }
}
/// Deduplicated networks indexed by prefix length, so a lookup costs one hash
/// probe per distinct prefix rather than one comparison per rule.
#[derive(Default)]
pub(crate) struct NetworkSet {
    networks: std::collections::HashSet<Network>,
    v4_prefixes: std::collections::BTreeSet<u8>,
    v6_prefixes: std::collections::BTreeSet<u8>,
}
impl NetworkSet {
    fn insert(&mut self, network: Network) {
        let prefixes = if network.address.is_ipv4() {
            &mut self.v4_prefixes
        } else {
            &mut self.v6_prefixes
        };
        prefixes.insert(network.prefix);
        self.networks.insert(network);
    }
    pub(crate) fn len(&self) -> usize {
        self.networks.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.networks.is_empty()
    }
    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        let prefixes = if ip.is_ipv4() {
            &self.v4_prefixes
        } else {
            &self.v6_prefixes
        };
        prefixes
            .iter()
            .any(|prefix| self.networks.contains(&Network::masked(ip, *prefix)))
    }
}
/// Maximum entries accepted per IP list, counting inline and file rules together.
pub(crate) const MAX_IP_RULES: usize = 10_000;
/// Bound for the raw bytes of an IP list file; 10k rules fit well within this.
const MAX_IP_LIST_FILE_BYTES: usize = 1024 * 1024;
fn list_bound_exceeded(field: &str) -> Error {
    Error::AccessConfiguration(format!(
        "{field}: list bound exceeded (maximum {MAX_IP_RULES} entries)"
    ))
}
/// Shared bounded configuration parsing for listener and source IP rules.
/// An optional list file merges with `values`; file lines use the same
/// exact-IP/CIDR syntax with `#` comment and blank lines ignored. The bound
/// applies to distinct rules.
pub(crate) fn parse_access_networks(
    values: &[String],
    file: Option<&std::path::Path>,
    field: &str,
) -> Result<NetworkSet, Error> {
    if values.len() > MAX_IP_RULES {
        return Err(list_bound_exceeded(field));
    }
    let mut networks = NetworkSet::default();
    for (index, value) in values.iter().enumerate() {
        let network = Network::parse(value)
            .map_err(|e| e.context(format!("{field}[{index}]: invalid IP/CIDR {value:?}")))?;
        networks.insert(network);
    }
    let Some(path) = file else {
        return Ok(networks);
    };
    let file_field = format!("{field}_file");
    let bytes = crate::secrets::read(path, &file_field, MAX_IP_LIST_FILE_BYTES)?;
    if bytes.len() > MAX_IP_LIST_FILE_BYTES {
        return Err(Error::AccessConfiguration(format!(
            "{file_field}: {} exceeds {MAX_IP_LIST_FILE_BYTES} bytes",
            path.display()
        )));
    }
    let text = std::str::from_utf8(&bytes).map_err(|e| {
        Error::caused(
            format!("{file_field}: {} is not valid UTF-8", path.display()),
            e,
        )
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (index, raw) in text.lines().enumerate() {
        let value = raw.trim();
        if value.is_empty() || value.starts_with('#') {
            continue;
        }
        let network = Network::parse(value).map_err(|e| {
            e.context(format!(
                "{file_field}: {}:{}: invalid IP/CIDR {value:?}",
                path.display(),
                index + 1
            ))
        })?;
        networks.insert(network);
        if networks.len() > MAX_IP_RULES {
            return Err(list_bound_exceeded(field));
        }
    }
    Ok(networks)
}
/// Like [`parse_access_networks`] for allow lists: a list file with no rules is
/// rejected, because an empty allow list would admit every address.
pub(crate) fn parse_allow_networks(
    values: &[String],
    file: Option<&std::path::Path>,
    field: &str,
) -> Result<NetworkSet, Error> {
    let networks = parse_access_networks(values, file, field)?;
    if let Some(path) = file
        && networks.is_empty()
    {
        return Err(Error::AccessConfiguration(format!(
            "{field}_file: {} contains no rules; an empty allow list would admit every address",
            path.display()
        )));
    }
    Ok(networks)
}
pub(crate) fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ip)),
        _ => ip,
    }
}
/// Trusted hops followed through `X-Forwarded-For` before giving up.
const MAX_FORWARDED_HOPS: usize = 16;
pub(crate) fn connection(
    peer: SocketAddr,
    headers: &http::HeaderMap,
    trusted: &crate::trusted_proxies::TrustedProxies,
) -> ConnectionInfo {
    let mut client = canonical_ip(peer.ip());
    let mut forwarding_rejected = false;
    // Provider authority depends only on the independently verified transport peer.
    let cloudflare_client = if trusted.is_cloudflare(client) {
        let mut values = headers.get_all("cf-connecting-ip").iter();
        values.next().and_then(|header| {
            if values.next().is_some() || header.as_bytes().len() > 45 {
                return None;
            }
            header
                .to_str()
                .ok()?
                .parse::<IpAddr>()
                .ok()
                .map(canonical_ip)
        })
    } else {
        None
    };
    if let Some(ip) = cloudflare_client {
        client = ip;
    } else if trusted.contains(client) {
        // Repeated field lines form one list in order; some proxies append their own line.
        let mut entries = headers
            .get_all("x-forwarded-for")
            .iter()
            .rev()
            .flat_map(|line| line.as_bytes().rsplit(|byte| *byte == b','));
        // Walk from the transport peer toward the client and stop at the first untrusted
        // hop. Anything further left is the client's own and is never read, so it cannot
        // spoil the addresses the proxies added.
        let mut hops = 0;
        while trusted.contains(client)
            && let Some(entry) = entries.next()
        {
            let address = std::str::from_utf8(entry.trim_ascii())
                .ok()
                .and_then(|text| text.parse::<IpAddr>().ok());
            match address {
                Some(ip) if hops < MAX_FORWARDED_HOPS => {
                    client = canonical_ip(ip);
                    hops += 1;
                }
                _ => {
                    forwarding_rejected = true;
                    break;
                }
            }
        }
    }
    ConnectionInfo {
        remote_address: Some(peer),
        client_ip: Some(client),
        user_agent: headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.chars().take(256).collect()),
        forwarding_rejected,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapped_peer_and_forwarded_hops_are_canonical() -> Result<(), Box<dyn std::error::Error>> {
        let peer: SocketAddr = "[::ffff:127.0.0.1]:1234".parse()?;
        let trusted = crate::trusted_proxies::TrustedProxies::manual(vec![
            Network::parse("127.0.0.0/8")?,
            Network::parse("10.0.0.0/8")?,
        ]);
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            "::ffff:203.0.113.8, ::ffff:10.0.0.1".parse()?,
        );
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("203.0.113.8".parse()?)
        );
        assert_eq!(
            connection(peer, &headers, &Default::default()).client_ip,
            Some("127.0.0.1".parse()?)
        );
        Ok(())
    }
    #[test]
    fn forwarding_contract() -> Result<(), Box<dyn std::error::Error>> {
        let peer = "127.0.0.1:1234".parse()?;
        let trusted = crate::trusted_proxies::TrustedProxies::manual(vec![
            Network::parse("127.0.0.0/8")?,
            Network::parse("10.0.0.0/8")?,
        ]);
        let mut headers = http::HeaderMap::new();
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some(peer.ip())
        );
        headers.insert("x-forwarded-for", "1.2.3.4, 10.0.0.1".parse()?);
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("1.2.3.4".parse()?)
        );
        assert!(!connection(peer, &headers, &trusted).forwarding_rejected);
        assert_eq!(
            connection(peer, &headers, &Default::default()).client_ip,
            Some(peer.ip())
        );
        headers.insert("x-forwarded-for", "9.9.9.9, 2.3.4.5".parse()?);
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("2.3.4.5".parse()?)
        );
        // An unusable entry written by the nearest proxy leaves the proxy's own address.
        for value in ["1.2.3.4, bad", "", "1.2.3.4:80", "1.2.3.4,"] {
            headers.insert("x-forwarded-for", value.parse()?);
            let info = connection(peer, &headers, &trusted);
            assert_eq!(info.client_ip, Some(peer.ip()), "{value:?}");
            assert!(info.forwarding_rejected, "{value:?}");
            // An untrusted peer's header is ignored, not rejected.
            assert!(!connection(peer, &headers, &Default::default()).forwarding_rejected);
        }
        // Whatever sits left of the first untrusted hop is never read.
        for value in [
            "bad, 203.0.113.9".to_owned(),
            ", 203.0.113.9".to_owned(),
            "1.2.3.4:80, 203.0.113.9, 10.0.0.1".to_owned(),
            format!("{}203.0.113.9", "1.2.3.4, ".repeat(40)),
            format!("{}, 203.0.113.9", "x".repeat(2000)),
        ] {
            headers.insert("x-forwarded-for", value.parse()?);
            let info = connection(peer, &headers, &trusted);
            assert_eq!(info.client_ip, Some("203.0.113.9".parse()?), "{value:?}");
            assert!(!info.forwarding_rejected);
        }
        headers.insert(
            "x-forwarded-for",
            http::HeaderValue::from_bytes(b"\xff, 203.0.113.9")?,
        );
        assert_eq!(
            connection(peer, &headers, &trusted).client_ip,
            Some("203.0.113.9".parse()?)
        );
        // A break between trusted hops keeps the last address the walk reached.
        headers.insert("x-forwarded-for", "1.2.3.4, bad, 10.0.0.1".parse()?);
        let info = connection(peer, &headers, &trusted);
        assert_eq!(info.client_ip, Some("10.0.0.1".parse()?));
        assert!(info.forwarding_rejected);
        // Repeated lines are one list, last line nearest.
        for (lines, expected) in [
            (["1.2.3.4", "5.6.7.8"], "5.6.7.8"),
            (["bad", "203.0.113.9"], "203.0.113.9"),
            (["1.2.3.4, 203.0.113.9", "10.0.0.1"], "203.0.113.9"),
        ] {
            headers.insert("x-forwarded-for", lines[0].parse()?);
            headers.append("x-forwarded-for", lines[1].parse()?);
            let info = connection(peer, &headers, &trusted);
            assert_eq!(info.client_ip, Some(expected.parse()?), "{lines:?}");
            assert!(!info.forwarding_rejected);
        }
        // Sixteen trusted hops are followed; a longer chain stops there.
        for (length, expected, rejected) in [(16, "10.0.0.1", false), (17, "10.0.0.2", true)] {
            let chain: Vec<_> = (1..=length).map(|n| format!("10.0.0.{n}")).collect();
            headers.insert("x-forwarded-for", chain.join(",").parse()?);
            let info = connection(peer, &headers, &trusted);
            assert_eq!(info.client_ip, Some(expected.parse()?), "{length}");
            assert_eq!(info.forwarding_rejected, rejected, "{length}");
        }
        let v6peer: SocketAddr = "[::1]:1234".parse()?;
        let v6trusted =
            crate::trusted_proxies::TrustedProxies::manual(vec![Network::parse("::1/128")?]);
        headers.clear();
        headers.insert("x-forwarded-for", "2001:db8::1".parse()?);
        assert_eq!(
            connection(v6peer, &headers, &v6trusted).client_ip,
            Some("2001:db8::1".parse()?)
        );
        assert!(Network::parse("::1/129").is_err());
        Ok(())
    }
}
