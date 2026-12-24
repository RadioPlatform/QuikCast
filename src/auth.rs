use base64::{Engine, engine::general_purpose::STANDARD};
use http::HeaderValue;
use subtle::{Choice, ConstantTimeEq};

use crate::error::Error;

// Fixed padded representations compare the secret contents and length in constant time.
// No password hashing/storage scheme is introduced for machine credentials.
pub(crate) struct Credential {
    username: [u8; 64],
    username_len: u16,
    secret: [u8; 512],
    secret_len: u16,
}

impl Credential {
    pub(crate) fn new(username: &str, secret: &[u8]) -> Result<Self, Error> {
        if username.is_empty()
            || username.len() > 64
            || username.contains(':')
            || username.bytes().any(|b| !b.is_ascii_graphic())
        {
            return Err(Error::validation(
                "username",
                "must contain 1..=64 printable non-space bytes without colon",
            ));
        }
        if !(16..=512).contains(&secret.len()) {
            return Err(Error::validation("secret", "must contain 16..=512 bytes"));
        }
        let mut result = Self {
            username: [0; 64],
            username_len: username.len() as u16,
            secret: [0; 512],
            secret_len: secret.len() as u16,
        };
        result.username[..username.len()].copy_from_slice(username.as_bytes());
        result.secret[..secret.len()].copy_from_slice(secret);
        Ok(result)
    }

    pub(crate) fn same_secret(&self, other: &Self) -> bool {
        bool::from(self.secret.ct_eq(&other.secret) & self.secret_len.ct_eq(&other.secret_len))
    }

    pub(crate) fn accepts(&self, value: Option<&HeaderValue>) -> bool {
        self.compare(value)
            .is_some_and(|(user, secret)| bool::from(user & secret))
    }

    /// Whether the request signs in as this user, right password or not. Only such a
    /// request can be guessing the password.
    pub(crate) fn names_user(&self, value: Option<&HeaderValue>) -> bool {
        self.compare(value)
            .is_some_and(|(user, _)| bool::from(user))
    }

    /// Whether the user name and the secret match; `None` without usable Basic credentials.
    fn compare(&self, value: Option<&HeaderValue>) -> Option<(Choice, Choice)> {
        let (scheme, encoded) = value?.to_str().ok()?.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") || encoded.len() > 1368 {
            return None;
        }
        let mut decoded = [0_u8; 1024];
        let length = STANDARD.decode_slice(encoded, &mut decoded).ok()?;
        let separator = decoded[..length].iter().position(|b| *b == b':')?;
        let password = &decoded[separator + 1..length];
        if separator > 64 || password.len() > 512 {
            return None;
        }
        let mut user = [0_u8; 64];
        let mut secret = [0_u8; 512];
        user[..separator].copy_from_slice(&decoded[..separator]);
        secret[..password.len()].copy_from_slice(password);
        Some((
            self.username.ct_eq(&user) & self.username_len.ct_eq(&(separator as u16)),
            self.secret.ct_eq(&secret) & self.secret_len.ct_eq(&(password.len() as u16)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_scope_lengths_and_password_colons() -> Result<(), Box<dyn std::error::Error>> {
        let secret = b"0123456789abcdef:machine";
        let credential = Credential::new("source", secret)?;
        for (user, password, accepted) in [
            ("source", secret.as_slice(), true),
            ("other", secret.as_slice(), false),
            ("source", b"0123456789abcdef".as_slice(), false),
        ] {
            let value = HeaderValue::from_str(&format!(
                "Basic {}",
                STANDARD.encode([user.as_bytes(), b":", password].concat())
            ))?;
            assert_eq!(credential.accepts(Some(&value)), accepted);
        }
        assert!(!credential.accepts(None));
        assert!(!credential.accepts(Some(&HeaderValue::from_static("Basic !bad"))));
        Ok(())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2048))]
        #[test]
        fn arbitrary_authorization_never_accepts_another_secret(value in "[a-zA-Z0-9+/= :]{0,1600}") {
            let credential = Credential::new("source", b"0123456789abcdef").map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?;
            if let Ok(header) = HeaderValue::from_str(&value) && credential.accepts(Some(&header)) {
                    let decoded = value.split_once(' ').and_then(|(_, encoded)| STANDARD.decode(encoded).ok());
                    proptest::prop_assert_eq!(decoded.as_deref(), Some(b"source:0123456789abcdef".as_slice()));
            }
        }
    }
}

/// A bounded, padded machine token. Configuration must supply a generated secret.
pub(crate) struct Bearer {
    bytes: [u8; 512],
    length: u16,
}
impl Bearer {
    pub(crate) fn new(token: &[u8]) -> Result<Self, Error> {
        if !(32..=512).contains(&token.len()) || token.iter().any(|b| !b.is_ascii_graphic()) {
            return Err(Error::Configuration(
                "management token must contain 32..512 printable non-space bytes",
            ));
        }
        let mut result = Self {
            bytes: [0; 512],
            length: token.len() as u16,
        };
        result.bytes[..token.len()].copy_from_slice(token);
        Ok(result)
    }
    pub(crate) fn accepts(&self, headers: &http::HeaderMap) -> bool {
        if headers.get_all("authorization").iter().count() != 1 {
            return false;
        }
        let Some(value) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
            return false;
        };
        if value.len() > 519 {
            return false;
        }
        let Some((scheme, token)) = value.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer")
            || token.len() > 512
            || token.bytes().any(|b| !b.is_ascii_graphic())
        {
            return false;
        }
        let mut candidate = [0; 512];
        candidate[..token.len()].copy_from_slice(token.as_bytes());
        bool::from(self.bytes.ct_eq(&candidate) & self.length.ct_eq(&(token.len() as u16)))
    }
}

#[cfg(test)]
mod bearer_tests {
    use super::*;
    #[test]
    fn bounds_duplicates_and_constant_time_candidates() -> Result<(), Box<dyn std::error::Error>> {
        let token = b"0123456789abcdef0123456789abcdef";
        let bearer = Bearer::new(token)?;
        assert!(Bearer::new(b"short").is_err());
        assert!(Bearer::new(&[b'x'; 513]).is_err());
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "authorization",
            "bearer 0123456789abcdef0123456789abcdef".parse()?,
        );
        assert!(bearer.accepts(&headers));
        headers.append("authorization", "Bearer another".parse()?);
        assert!(!bearer.accepts(&headers));
        for len in [0, 1, 31, 32, 33, 512, 513, 10000] {
            headers.clear();
            headers.insert(
                "authorization",
                format!("Bearer {}", "x".repeat(len)).parse()?,
            );
            assert!(!bearer.accepts(&headers));
        }
        Ok(())
    }
}
