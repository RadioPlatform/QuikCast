//! Mount-local inbound encoder restrictions; credentials remain independently required.
use crate::{
    client::{Network, parse_access_networks},
    error::Error,
};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SourceAccessConfig {
    pub ip_allow: Vec<String>,
    pub ip_deny: Vec<String>,
}
#[derive(Default)]
pub(crate) struct SourcePolicy {
    allow: Vec<Network>,
    deny: Vec<Network>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceDenial {
    IpDenied,
    IpNotAllowed,
}
#[derive(Serialize)]
pub(crate) struct SourcePolicyInfo {
    ip_allow_rules: usize,
    ip_deny_rules: usize,
}
impl SourcePolicy {
    pub(crate) fn build(config: Option<&SourceAccessConfig>, mount: &str) -> Result<Self, Error> {
        let Some(config) = config else {
            return Ok(Self::default());
        };
        let scope = format!("mounts[{mount}].source_access");
        Ok(Self {
            allow: parse_access_networks(&config.ip_allow, &format!("{scope}.ip_allow"))?,
            deny: parse_access_networks(&config.ip_deny, &format!("{scope}.ip_deny"))?,
        })
    }
    pub(crate) fn evaluate(&self, ip: Option<IpAddr>) -> Result<(), SourceDenial> {
        // Production heads always carry resolved identity. Missing identity cannot pass an ACL.
        let Some(ip) = ip else {
            return if self.allow.is_empty() && self.deny.is_empty() {
                Ok(())
            } else {
                Err(SourceDenial::IpNotAllowed)
            };
        };
        if self.deny.iter().any(|n| n.contains(ip)) {
            return Err(SourceDenial::IpDenied);
        }
        if !self.allow.is_empty() && !self.allow.iter().any(|n| n.contains(ip)) {
            return Err(SourceDenial::IpNotAllowed);
        }
        Ok(())
    }
    pub(crate) fn info(&self) -> SourcePolicyInfo {
        SourcePolicyInfo {
            ip_allow_rules: self.allow.len(),
            ip_deny_rules: self.deny.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::canonical_ip;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    fn build(text: &str) -> Result<SourcePolicy, Error> {
        SourcePolicy::build(Some(&toml::from_str(text)?), "/radio")
    }
    #[test]
    fn defaults_empty_and_existing_configuration() -> TestResult {
        assert_eq!(SourcePolicy::build(None, "/radio")?.evaluate(None), Ok(()));
        assert_eq!(build("")?.evaluate(Some("192.0.2.1".parse()?)), Ok(()));
        for table in [
            "",
            "[mounts.source_access]",
            "[mounts.source_access]\nip_allow=[]\nip_deny=[]",
        ] {
            let config = toml::from_str::<crate::config::Config>(&format!(
                "[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n{table}"
            ))?;
            assert!(crate::server::Server::new(config).is_ok());
        }
        Ok(())
    }
    #[test]
    fn exact_and_cidr_allow_deny_v4_v6() -> TestResult {
        for (rule, hit, miss) in [
            ("203.0.113.20", "203.0.113.20", "203.0.113.21"),
            ("203.0.113.0/24", "203.0.113.20", "203.0.114.20"),
            ("2001:db8::10", "2001:db8::10", "2001:db8::11"),
            ("2001:db8::/32", "2001:db8:100::10", "2001:db9::10"),
        ] {
            let allow = build(&format!("ip_allow=['{rule}']"))?;
            assert_eq!(allow.evaluate(Some(hit.parse()?)), Ok(()));
            assert_eq!(
                allow.evaluate(Some(miss.parse()?)),
                Err(SourceDenial::IpNotAllowed)
            );
            let deny = build(&format!("ip_deny=['{rule}']"))?;
            assert_eq!(
                deny.evaluate(Some(hit.parse()?)),
                Err(SourceDenial::IpDenied)
            );
            assert_eq!(deny.evaluate(Some(miss.parse()?)), Ok(()));
        }
        let both = build("ip_allow=['10.0.0.0/8']\nip_deny=['10.50.0.0/16']")?;
        assert_eq!(both.evaluate(Some("10.20.1.5".parse()?)), Ok(()));
        assert_eq!(
            both.evaluate(Some("10.50.1.5".parse()?)),
            Err(SourceDenial::IpDenied)
        );
        assert_eq!(both.evaluate(None), Err(SourceDenial::IpNotAllowed));
        Ok(())
    }
    #[test]
    fn mapped_addresses_and_duplicate_normalization() -> TestResult {
        let policy = build("ip_deny=['192.0.2.0/24','192.0.2.9/24','::ffff:192.0.2.0/120']")?;
        assert_eq!(policy.deny.len(), 1);
        assert_eq!(
            policy.evaluate(Some(canonical_ip("::ffff:192.0.2.10".parse()?))),
            Err(SourceDenial::IpDenied)
        );
        let policy = build("ip_allow=['2001:db8::1','2001:db8::1/128']")?;
        assert_eq!(policy.allow.len(), 1);
        Ok(())
    }
    #[test]
    fn syntax_and_bounds_fail_before_bind_with_mount_and_field() -> TestResult {
        for field in ["ip_allow", "ip_deny"] {
            for value in [
                "999.1.1.1",
                "10.0.0.0/99",
                "hello",
                "2001:db8::/200",
                "2001::db8::1",
                "1.2.3.4/24/2",
                "::ffff:192.0.2.0/95",
            ] {
                let config: crate::config::Config = toml::from_str(&format!(
                    "[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.source_access]\n{field}=['{value}']"
                ))?;
                let error = crate::server::Server::new(config)
                    .err()
                    .ok_or("invalid source ACL accepted")?
                    .to_string();
                assert!(
                    error.contains("/radio") && error.contains(field) && error.contains(value),
                    "{error}"
                );
            }
            let rules = vec!["'127.0.0.1'"; 257].join(",");
            let error = build(&format!("{field}=[{rules}]"))
                .err()
                .ok_or("bound exceeded accepted")?
                .to_string();
            assert!(
                error.contains("/radio")
                    && error.contains(field)
                    && error.contains("bound exceeded")
            );
            assert!(build(&format!("{field}=[{}]", vec!["'127.0.0.1'"; 256].join(","))).is_ok());
        }
        Ok(())
    }
    #[test]
    fn excludes_global_country_ua_and_database_settings() {
        for field in [
            "countries_allow=['GB']",
            "countries_deny=['US']",
            "user_agent_allow=['exact:encoder']",
            "user_agent_deny=['prefix:curl/']",
            "geoip_database='x.mmdb'",
        ] {
            assert!(toml::from_str::<SourceAccessConfig>(field).is_err());
        }
        assert!(
            toml::from_str::<crate::config::Config>("[source_access]\nip_deny=['127.0.0.1']")
                .is_err()
        );
    }
}
