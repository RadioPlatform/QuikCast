use serde::{
    Deserialize, Deserializer,
    de::{Error as _, SeqAccess, Visitor},
};
use std::{fmt, marker::PhantomData};

pub(super) fn bounded<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Items<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Items<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("at most 256 typed references")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = sequence.next_element()? {
                if items.len() == 256 {
                    return Err(A::Error::custom("reference limit"));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(Items(PhantomData))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RenditionInput {
    #[serde(default)]
    pub format: super::format::Format,
    pub target_duration: u32,
    pub window_segments: usize,
    pub bandwidth: u32,
    #[serde(deserialize_with = "codec_text")]
    pub codecs: String,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    pub sequence: u64,
    pub duration_ms: u32,
    #[serde(default)]
    pub discontinuity: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Publication {
    #[serde(default)]
    pub initialization: Option<u64>,
    pub expected_revision: u64,
    #[serde(deserialize_with = "bounded")]
    pub segments: Vec<Reference>,
    #[serde(default)]
    pub end: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Master {
    pub expected_revision: u64,
    #[serde(deserialize_with = "bounded")]
    pub renditions: Vec<Identity>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Revision {
    pub expected_revision: u64,
}
pub(super) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn text<'de, D: Deserializer<'de>>(d: D, max: usize) -> Result<String, D::Error> {
    struct Text(usize);
    impl Visitor<'_> for Text {
        type Value = String;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("bounded text")
        }
        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<String, E> {
            if value.len() > self.0 {
                return Err(E::custom("text limit"));
            }
            Ok(value.to_owned())
        }
    }
    d.deserialize_str(Text(max))
}
fn codec_text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    text(d, 128)
}
pub(super) struct Identity(pub String);
impl<'de> Deserialize<'de> for Identity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = text(d, 64)?;
        if !identifier(&value) {
            return Err(D::Error::custom("invalid identity"));
        }
        Ok(Self(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptions_are_typed_and_bounded() {
        let refs = (0..257)
            .map(|i| format!("{{\"sequence\":{i},\"duration_ms\":2000}}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(
            serde_json::from_str::<Publication>(&format!(
                "{{\"expected_revision\":0,\"segments\":[{refs}]}}"
            ))
            .is_err()
        );
        assert!(
            serde_json::from_str::<Publication>(
                "{\"expected_revision\":0,\"segments\":[],\"m3u8\":\"injection\"}"
            )
            .is_err()
        );
        assert!(!identifier("../bad"));
        assert!(!identifier("a%2fb"));
        assert!(identifier("station-01"));
    }
}
