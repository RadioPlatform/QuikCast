use base64::{Engine, engine::general_purpose::STANDARD};
use http::HeaderValue;
use subtle::ConstantTimeEq;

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
            || !(16..=512).contains(&secret.len())
        {
            return Err(Error::Configuration(
                "invalid machine credential lengths or username",
            ));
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
        let Some(value) = value.and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some((scheme, encoded)) = value.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("basic") || encoded.len() > 1368 {
            return false;
        }
        let mut decoded = [0_u8; 1024];
        let Ok(length) = STANDARD.decode_slice(encoded, &mut decoded) else {
            return false;
        };
        let Some(separator) = decoded[..length].iter().position(|b| *b == b':') else {
            return false;
        };
        let password = &decoded[separator + 1..length];
        if separator > 64 || password.len() > 512 {
            return false;
        }
        let mut user = [0_u8; 64];
        let mut secret = [0_u8; 512];
        user[..separator].copy_from_slice(&decoded[..separator]);
        secret[..password.len()].copy_from_slice(password);
        bool::from(
            self.username.ct_eq(&user)
                & self.secret.ct_eq(&secret)
                & self.username_len.ct_eq(&(separator as u16))
                & self.secret_len.ct_eq(&(password.len() as u16)),
        )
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
