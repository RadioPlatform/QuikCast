use crate::{auth::Credential, config::MountConfig, error::Error};
use serde::Deserialize;
use std::path::PathBuf;
pub(crate) const PLAYLIST_CAP: usize = 256 * 1024;

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HlsConfig {
    /// Serve HLS playlists (`master.m3u8`, `index.m3u8`).
    pub hls: bool,
    /// Serve MPEG-DASH manifests (`manifest.mpd`).
    pub dash: bool,
    pub listener_auth: std::collections::BTreeMap<String, crate::config::ListenerAuthConfig>,
    pub username: String,
    pub secret: Option<String>,
    pub secret_file: Option<PathBuf>,
    pub max_streams: usize,
    pub renditions_per_stream: usize,
    pub max_renditions: usize,
    pub max_segment_bytes: usize,
    pub max_segments: usize,
    pub max_uploads: usize,
    pub rendition_budget: usize,
    pub allocation_budget: usize,
    pub cors_origin: Option<String>,
    pub directory: Option<PathBuf>,
    pub directory_listener_window_secs: u64,
    pub directory_session_timeout_secs: u64,
}
impl HlsConfig {
    /// The part of the configuration a running instance cannot change: capacities and
    /// the served directory. Credentials, CORS and listener auth reload and are dropped.
    pub(crate) fn fixed_part(&self) -> Self {
        let mut config = self.clone();
        config.listener_auth.clear();
        config.secret = None;
        config.secret_file = None;
        config.username = String::new();
        config.cors_origin = None;
        config
    }
}
impl Default for HlsConfig {
    fn default() -> Self {
        Self {
            hls: true,
            dash: true,
            username: "hls".into(),
            listener_auth: Default::default(),
            secret: None,
            secret_file: None,
            max_streams: 16,
            renditions_per_stream: 8,
            max_renditions: 64,
            max_segment_bytes: 2 * 1024 * 1024,
            max_segments: 1024,
            max_uploads: 4,
            rendition_budget: 128 * 1024 * 1024,
            allocation_budget: 512 * 1024 * 1024,
            cors_origin: None,
            directory: None,
            directory_listener_window_secs: 60,
            directory_session_timeout_secs: 30,
        }
    }
}
impl HlsConfig {
    /// The ingest credential; `None` when only directory serving is configured.
    pub(crate) fn ingest_credential(&self) -> Result<Option<Credential>, Error> {
        if self.directory.is_some() && self.secret.is_none() && self.secret_file.is_none() {
            return Ok(None);
        }
        self.credential().map(Some)
    }
    fn credential(&self) -> Result<Credential, Error> {
        MountConfig {
            path: String::new(),
            fallback: None,
            username: self.username.clone(),
            secret: self.secret.clone(),
            secret_file: self.secret_file.clone(),
            listener_limit: None,
            access: None,
            source_access: None,
            charset: None,
            max_listener_duration: 0,
            hide_listener_count: false,
            max_bitrate_kbps: None,
            fallback_when_full: false,
            silence: None,
            silence_format: None,
            silence_file: None,
            description: None,
            genre: None,
            intro: None,
            headers: Default::default(),
            listener_auth: Default::default(),
        }
        .credential()
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if !self.hls && !self.dash {
            return Err(Error::Configuration(
                "adaptive: hls and dash cannot both be false",
            ));
        }
        // Check in the original order so bounded segment sizes precede budget arithmetic.
        if !(1..=64).contains(&self.max_streams) {
            return Err(Error::validation("max_streams", "must be 1..=64"));
        }
        if !(1..=16).contains(&self.renditions_per_stream) {
            return Err(Error::validation("renditions_per_stream", "must be 1..=16"));
        }
        if !(1..=128).contains(&self.max_renditions) {
            return Err(Error::validation("max_renditions", "must be 1..=128"));
        }
        if !(188..=16 * 1024 * 1024).contains(&self.max_segment_bytes) {
            return Err(Error::validation(
                "max_segment_bytes",
                "must be 188..=16777216 bytes",
            ));
        }
        if !(16..=4096).contains(&self.max_segments) {
            return Err(Error::validation("max_segments", "must be 16..=4096"));
        }
        if !(1..=16).contains(&self.max_uploads) {
            return Err(Error::validation("max_uploads", "must be 1..=16"));
        }
        if self.rendition_budget > self.allocation_budget {
            return Err(Error::validation(
                "rendition_budget",
                "must not exceed allocation_budget",
            ));
        }
        if self.allocation_budget > 4 * 1024 * 1024 * 1024_usize {
            return Err(Error::validation(
                "allocation_budget",
                "must not exceed 4 GiB",
            ));
        }
        if self.rendition_budget < 8 * (self.max_segment_bytes + 128) + 4 * PLAYLIST_CAP {
            return Err(Error::validation(
                "rendition_budget",
                "cannot cover eight segments plus four playlists",
            ));
        }
        if let Some(directory) = &self.directory {
            if self.secret.is_some() && self.secret_file.is_some() {
                return Err(Error::Configuration(
                    "specify at most one HLS secret or secret_file",
                ));
            }
            if !(5..=3600).contains(&self.directory_listener_window_secs) {
                return Err(Error::validation(
                    "directory_listener_window_secs",
                    "must be 5..=3600",
                ));
            }
            if !(5..=3600).contains(&self.directory_session_timeout_secs) {
                return Err(Error::validation(
                    "directory_session_timeout_secs",
                    "must be 5..=3600",
                ));
            }
            if !directory.is_dir() {
                return Err(Error::validation(
                    "directory",
                    format!("{} is not an existing directory", directory.display()),
                ));
            }
            if let Err(error) = std::fs::read_dir(directory) {
                return Err(Error::validation(
                    "directory",
                    format!("{} is not readable: {error}", directory.display()),
                ));
            }
        } else if self.secret.is_some() == self.secret_file.is_some() {
            return Err(Error::Configuration(
                "specify one HLS secret or secret_file",
            ));
        }
        if let Some(origin) = &self.cors_origin
            && (origin.len() > 256
                || origin.is_empty()
                || (origin != "*"
                    && !origin.starts_with("https://")
                    && !origin.starts_with("http://"))
                || origin
                    .bytes()
                    .any(|b| b <= 32 || b >= 127 || matches!(b, b'"' | b',')))
        {
            return Err(Error::Configuration("cors_origin: invalid HLS CORS origin"));
        }
        if let Some(origin) = &self.cors_origin
            && origin != "*"
        {
            let uri: http::Uri = origin
                .parse()
                .map_err(|e| Error::caused("cors_origin: invalid HLS CORS origin", e))?;
            let scheme = uri.scheme_str().ok_or(Error::Configuration(
                "cors_origin: HLS CORS origin requires scheme",
            ))?;
            let authority = uri.authority().ok_or(Error::Configuration(
                "cors_origin: HLS CORS origin requires authority",
            ))?;
            if !matches!(scheme, "http" | "https")
                || authority.as_str().contains('@')
                || format!("{scheme}://{authority}") != *origin
            {
                return Err(Error::Configuration(
                    "cors_origin: HLS CORS origin must be an exact origin",
                ));
            }
        }
        Ok(())
    }
}
