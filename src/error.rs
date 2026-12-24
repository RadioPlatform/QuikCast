use http::StatusCode;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O failure: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Configuration(&'static str),
    #[error("TOML syntax/schema error{location}: {source}")]
    Toml {
        location: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("{context}: {source}")]
    ConfigContext {
        context: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("{path}: {message}")]
    ConfigValidation { path: String, message: String },
    #[error("invalid access configuration: {0}")]
    AccessConfiguration(String),
    #[error("configuration change requires restart: {0}")]
    RestartRequired(&'static str),
    #[error("malformed request")]
    MalformedRequest,
    #[error("request headers exceed the limit")]
    HeadersTooLarge,
    #[error("request header deadline exceeded")]
    HeaderTimeout,
    #[error("authentication required")]
    Unauthorized,
    /// Too many failed logins from this client; it may try again after this many seconds.
    #[error("too many failed authentication attempts")]
    TooManyFailures(u64),
    #[error("source access forbidden")]
    SourceAccessDenied,
    #[error("source bitrate exceeds the limit for this mount")]
    BitrateLimit,
    #[error("not found")]
    NotFound,
    #[error("a source already owns this mount")]
    DuplicateSource,
    #[error("HLS publication or identity conflict")]
    HlsConflict,
    #[error("relay control revision or identity conflict")]
    RelayConflict,
    #[error("finite request exceeds its byte ceiling")]
    BodyTooLarge,
    #[error("capacity exhausted")]
    CapacityExhausted,
    #[error("mount listener limit reached")]
    ListenerLimitReached,
    #[error("malformed encoded media framing")]
    MalformedMedia,
    #[error("FLAC {0} exceeds configured byte ceiling")]
    FlacLimit(&'static str),
    #[error("unsupported encoded audio format")]
    UnsupportedMedia,
    #[error("unsupported expectation")]
    ExpectationFailed,
    #[error("service is shutting down")]
    ShuttingDown,
    #[error("server is draining")]
    ServerDraining,
    #[error("client disconnected")]
    ClientDisconnected,
    #[error("source inactivity deadline exceeded")]
    SourceTimeout,
    #[error("internal state is unavailable")]
    StateUnavailable,
    #[error("sequence space exhausted")]
    SequenceExhausted,
    #[error("HTTP connection failure: {0}")]
    Http(#[from] hyper::Error),
}

// Parser source excerpts can include credentials on any line. Serde's type
// diagnostics can also embed a supplied scalar (including a mistyped secret).
fn safe_toml_error(mut source: toml::de::Error) -> toml::de::Error {
    source.set_input(None);
    if let Some(detail) = source.message().strip_prefix("invalid type: ")
        && let Some((actual, expected)) = detail.rsplit_once(", expected ")
    {
        let kind = actual.split_ascii_whitespace().next().unwrap_or("value");
        let rendered = source.to_string();
        let keys = rendered.strip_prefix(source.message()).unwrap_or("");
        // Keep the parser's reason and field path, but omit the supplied value.
        return <toml::de::Error as serde::de::Error>::custom(format!(
            "invalid type: {kind}, expected {expected}{keys}"
        ));
    }
    if source.message().starts_with("unknown variant ")
        && let Some((_, expected)) = source.message().rsplit_once(", expected ")
    {
        let rendered = source.to_string();
        let keys = rendered.strip_prefix(source.message()).unwrap_or("");
        return <toml::de::Error as serde::de::Error>::custom(format!(
            "unknown variant (value omitted), expected {expected}{keys}"
        ));
    }
    source
}

impl From<toml::de::Error> for Error {
    fn from(source: toml::de::Error) -> Self {
        let source = safe_toml_error(source);
        Self::Toml {
            location: String::new(),
            source,
        }
    }
}

impl Error {
    pub(crate) fn context(self, context: impl Into<String>) -> Self {
        Self::caused(context, self)
    }

    pub(crate) fn caused(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::ConfigContext {
            context: context.into(),
            source: Box::new(source),
        }
    }

    pub(crate) fn validation(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::ConfigValidation {
            path: path.into(),
            message: message.into(),
        }
    }

    pub(crate) fn toml(source: toml::de::Error, text: &str) -> Self {
        let location = source
            .span()
            .map(|span| {
                let prefix = &text[..span.start.min(text.len())];
                let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
                let column = prefix.rsplit('\n').next().unwrap_or("").len() + 1;
                format!(" at line {line}, column {column}")
            })
            .unwrap_or_default();
        let source = safe_toml_error(source);
        Self::Toml { location, source }
    }

    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::MalformedRequest | Self::MalformedMedia | Self::FlacLimit(_) | Self::Http(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::HeadersTooLarge => StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            Self::HeaderTimeout | Self::SourceTimeout => StatusCode::REQUEST_TIMEOUT,
            Self::SourceAccessDenied | Self::BitrateLimit => StatusCode::FORBIDDEN,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::TooManyFailures(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::DuplicateSource | Self::HlsConflict | Self::RelayConflict => StatusCode::CONFLICT,
            Self::BodyTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::CapacityExhausted
            | Self::ListenerLimitReached
            | Self::ShuttingDown
            | Self::ServerDraining => StatusCode::SERVICE_UNAVAILABLE,
            Self::UnsupportedMedia => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::ExpectationFailed => StatusCode::EXPECTATION_FAILED,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub(crate) fn public_message(&self) -> &'static str {
        if matches!(self, Self::ServerDraining) {
            return "Server draining\n";
        }
        if matches!(self, Self::HlsConflict) {
            return "Publication or identity conflict\n";
        }
        match self.status().as_u16() {
            400 => "Malformed request\n",
            403 => "Forbidden\n",
            401 => "Authentication required\n",
            404 => "Not found\n",
            408 => "Request timeout\n",
            409 => "Source already connected\n",
            413 => "Request body too large\n",
            415 => "Unsupported media type\n",
            417 => "Unsupported expectation\n",
            429 => "Too many failed authentication attempts\n",
            431 => "Headers too large\n",
            503 => "Service unavailable\n",
            _ => "Internal error\n",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum DisconnectReason {
    ClientDisconnected,
    SourceDisconnected,
    SlowConsumer,
    WriteStall,
    Shutdown,
    SourceTimeout,
    MalformedInput,
    InternalFault,
    AdministrativeDisconnect,
    DurationLimit,
    BitrateLimit,
}

impl DisconnectReason {
    pub(crate) const ALL: [Self; 11] = [
        Self::ClientDisconnected,
        Self::SourceDisconnected,
        Self::SlowConsumer,
        Self::WriteStall,
        Self::Shutdown,
        Self::SourceTimeout,
        Self::MalformedInput,
        Self::InternalFault,
        Self::AdministrativeDisconnect,
        Self::DurationLimit,
        Self::BitrateLimit,
    ];

    pub(crate) fn from_code(value: u8) -> Self {
        Self::ALL
            .get(usize::from(value))
            .copied()
            .unwrap_or(Self::InternalFault)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ClientDisconnected => "client_disconnected",
            Self::SourceDisconnected => "source_disconnected",
            Self::SlowConsumer => "slow_consumer",
            Self::WriteStall => "write_stall",
            Self::Shutdown => "shutdown",
            Self::SourceTimeout => "source_timeout",
            Self::MalformedInput => "malformed_input",
            Self::InternalFault => "internal_fault",
            Self::AdministrativeDisconnect => "administrative_disconnect",
            Self::DurationLimit => "duration_limit",
            Self::BitrateLimit => "bitrate_limit",
        }
    }
}
