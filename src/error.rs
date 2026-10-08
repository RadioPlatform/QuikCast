use http::StatusCode;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O failure: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Configuration(&'static str),
    #[error("invalid TOML configuration")]
    Toml(#[from] toml::de::Error),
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
    #[error("source access forbidden")]
    SourceAccessDenied,
    #[error("mount is unavailable")]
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

impl Error {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::MalformedRequest | Self::MalformedMedia | Self::FlacLimit(_) | Self::Http(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::HeadersTooLarge => StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            Self::HeaderTimeout | Self::SourceTimeout => StatusCode::REQUEST_TIMEOUT,
            Self::SourceAccessDenied => StatusCode::FORBIDDEN,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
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
            404 => "Mount unavailable\n",
            408 => "Request timeout\n",
            409 => "Source already connected\n",
            413 => "Request body too large\n",
            415 => "Unsupported media type\n",
            417 => "Unsupported expectation\n",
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
}

impl DisconnectReason {
    pub(crate) const ALL: [Self; 9] = [
        Self::ClientDisconnected,
        Self::SourceDisconnected,
        Self::SlowConsumer,
        Self::WriteStall,
        Self::Shutdown,
        Self::SourceTimeout,
        Self::MalformedInput,
        Self::InternalFault,
        Self::AdministrativeDisconnect,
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
        }
    }
}
