//! Bundled provider networks; preparation is deterministic and entirely offline.
use crate::{
    client::{Network, canonical_ip},
    error::Error,
};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::net::IpAddr;

#[derive(Clone, Default)]
pub struct TrustedProxiesConfig {
    pub ips: Vec<String>,
    pub providers: Vec<TrustedProxyProvider>,
    pub proxy_protocol: bool,
}

// Require a table: Serde's derived struct visitor would also accept sequences.
impl<'de> Deserialize<'de> for TrustedProxiesConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TableVisitor;
        impl<'de> serde::de::Visitor<'de> for TableVisitor {
            type Value = TrustedProxiesConfig;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a trusted_proxies table with ips and providers")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                #[derive(Default, Deserialize)]
                #[serde(default, deny_unknown_fields)]
                struct Table {
                    ips: Vec<String>,
                    #[serde(deserialize_with = "providers")]
                    providers: Vec<TrustedProxyProvider>,
                    proxy_protocol: bool,
                }
                let table = Table::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(TrustedProxiesConfig {
                    ips: table.ips,
                    providers: table.providers,
                    proxy_protocol: table.proxy_protocol,
                })
            }
        }
        deserializer.deserialize_map(TableVisitor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustedProxyProvider {
    Cloudflare,
}

fn providers<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<TrustedProxyProvider>, D::Error> {
    Vec::<String>::deserialize(deserializer)?.into_iter().enumerate().map(|(index, name)| {
        TrustedProxyProvider::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name.clone()))
            .map_err(|_| D::Error::custom(format!(
                "trusted_proxies.providers[{index}]: unknown provider {name:?}; expected \"cloudflare\""
            )))
    }).collect()
}

#[derive(Default)]
pub(crate) struct TrustedProxies {
    manual: Vec<Network>,
    cloudflare: Vec<Network>,
    proxy_protocol: bool,
}
impl TrustedProxies {
    /// Public-listener peers must be trusted proxies announcing the client with PROXY protocol.
    pub(crate) fn proxy_protocol(&self) -> bool {
        self.proxy_protocol
    }
    #[cfg(test)]
    pub(crate) fn manual(manual: Vec<Network>) -> Self {
        Self {
            manual,
            cloudflare: Vec::new(),
            proxy_protocol: false,
        }
    }
    pub(crate) fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical_ip(ip);
        self.manual
            .iter()
            .chain(&self.cloudflare)
            .any(|network| network.contains(ip))
    }
    pub(crate) fn is_cloudflare(&self, ip: IpAddr) -> bool {
        let ip = canonical_ip(ip);
        self.cloudflare.iter().any(|network| network.contains(ip))
    }
}
impl TrustedProxiesConfig {
    pub(crate) fn prepare(&self) -> Result<TrustedProxies, Error> {
        if self.ips.len() > 64 {
            return Err(Error::validation(
                "trusted_proxies.ips",
                "maximum 64 entries",
            ));
        }
        let mut manual = Vec::new();
        for (index, value) in self.ips.iter().enumerate() {
            let network = Network::parse(value).map_err(|e| {
                e.context(format!(
                    "trusted_proxies.ips[{index}]: invalid IP address or CIDR {value:?}"
                ))
            })?;
            if !manual.contains(&network) {
                manual.push(network);
            }
        }
        // Repeated providers expand once; manual/provider overlap retains provider authority.
        let cloudflare = if self.providers.contains(&TrustedProxyProvider::Cloudflare) {
            CLOUDFLARE
                .iter()
                .map(|value| Network::parse(value))
                .collect::<Result<_, _>>()?
        } else {
            Vec::new()
        };
        if self.proxy_protocol && manual.is_empty() && cloudflare.is_empty() {
            return Err(Error::validation(
                "trusted_proxies.proxy_protocol",
                "requires trusted_proxies.ips or providers naming the proxies that send it",
            ));
        }
        Ok(TrustedProxies {
            manual,
            cloudflare,
            proxy_protocol: self.proxy_protocol,
        })
    }
}

// Official https://www.cloudflare.com/ips-v4 and https://www.cloudflare.com/ips-v6
// Last verified 2026-10-10: 15 IPv4 ranges and 7 IPv6 ranges. Update manually with releases.
const CLOUDFLARE: [&str; 22] = [
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::connection;
    type Result = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn table_defaults_and_all_manual_address_forms() -> Result {
        for text in [
            "",
            "[trusted_proxies]",
            "[trusted_proxies]\nips=[]\nproviders=[]",
        ] {
            let config: crate::config::Config = toml::from_str(text)?;
            assert!(
                !config
                    .trusted_proxies
                    .prepare()?
                    .contains("127.0.0.1".parse()?)
            );
        }
        for (entry, inside, outside) in [
            ("127.0.0.1", "127.0.0.1", "127.0.0.2"),
            ("2001:db8::1", "2001:db8::1", "2001:db8::2"),
            ("10.0.0.0/8", "10.1.2.3", "11.1.2.3"),
            ("2001:db8::/32", "2001:db8:1234::1", "2001:db9::1"),
            ("::ffff:192.0.2.10", "192.0.2.10", "192.0.2.11"),
            ("::ffff:192.0.2.0/120", "192.0.2.20", "192.0.3.20"),
        ] {
            let config: crate::config::Config =
                toml::from_str(&format!("[trusted_proxies]\nips=[{entry:?}]"))?;
            let trusted = config.trusted_proxies.prepare()?;
            assert!(trusted.contains(inside.parse()?));
            assert!(!trusted.contains(outside.parse()?));
            assert!(!trusted.is_cloudflare(inside.parse()?));
        }
        let config: crate::config::Config = toml::from_str(
            "[trusted_proxies]\nips=['127.0.0.1','10.0.0.0/8','2001:db8::1','2001:db8::/32']\nproviders=['cloudflare']",
        )?;
        assert_eq!(config.trusted_proxies.prepare()?.manual.len(), 4);
        Ok(())
    }

    #[test]
    fn proxy_protocol_requires_named_proxies() -> Result {
        let config: crate::config::Config =
            toml::from_str("[trusted_proxies]\nproxy_protocol=true")?;
        assert!(config.trusted_proxies.prepare().is_err());
        let config: crate::config::Config =
            toml::from_str("[trusted_proxies]\nips=['10.0.0.0/8']\nproxy_protocol=true")?;
        assert!(config.trusted_proxies.prepare()?.proxy_protocol());
        let config: crate::config::Config =
            toml::from_str("[trusted_proxies]\nips=['10.0.0.0/8']")?;
        assert!(!config.trusted_proxies.prepare()?.proxy_protocol());
        Ok(())
    }

    #[test]
    fn removed_syntax_and_unknown_provider_rejected() -> Result {
        for text in [
            "trusted_proxies=['127.0.0.1/32']",
            "trusted_proxies=[]",
            "trusted_proxies=[[],[]]",
            "[trusted_proxies]\ncidrs=['127.0.0.1/32']",
        ] {
            let error = toml::from_str::<crate::config::Config>(text)
                .err()
                .ok_or("accepted removed syntax")?;
            assert!(error.to_string().contains("ips"), "{error}");
        }
        let error = toml::from_str::<crate::config::Config>(
            "[trusted_proxies]\nproviders=['cloudflare','cloudfare']",
        )
        .err()
        .ok_or("accepted unknown provider")?;
        assert!(error.to_string().contains("trusted_proxies.providers[1]"));
        assert!(
            error
                .to_string()
                .contains("unknown provider \"cloudfare\"; expected \"cloudflare\"")
        );
        Ok(())
    }

    #[test]
    fn invalid_ips_include_index_value_and_reason() -> Result {
        for value in [
            "10.0.0.999",
            "10.0.0.0/999",
            "2001:db8::/999",
            "definitely-not-an-ip",
            "::ffff:192.0.2.1/95",
        ] {
            let config = TrustedProxiesConfig {
                ips: vec!["127.0.0.1".into(), value.into()],
                ..Default::default()
            };
            let error = config
                .prepare()
                .err()
                .ok_or("accepted invalid IP")?
                .to_string();
            assert!(error.contains("trusted_proxies.ips[1]"));
            assert!(error.contains("invalid IP address or CIDR"));
            assert!(error.contains(value));
        }
        let config = TrustedProxiesConfig {
            ips: vec!["127.0.0.1".into(); 65],
            ..Default::default()
        };
        assert!(config.prepare().is_err());
        Ok(())
    }

    #[test]
    fn official_ranges_expand_once_and_preserve_overlap_identity() -> Result {
        let config = TrustedProxiesConfig {
            ips: vec!["173.245.48.0/20".into(); 2],
            providers: vec![TrustedProxyProvider::Cloudflare; 2],
            proxy_protocol: false,
        };
        let trusted = config.prepare()?;
        assert_eq!(trusted.manual.len(), 1);
        assert_eq!(trusted.cloudflare.len(), 22);
        assert_eq!(
            CLOUDFLARE
                .iter()
                .filter(|range| !range.contains(':'))
                .count(),
            15
        );
        for range in CLOUDFLARE {
            let ip = range.split_once('/').ok_or("missing prefix")?.0.parse()?;
            assert!(trusted.contains(ip));
            assert!(trusted.is_cloudflare(ip));
        }
        for ip in ["173.245.48.10", "2606:4700::1234", "::ffff:173.245.48.10"] {
            assert!(trusted.is_cloudflare(ip.parse()?));
        }
        for ip in ["127.0.0.1", "203.0.113.10", "2001:db8::1", "173.245.64.1"] {
            assert!(!trusted.contains(ip.parse()?));
        }
        Ok(())
    }

    #[test]
    fn cloudflare_header_authority_precedence_and_spoofing() -> Result {
        let trusted = TrustedProxiesConfig {
            ips: vec!["127.0.0.1".into(), "173.245.48.0/20".into()],
            providers: vec![TrustedProxyProvider::Cloudflare],
            proxy_protocol: false,
        }
        .prepare()?;
        for peer in [
            "173.245.48.10:1234",
            "[2606:4700::1234]:1234",
            "[::ffff:173.245.48.10]:1234",
        ] {
            let peer = peer.parse()?;
            let mut headers = http::HeaderMap::new();
            headers.insert("x-forwarded-for", "198.51.100.10".parse()?);
            for value in ["203.0.113.10", "2001:db8::1", "::ffff:203.0.113.10"] {
                headers.insert("cf-connecting-ip", value.parse()?);
                let info = connection(peer, &headers, &trusted);
                assert_eq!(info.client_ip, Some(canonical_ip(value.parse()?)));
                assert_eq!(info.remote_address, Some(peer));
            }
            for value in [
                "bad",
                "",
                "1.2.3.4, 5.6.7.8",
                "1.2.3.4:80",
                "[2001:db8::1]:80",
                "example.com",
                "1.2.3.999",
                " 1.2.3.4",
                "1.2.3.4 ",
            ] {
                headers.insert("cf-connecting-ip", value.parse()?);
                assert_eq!(
                    connection(peer, &headers, &trusted).client_ip,
                    Some("198.51.100.10".parse()?)
                );
                headers.remove("x-forwarded-for");
                assert_eq!(
                    connection(peer, &headers, &trusted).client_ip,
                    Some(canonical_ip(peer.ip()))
                );
                headers.insert("x-forwarded-for", "198.51.100.10".parse()?);
            }
            headers.insert("cf-connecting-ip", "203.0.113.10".parse()?);
            headers.append("cf-connecting-ip", "203.0.113.11".parse()?);
            assert_eq!(
                connection(peer, &headers, &trusted).client_ip,
                Some("198.51.100.10".parse()?)
            );
            headers.insert("cf-connecting-ip", http::HeaderValue::from_bytes(b"\xff")?);
            assert_eq!(
                connection(peer, &headers, &trusted).client_ip,
                Some("198.51.100.10".parse()?)
            );
        }
        let mut headers = http::HeaderMap::new();
        headers.insert("cf-connecting-ip", "1.2.3.4".parse()?);
        headers.insert("x-forwarded-for", "203.0.113.10, 173.245.48.10".parse()?);
        // HAProxy uses the existing chain, never the forwarded Cloudflare header.
        assert_eq!(
            connection("127.0.0.1:1234".parse()?, &headers, &trusted).client_ip,
            Some("203.0.113.10".parse()?)
        );
        let untrusted = "192.0.2.10:1234".parse()?;
        assert_eq!(
            connection(untrusted, &headers, &trusted).client_ip,
            Some(untrusted.ip())
        );
        let manual_only = TrustedProxiesConfig {
            ips: vec!["173.245.48.0/20".into()],
            ..Default::default()
        }
        .prepare()?;
        let peer = "173.245.48.10:1234".parse()?;
        assert_eq!(
            connection(peer, &headers, &manual_only).client_ip,
            Some("203.0.113.10".parse()?)
        );
        headers.clear();
        headers.insert("cf-connecting-ip", "1.2.3.4".parse()?);
        assert_eq!(
            connection(peer, &headers, &manual_only).client_ip,
            Some(peer.ip())
        );
        Ok(())
    }
}
