//! Stateless capability verification. Keys live only in immutable admission snapshots.
use crate::{error::Error, protocol::canonical_path, url_auth::UrlAuth};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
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
        /// Older keys that still verify links, so a key can be rotated without breaking issued links.
        #[serde(default)]
        previous_secret_files: Vec<PathBuf>,
        /// Sign the listener's IP address too, so a link only works from the address it was issued for.
        #[serde(default)]
        bind_ip: bool,
    },
    /// Ask the operator's application, as Icecast's URL authentication does. Mounts only.
    Url {
        listener_add: String,
        #[serde(default)]
        listener_remove: Option<String>,
        /// HTTP Basic credentials Quikcast sends, so the application knows who is calling.
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        secret_file: Option<PathBuf>,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
        #[serde(default = "default_max_pending")]
        max_pending: usize,
    },
}
fn default_timeout_ms() -> u64 {
    3000
}
fn default_max_pending() -> usize {
    64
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
        if let Self::SignedUrl {
            secret_file,
            previous_secret_files,
            ..
        } = self
        {
            *secret_file = parent.join(&*secret_file);
            for file in previous_secret_files {
                *file = parent.join(&*file);
            }
        }
        if let Self::Url {
            secret_file: Some(file),
            ..
        } = self
        {
            *file = parent.join(&*file);
        }
    }
}
#[derive(Default)]
pub(crate) enum Policy {
    #[default]
    None,
    Signed {
        /// The current key first, then any previous keys.
        keys: Vec<Vec<u8>>,
        ttl: u64,
        skew: u64,
        bind_ip: bool,
    },
    Url(Arc<UrlAuth>),
}
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Info {
    None,
    SignedUrl {
        max_ttl_seconds: u64,
        clock_skew_seconds: u64,
        previous_keys: usize,
        bind_ip: bool,
    },
    Url {
        timeout_ms: u64,
        listener_remove: bool,
    },
}
/// Only canonical, validated auth fields are ever propagated into playlists.
pub(crate) struct Grant {
    pub query: String,
    /// The decoded signature, which identifies the link for revocation.
    pub signature: [u8; 32],
}
impl Policy {
    /// Whether anyone may listen without a signed link.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, Self::None)
    }
    /// The application to ask, when listeners are authenticated by URL.
    pub(crate) fn url(&self) -> Option<&Arc<UrlAuth>> {
        match self {
            Self::Url(auth) => Some(auth),
            _ => None,
        }
    }
    fn build_url(config: &ListenerAuthConfig) -> Result<Self, Error> {
        let ListenerAuthConfig::Url {
            listener_add,
            listener_remove,
            username,
            secret_file,
            timeout_ms,
            max_pending,
        } = config
        else {
            return Ok(Self::None);
        };
        if !(100..=30000).contains(timeout_ms) {
            return Err(Error::validation("timeout_ms", "must be 100..=30000"));
        }
        if !(1..=1024).contains(max_pending) {
            return Err(Error::validation("max_pending", "must be 1..=1024"));
        }
        let authorization = match (username, secret_file) {
            (None, None) => None,
            (Some(username), Some(file)) => {
                let mut value = username.clone().into_bytes();
                value.push(b':');
                value.extend(crate::secrets::read(file, "secret_file", 4096)?);
                let mut header =
                    http::HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(value)))
                        .map_err(|_| {
                            Error::validation("secret_file", "cannot be sent in a header")
                        })?;
                header.set_sensitive(true);
                Some(header)
            }
            _ => {
                return Err(Error::validation(
                    "username",
                    "set both username and secret_file, or neither",
                ));
            }
        };
        Ok(Self::Url(Arc::new(UrlAuth::new(
            listener_add,
            listener_remove.as_deref(),
            authorization,
            std::time::Duration::from_millis(*timeout_ms),
            *max_pending,
        )?)))
    }
    pub(crate) fn build(config: &ListenerAuthConfig) -> Result<Self, Error> {
        if matches!(config, ListenerAuthConfig::Url { .. }) {
            return Self::build_url(config);
        }
        let ListenerAuthConfig::SignedUrl {
            secret_file,
            max_ttl_seconds,
            clock_skew_seconds,
            previous_secret_files,
            bind_ip,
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
        if previous_secret_files.len() > 4 {
            return Err(Error::validation(
                "previous_secret_files",
                "at most 4 previous keys",
            ));
        }
        let mut keys: Vec<Vec<u8>> = Vec::with_capacity(1 + previous_secret_files.len());
        for (field, file) in std::iter::once(("secret_file", secret_file)).chain(
            previous_secret_files
                .iter()
                .map(|f| ("previous_secret_files", f)),
        ) {
            let key = crate::secrets::read(file, field, 4096)?;
            if !(32..=4096).contains(&key.len()) {
                return Err(Error::validation(
                    field,
                    format!(
                        "{}: listener signing secret must be 32..=4096 bytes",
                        file.display()
                    ),
                ));
            }
            if keys.contains(&key) {
                return Err(Error::validation(
                    field,
                    format!("{}: duplicates another signing key", file.display()),
                ));
            }
            keys.push(key);
        }
        Ok(Self::Signed {
            keys,
            ttl: *max_ttl_seconds,
            skew: *clock_skew_seconds,
            bind_ip: *bind_ip,
        })
    }
    pub(crate) fn info(&self) -> Info {
        match self {
            Self::None => Info::None,
            Self::Url(auth) => Info::Url {
                timeout_ms: u64::try_from(auth.timeout.as_millis()).unwrap_or(u64::MAX),
                listener_remove: auth.notifies_removal(),
            },
            Self::Signed {
                keys,
                ttl,
                skew,
                bind_ip,
            } => Info::SignedUrl {
                max_ttl_seconds: *ttl,
                clock_skew_seconds: *skew,
                previous_keys: keys.len() - 1,
                bind_ip: *bind_ip,
            },
        }
    }
    /// `client_ip` is the real listener address; it is only consulted when `bind_ip` is on.
    pub(crate) fn verify(
        &self,
        identity: &str,
        query: &str,
        client_ip: Option<IpAddr>,
    ) -> Result<Option<Grant>, ()> {
        if matches!(self, Self::None) {
            return Ok(None);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ())?
            .as_secs();
        self.verify_at(identity, query, now, client_ip)
    }
    fn verify_at(
        &self,
        identity: &str,
        query: &str,
        now: u64,
        client_ip: Option<IpAddr>,
    ) -> Result<Option<Grant>, ()> {
        let Self::Signed {
            keys,
            ttl,
            skew,
            bind_ip,
        } = self
        else {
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
        // An address-bound link signs `identity\nexpires\nip`; an unbound one stops after expires.
        let ip = if *bind_ip {
            Some(client_ip.ok_or(())?.to_canonical().to_string())
        } else {
            None
        };
        // Every key is tried, with no early exit between them, so timing does not reveal which matched.
        let mut accepted = false;
        for key in keys {
            let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| ())?;
            mac.update(identity.as_bytes());
            mac.update(b"\n");
            mac.update(expires.as_bytes());
            if let Some(ip) = &ip {
                mac.update(b"\n");
                mac.update(ip.as_bytes());
            }
            accepted |= mac.verify_slice(&decoded).is_ok();
        }
        if !accepted {
            return Err(());
        }
        let signature_bytes: [u8; 32] = decoded.as_slice().try_into().map_err(|_| ())?;
        Ok(Some(Grant {
            query: format!("expires={expires}&sig={signature}"),
            signature: signature_bytes,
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
            if matches!(auth, ListenerAuthConfig::Url { .. }) {
                return Err(Error::validation(
                    scope,
                    "url authentication is for mounts; protect HLS with signed_url",
                ));
            }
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
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: false,
        };
        let q = query("/private-radio", 1791504000)?;
        assert_eq!(
            q,
            "expires=1791504000&sig=VFu-3J9JLyvyAbZwMz_upmhVy0BouocqUWFd4ADtedY"
        );
        for now in [1791503900, 1791504000] {
            assert!(policy.verify_at("/private-radio", &q, now, None).is_ok());
        }
        for now in [1791503899, 1791504001] {
            assert!(policy.verify_at("/private-radio", &q, now, None).is_err());
        }
        assert!(policy.verify_at("/other", &q, 1791504000, None).is_err());
        let skew = Policy::Signed {
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 30,
            bind_ip: false,
        };
        assert!(
            skew.verify_at("/private-radio", &q, 1791504030, None)
                .is_ok()
        );
        assert!(
            skew.verify_at("/private-radio", &q, 1791504031, None)
                .is_err()
        );
        assert!(
            policy
                .verify_at(
                    "/private-radio",
                    &query("/private-radio", u64::MAX)?,
                    1,
                    None
                )
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn malformed_duplicates_and_unknown_fields() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: false,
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
            assert!(policy.verify_at("/a", bad, 100, None).is_err());
        }
        for suffix in ["&sig=x", "&expires=100", "&expires=101", "&sig="] {
            assert!(
                policy
                    .verify_at("/a", &(good.clone() + suffix), 100, None)
                    .is_err()
            );
        }
        assert!(
            policy
                .verify_at("/a", &(good + "&unrelated=yes"), 100, None)
                .is_ok()
        );
        assert!(Policy::None.verify_at("/a", "", 100, None).is_ok());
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
            previous_secret_files: Vec::new(),
            bind_ip: false,
        };
        for ending in [b"".as_slice(), b"\n", b"\r\n"] {
            std::fs::write(&path, [KEY, ending].concat())?;
            let policy = Policy::build(&config)?;
            assert!(
                policy
                    .verify_at("/a", &query("/a", 100)?, 100, None)
                    .is_ok()
            );
        }
        // Space bytes are preserved, not trimmed as text.
        std::fs::write(&path, [KEY, b" "].concat())?;
        assert!(
            Policy::build(&config)?
                .verify_at("/a", &query("/a", 100)?, 100, None)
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
                    clock_skew_seconds: skew,
                    previous_secret_files: Vec::new(),
                    bind_ip: false,
                })
                .is_err()
            );
        }
        Ok(())
    }
    #[test]
    fn invalid_mac_and_canonical_encoding() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: false,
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
                    100,
                    None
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
                    .verify_at("/a", &format!("{prefix}sig={sig}"), 100, None)
                    .is_err()
            );
        }
        Ok(())
    }

    fn ip_query(
        key: &[u8],
        path: &str,
        expires: u64,
        ip: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
        mac.update(format!("{path}\n{expires}\n{ip}").as_bytes());
        Ok(format!(
            "expires={expires}&sig={}",
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        ))
    }
    #[test]
    fn previous_keys_still_verify() -> Result<(), Box<dyn std::error::Error>> {
        let new_key = b"rotated-signing-key-0123456789abcdef".to_vec();
        let rotated = Policy::Signed {
            keys: vec![new_key.clone(), KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: false,
        };
        // A link signed with the old key still works during rollover.
        assert!(
            rotated
                .verify_at("/a", &query("/a", 100)?, 100, None)
                .is_ok()
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(&new_key)?;
        mac.update(b"/a\n100");
        let fresh = format!(
            "expires=100&sig={}",
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        );
        assert!(rotated.verify_at("/a", &fresh, 100, None).is_ok());
        // Once the old key is dropped, its links stop working.
        let retired = Policy::Signed {
            keys: vec![new_key],
            ttl: 100,
            skew: 0,
            bind_ip: false,
        };
        assert!(
            retired
                .verify_at("/a", &query("/a", 100)?, 100, None)
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn bound_links_only_work_from_their_address() -> Result<(), Box<dyn std::error::Error>> {
        let policy = Policy::Signed {
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: true,
        };
        let v4: IpAddr = "203.0.113.7".parse()?;
        let v6: IpAddr = "2001:db8::1".parse()?;
        let q4 = ip_query(KEY, "/a", 100, "203.0.113.7")?;
        let q6 = ip_query(KEY, "/a", 100, "2001:db8::1")?;
        assert!(policy.verify_at("/a", &q4, 100, Some(v4)).is_ok());
        assert!(policy.verify_at("/a", &q6, 100, Some(v6)).is_ok());
        // IPv4-mapped IPv6 peers are the same listener as their IPv4 address.
        assert!(
            policy
                .verify_at("/a", &q4, 100, Some("::ffff:203.0.113.7".parse()?))
                .is_ok()
        );
        // Another address, an unknown address, and an unbound signature are all refused.
        assert!(
            policy
                .verify_at("/a", &q4, 100, Some("203.0.113.8".parse()?))
                .is_err()
        );
        assert!(policy.verify_at("/a", &q4, 100, Some(v6)).is_err());
        assert!(policy.verify_at("/a", &q4, 100, None).is_err());
        assert!(
            policy
                .verify_at("/a", &query("/a", 100)?, 100, Some(v4))
                .is_err()
        );
        // A bound signature is not accepted by a policy that does not bind.
        let open = Policy::Signed {
            keys: vec![KEY.to_vec()],
            ttl: 100,
            skew: 0,
            bind_ip: false,
        };
        assert!(open.verify_at("/a", &q4, 100, Some(v4)).is_err());
        Ok(())
    }
}
