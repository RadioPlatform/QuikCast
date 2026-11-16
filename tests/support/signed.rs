use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
pub fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
pub fn query(key: &[u8], path: &str, expires: u64) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
    mac.update(format!("{path}\n{expires}").as_bytes());
    Ok(format!(
        "expires={expires}&sig={}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    ))
}
pub struct KeyFile(pub PathBuf);
impl KeyFile {
    pub fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let file = Self(std::env::temp_dir().join(format!(
            "quikcast-signed-{}-{}",
            std::process::id(),
            u64::from_le_bytes(id)
        )));
        std::fs::write(&file.0, KEY)?;
        Ok(file)
    }
    #[allow(dead_code)] // Shared helper: not every integration target configures mounts directly.
    pub fn config(&self) -> quikcast::config::ListenerAuthConfig {
        quikcast::config::ListenerAuthConfig::SignedUrl {
            secret_file: self.0.clone(),
            max_ttl_seconds: 100,
            clock_skew_seconds: 0,
            previous_secret_files: Vec::new(),
            bind_ip: false,
        }
    }
}
impl Drop for KeyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
