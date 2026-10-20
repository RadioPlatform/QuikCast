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
    pub ip_allow_file: Option<std::path::PathBuf>,
    pub ip_deny: Vec<String>,
    pub ip_deny_file: Option<std::path::PathBuf>,
}
impl SourceAccessConfig {
    pub(crate) fn resolve(&mut self, parent: &std::path::Path) {
        for file in [&mut self.ip_allow_file, &mut self.ip_deny_file]
            .into_iter()
            .flatten()
        {
            *file = parent.join(&*file);
        }
    }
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
            allow: parse_access_networks(
                &config.ip_allow,
                config.ip_allow_file.as_deref(),
                &format!("{scope}.ip_allow"),
            )?,
            deny: parse_access_networks(
                &config.ip_deny,
                config.ip_deny_file.as_deref(),
                &format!("{scope}.ip_deny"),
            )?,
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
    fn file_rules_merge_and_report_line_errors() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir =
            std::env::temp_dir().join(format!("quikcast-source-access-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("allow.txt"), "# comment\n\n  203.0.113.20  \n")?;
        let allow = build(&format!(
            "ip_allow_file='{}'",
            dir.join("allow.txt").display()
        ))?;
        assert_eq!(allow.evaluate(Some("203.0.113.20".parse()?)), Ok(()));
        assert_eq!(
            allow.evaluate(Some("203.0.113.21".parse()?)),
            Err(SourceDenial::IpNotAllowed)
        );
        std::fs::write(dir.join("deny.txt"), "203.0.113.10\n")?;
        let both = build(&format!(
            "ip_deny=['203.0.113.11']\nip_deny_file='{}'",
            dir.join("deny.txt").display()
        ))?;
        assert_eq!(both.deny.len(), 2);
        assert_eq!(
            both.evaluate(Some("203.0.113.10".parse()?)),
            Err(SourceDenial::IpDenied)
        );
        assert_eq!(
            both.evaluate(Some("203.0.113.11".parse()?)),
            Err(SourceDenial::IpDenied)
        );
        std::fs::write(dir.join("bad.txt"), "203.0.113.0/24\n2001::db8::1\n")?;
        let error = build(&format!("ip_deny_file='{}'", dir.join("bad.txt").display()))
            .err()
            .ok_or("invalid source list rule accepted")?
            .to_string();
        assert!(
            error.contains("mounts[/radio].source_access.ip_deny_file"),
            "{error}"
        );
        assert!(error.contains("bad.txt:2"), "{error}");
        assert!(error.contains("2001::db8::1"), "{error}");
        std::fs::remove_dir_all(dir)?;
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
            let rules = vec!["'127.0.0.1'"; crate::client::MAX_IP_RULES + 1].join(",");
            let error = build(&format!("{field}=[{rules}]"))
                .err()
                .ok_or("bound exceeded accepted")?
                .to_string();
            assert!(
                error.contains("/radio")
                    && error.contains(field)
                    && error.contains("bound exceeded")
            );
            assert!(
                build(&format!(
                    "{field}=[{}]",
                    vec!["'127.0.0.1'"; crate::client::MAX_IP_RULES].join(",")
                ))
                .is_ok()
            );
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
