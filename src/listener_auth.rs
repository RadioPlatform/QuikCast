//! Stateless capability verification. Keys live only in immutable admission snapshots.
use crate::{error::Error, protocol::canonical_path};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ListenerAuthConfig {
    None {},
    SignedUrl {
        secret_file: PathBuf,
        #[serde(default = "default_ttl")]
        max_ttl_seconds: u64,
        #[serde(default)]
        clock_skew_seconds: u64,
    },
}
impl Default for ListenerAuthConfig {
    fn default() -> Self {
        Self::None {}
    }
}
fn default_ttl() -> u64 {
    86400
}
impl ListenerAuthConfig {
    pub(crate) fn resolve(&mut self, parent: &Path) {
        if let Self::SignedUrl { secret_file, .. } = self {
            *secret_file = parent.join(&*secret_file);
        }
    }
}
#[derive(Default)]
pub(crate) enum Policy {
    #[default]
    None,
    Signed {
        key: Vec<u8>,
        ttl: u64,
        skew: u64,
    },
}
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Info {
    None,
    SignedUrl {
        max_ttl_seconds: u64,
        clock_skew_seconds: u64,
    },
}
/// Only canonical, validated auth fields are ever propagated into playlists.
pub(crate) struct Grant {
    pub query: String,
}
impl Policy {
    pub(crate) fn build(config: &ListenerAuthConfig) -> Result<Self, Error> {
        let ListenerAuthConfig::SignedUrl {
            secret_file,
            max_ttl_seconds,
            clock_skew_seconds,
        } = config
        else {
            return Ok(Self::None);
        };
        if !(1..=604800).contains(max_ttl_seconds) {
            return Err(Error::validation(
                "max_ttl_seconds",
                "must be 1..=604800 seconds",
            ));
        }
        if *clock_skew_seconds > 60 {
            return Err(Error::validation(
                "clock_skew_seconds",
                "must be 0..=60 seconds",
            ));
        }
        let mut key = Vec::new();
        File::open(secret_file)
            .and_then(|f| f.take(4099).read_to_end(&mut key))
            .map_err(|e| {
                Error::caused(
                    format!("secret_file: failed to read {}", secret_file.display()),
                    e,
                )
            })?;
        if key.ends_with(b"\n") {
            key.pop();
            if key.ends_with(b"\r") {
                key.pop();
            }
        }
        if !(32..=4096).contains(&key.len()) {
            return Err(Error::validation(
                "secret_file",
                format!(
                    "{}: listener signing secret must be 32..=4096 bytes",
                    secret_file.display()
                ),
            ));
        }
        Ok(Self::Signed {
            key,
            ttl: *max_ttl_seconds,
            skew: *clock_skew_seconds,
        })
    }
    pub(crate) fn info(&self) -> Info {
        match self {
            Self::None => Info::None,
            Self::Signed { ttl, skew, .. } => Info::SignedUrl {
                max_ttl_seconds: *ttl,
                clock_skew_seconds: *skew,
            },
        }
    }
    pub(crate) fn verify(&self, identity: &str, query: &str) -> Result<Option<Grant>, ()> {
        if matches!(self, Self::None) {
            return Ok(None);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ())?
            .as_secs();
        self.verify_at(identity, query, now)
    }
    fn verify_at(&self, identity: &str, query: &str, now: u64) -> Result<Option<Grant>, ()> {
        let Self::Signed { key, ttl, skew } = self else {
            return Ok(None);
        };
        let mut expires = None;
        let mut signature = None;
        for field in query.split('&') {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let slot = match name {
                "expires" => &mut expires,
                "sig" => &mut signature,
                _ => continue,
            };
            if slot.replace(value).is_some() {
                return Err(());
            }
        }
        let expires = expires.ok_or(())?;
        if expires.is_empty() || expires.len() > 20 || !expires.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(());
        }
        let timestamp = expires.parse::<u64>().map_err(|_| ())?;
        if timestamp.to_string() != expires
            || now.saturating_sub(*skew) > timestamp
            || timestamp.saturating_sub(now) > *ttl
        {
            return Err(());
        }
        let signature = signature.ok_or(())?;
        if signature.len() != 43 {
            return Err(());
        }
        let decoded = URL_SAFE_NO_PAD.decode(signature).map_err(|_| ())?;
        if decoded.len() != 32 {
            return Err(());
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| ())?;
        mac.update(identity.as_bytes());
        mac.update(b"\n");
        mac.update(expires.as_bytes());
        mac.verify_slice(&decoded).map_err(|_| ())?;
        Ok(Some(Grant {
            query: format!("expires={expires}&sig={signature}"),
        }))
    }
}
/// Public HLS stream identity owns its master and all rendition children.
pub(crate) fn hls_policies(
    config: Option<&crate::hls::HlsConfig>,
) -> Result<BTreeMap<String, Policy>, Error> {
    let mut policies = BTreeMap::new();
    if let Some(config) = config {
        if config.listener_auth.len() > 64 {
            return Err(Error::Configuration("hls.listener_auth: too many policies"));
        }
        for (path, auth) in &config.listener_auth {
            let scope = format!("hls.listener_auth[{path:?}]");
            if canonical_path(path).map_err(|e| e.context(scope.clone()))? != *path
                || !path.starts_with("/hls/")
                || path.split('/').count() != 3
                || !path[5..]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || path.len() > 69
            {
                return Err(Error::validation(
                    scope,
                    "scope must be a canonical /hls/STREAM path",
                ));
            }
            policies.insert(
                path.clone(),
                Policy::build(auth)
                    .map_err(|e| e.context(format!("hls.listener_auth[{path:?}]")))?,
            );
        }
    }
    Ok(policies)
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
    fn query(path: &str, expires: u64) -> Result<String, Box<dyn std::error::Error>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(KEY)?;
        mac.update(format!("{path}\n{expires}").as_bytes());
        Ok(format!(
            "expires={expires}&sig={}",
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        ))
    }
    #[test]
    fn vector_boundaries_and_scope() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            key: KEY.to_vec(),
            ttl: 100,
            skew: 0,
        };
        let q = query("/private-radio", 1791504000)?;
        assert_eq!(
            q,
            "expires=1791504000&sig=VFu-3J9JLyvyAbZwMz_upmhVy0BouocqUWFd4ADtedY"
        );
        for now in [1791503900, 1791504000] {
            assert!(policy.verify_at("/private-radio", &q, now).is_ok());
        }
        for now in [1791503899, 1791504001] {
            assert!(policy.verify_at("/private-radio", &q, now).is_err());
        }
        assert!(policy.verify_at("/other", &q, 1791504000).is_err());
        let skew = Policy::Signed {
            key: KEY.to_vec(),
            ttl: 100,
            skew: 30,
        };
        assert!(skew.verify_at("/private-radio", &q, 1791504030).is_ok());
        assert!(skew.verify_at("/private-radio", &q, 1791504031).is_err());
        assert!(
            policy
                .verify_at("/private-radio", &query("/private-radio", u64::MAX)?, 1)
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn malformed_duplicates_and_unknown_fields() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            key: KEY.to_vec(),
            ttl: 100,
            skew: 0,
        };
        let good = query("/a", 100)?;
        for bad in [
            "",
            "sig=",
            "expires=",
            "expires=abc",
            "expires=-1",
            "expires=0100",
            "expires=18446744073709551616",
            "expires=100&sig=bad",
        ] {
            assert!(policy.verify_at("/a", bad, 100).is_err());
        }
        for suffix in ["&sig=x", "&expires=100", "&expires=101", "&sig="] {
            assert!(
                policy
                    .verify_at("/a", &(good.clone() + suffix), 100)
                    .is_err()
            );
        }
        assert!(
            policy
                .verify_at("/a", &(good + "&unrelated=yes"), 100)
                .is_ok()
        );
        assert!(Policy::None.verify_at("/a", "", 100).is_ok());
        Ok(())
    }
    #[test]
    fn secret_bounds_newlines_and_config_validation() -> Result<(), Box<dyn std::error::Error>> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let path =
            std::env::temp_dir().join(format!("quikcast-key-unit-{}", u64::from_le_bytes(id)));
        let config = ListenerAuthConfig::SignedUrl {
            secret_file: path.clone(),
            max_ttl_seconds: 86400,
            clock_skew_seconds: 0,
        };
        for ending in [b"".as_slice(), b"\n", b"\r\n"] {
            std::fs::write(&path, [KEY, ending].concat())?;
            let policy = Policy::build(&config)?;
            assert!(policy.verify_at("/a", &query("/a", 100)?, 100).is_ok());
        }
        // Space bytes are preserved, not trimmed as text.
        std::fs::write(&path, [KEY, b" "].concat())?;
        assert!(
            Policy::build(&config)?
                .verify_at("/a", &query("/a", 100)?, 100)
                .is_err()
        );
        for length in [0, 1, 31, 4097, 10000] {
            std::fs::write(&path, vec![b'x'; length])?;
            assert!(Policy::build(&config).is_err());
        }
        std::fs::remove_file(&path)?;
        assert!(Policy::build(&config).is_err());
        for text in [
            "type='basic'",
            "type='none'\nsecret_file='x'",
            "type='signed_url'",
            "type='signed_url'\nsecret='inline'",
        ] {
            assert!(toml::from_str::<ListenerAuthConfig>(text).is_err());
        }
        for (ttl, skew) in [(0, 0), (604801, 0), (1, 61)] {
            assert!(
                Policy::build(&ListenerAuthConfig::SignedUrl {
                    secret_file: path.clone(),
                    max_ttl_seconds: ttl,
                    clock_skew_seconds: skew
                })
                .is_err()
            );
        }
        Ok(())
    }
    #[test]
    fn invalid_mac_and_canonical_encoding() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            key: KEY.to_vec(),
            ttl: 100,
            skew: 0,
        };
        let q = query("/a", 100)?;
        let (prefix, sig) = q.split_once("sig=").ok_or("signature")?;
        let mut decoded = URL_SAFE_NO_PAD.decode(sig)?;
        decoded[0] ^= 1;
        assert!(
            policy
                .verify_at(
                    "/a",
                    &format!("{prefix}sig={}", URL_SAFE_NO_PAD.encode(decoded)),
                    100
                )
                .is_err()
        );
        for sig in [
            "x".repeat(10000),
            "!".repeat(43),
            format!("{sig}="),
            sig[..42].to_owned(),
        ] {
            assert!(
                policy
                    .verify_at("/a", &format!("{prefix}sig={sig}"), 100)
                    .is_err()
            );
        }
        Ok(())
    }
}
