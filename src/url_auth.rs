//! Icecast-compatible URL listener authentication. Before a listener is admitted,
//! Quikcast POSTs `action=listener_add` to the operator's application, which admits
//! them with an `icecast-auth-user: 1` response header. `action=listener_remove`
//! follows when they leave. Anything else, including no answer, refuses them.

use crate::{
    error::Error,
    relay::{config::Endpoint, transport::Transport},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, header};
use std::{
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

/// Removal notices sent at once, so a mass disconnect cannot flood the application.
const MAX_REMOVALS: usize = 16;
/// Memory for removal notices waiting to be sent: room for tens of thousands of ordinary
/// ones, so a whole audience can leave at once, but bounded while the application is down.
const MAX_WAITING_BYTES: usize = 16 * 1024 * 1024;
/// What each waiting notice costs besides its fields.
const NOTICE_OVERHEAD: usize = 512;
/// Listener ids, unique for the life of the process as in Icecast.
static NEXT_CLIENT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct UrlAuth {
    add: Endpoint,
    remove: Option<Endpoint>,
    authorization: Option<HeaderValue>,
    pub(crate) timeout: Duration,
    pending: Semaphore,
    removals: Semaphore,
    /// Bytes left for notices that are waiting or being sent.
    waiting: Arc<Semaphore>,
    /// Set while notices are being discarded, so that is logged once and not per listener.
    discarding: AtomicBool,
    transport: Transport,
}

/// What the application is told about one listener.
pub(crate) struct Listener<'a> {
    pub server: &'a str,
    pub port: u16,
    /// The mount path with the query the player sent, so tokens reach the application.
    pub mount: String,
    pub authorization: Option<&'a HeaderValue>,
    pub ip: Option<std::net::IpAddr>,
    pub agent: &'a str,
}

pub(crate) enum Refusal {
    /// The application answered and did not admit the listener.
    Denied,
    /// It could not be asked: too many checks waiting, an error or no answer in time.
    Unavailable,
}

/// An admitted listener. Dropping it tells the application they have left.
pub(crate) struct Session {
    auth: Arc<UrlAuth>,
    /// The `client` value sent to the application.
    pub(crate) client: u64,
    pub(crate) time_limit: Option<Duration>,
    /// The fields `listener_remove` repeats; emptied when there is nothing to report.
    notice: Option<String>,
    started: Instant,
}
impl Drop for Session {
    fn drop(&mut self) {
        let (Some(fields), Some(_)) = (self.notice.take(), &self.auth.remove) else {
            return;
        };
        let body = format!(
            "action=listener_remove&{fields}&duration={}",
            self.started.elapsed().as_secs()
        );
        let auth = self.auth.clone();
        let Some(reservation) = auth.reserve(body.len()) else {
            return;
        };
        // Best effort: nothing is sent once the runtime has stopped.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _reservation = reservation;
                let Ok(_permit) = auth.removals.acquire().await else {
                    return;
                };
                let Some(remove) = &auth.remove else {
                    return;
                };
                // Boxed so a waiting notice does not hold room for a whole request.
                if Box::pin(auth.post(remove, body)).await.is_some() {
                    auth.discarding.store(false, Ordering::Relaxed);
                } else {
                    tracing::warn!("listener_remove was not delivered");
                }
            });
        }
    }
}

/// `name=value&…`, percent-encoding everything that is not unreserved.
fn form(fields: &[(&str, &[u8])]) -> String {
    let mut out = String::new();
    for (name, value) in fields {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(name);
        out.push('=');
        for &byte in *value {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                out.push(char::from(byte));
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// The user name and password a player sent with HTTP Basic, or two empty values.
fn credentials(authorization: Option<&HeaderValue>) -> (Vec<u8>, Vec<u8>) {
    let decoded = authorization
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .and_then(|(_, encoded)| STANDARD.decode(encoded.trim()).ok())
        .unwrap_or_default();
    match decoded.iter().position(|b| *b == b':') {
        Some(colon) => (decoded[..colon].to_vec(), decoded[colon + 1..].to_vec()),
        None => (Vec::new(), Vec::new()),
    }
}

impl UrlAuth {
    pub(crate) fn new(
        add: &str,
        remove: Option<&str>,
        authorization: Option<HeaderValue>,
        timeout: Duration,
        max_pending: usize,
    ) -> Result<Self, Error> {
        let endpoint = |field: &str, url: &str| {
            Endpoint::parse(url).map_err(|_| {
                Error::validation(
                    field,
                    "must be an http:// or https:// URL without embedded credentials",
                )
            })
        };
        Ok(Self {
            add: endpoint("listener_add", add)?,
            remove: remove
                .map(|url| endpoint("listener_remove", url))
                .transpose()?,
            authorization,
            timeout,
            pending: Semaphore::new(max_pending),
            removals: Semaphore::new(MAX_REMOVALS),
            waiting: Arc::new(Semaphore::new(MAX_WAITING_BYTES)),
            discarding: AtomicBool::new(false),
            transport: Transport::new()?,
        })
    }

    /// Make room for a removal notice, or `None` when too many are waiting already.
    fn reserve(&self, bytes: usize) -> Option<OwnedSemaphorePermit> {
        let reservation = u32::try_from(bytes.saturating_add(NOTICE_OVERHEAD))
            .ok()
            .and_then(|size| self.waiting.clone().try_acquire_many_owned(size).ok());
        if reservation.is_none() && !self.discarding.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "too many listener_remove notices are waiting; discarding new ones until the application answers"
            );
        }
        reservation
    }

    pub(crate) fn notifies_removal(&self) -> bool {
        self.remove.is_some()
    }

    /// The response headers of a successful (2xx) callback.
    async fn post(&self, endpoint: &Endpoint, body: String) -> Option<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        if let Some(value) = &self.authorization {
            headers.insert(header::AUTHORIZATION, value.clone());
        }
        let request = self.transport.post(endpoint, headers, Bytes::from(body));
        match timeout(self.timeout, request).await {
            Ok(Ok((status, headers))) if status.is_success() => Some(headers),
            Ok(Ok((status, _))) => {
                tracing::warn!(%status, "listener authentication URL answered with an error");
                None
            }
            Ok(Err(failure)) => {
                tracing::warn!(?failure, "listener authentication URL could not be reached");
                None
            }
            Err(_) => {
                tracing::warn!("listener authentication URL did not answer in time");
                None
            }
        }
    }

    pub(crate) async fn admit(
        self: &Arc<Self>,
        listener: Listener<'_>,
    ) -> Result<Session, Refusal> {
        let _pending = self
            .pending
            .try_acquire()
            .map_err(|_| Refusal::Unavailable)?;
        let client = NEXT_CLIENT.fetch_add(1, Ordering::Relaxed);
        let (user, pass) = credentials(listener.authorization);
        let port = listener.port.to_string();
        let number = client.to_string();
        let ip = listener.ip.map(|ip| ip.to_string()).unwrap_or_default();
        let common = [
            ("server", listener.server.as_bytes()),
            ("port", port.as_bytes()),
            ("client", number.as_bytes()),
            ("mount", listener.mount.as_bytes()),
            ("user", &user),
            ("pass", &pass),
        ];
        let body = format!(
            "action=listener_add&{}&{}",
            form(&common),
            form(&[("ip", ip.as_bytes()), ("agent", listener.agent.as_bytes())])
        );
        // Armed before asking: if the player gives up or the answer is lost, the
        // application may already count them, so it still hears that they left.
        let mut session = Session {
            auth: self.clone(),
            client,
            time_limit: None,
            notice: Some(form(&common)),
            started: Instant::now(),
        };
        let headers = self
            .post(&self.add, body)
            .await
            .ok_or(Refusal::Unavailable)?;
        if headers
            .get("icecast-auth-user")
            .is_none_or(|value| value.as_bytes() != b"1")
        {
            session.notice = None;
            let message = headers
                .get("icecast-auth-message")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            tracing::debug!(message, "listener refused by authentication URL");
            return Err(Refusal::Denied);
        }
        session.time_limit = headers
            .get("icecast-auth-timelimit")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok())
            .filter(|seconds| *seconds > 0)
            .map(Duration::from_secs);
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_removal_notices_are_bounded() -> Result<(), Error> {
        let auth = UrlAuth::new(
            "http://127.0.0.1:1/",
            Some("http://127.0.0.1:1/"),
            None,
            Duration::from_secs(1),
            1,
        )?;
        let mut waiting = Vec::new();
        while let Some(reservation) = auth.reserve(300) {
            waiting.push(reservation);
        }
        // Room for a full audience leaving at once, and no more than the ceiling.
        assert!(waiting.len() > 10_000);
        assert!(waiting.len() * (300 + NOTICE_OVERHEAD) <= MAX_WAITING_BYTES);
        assert!(auth.discarding.load(Ordering::Relaxed));
        waiting.pop();
        assert!(auth.reserve(300).is_some());
        assert!(auth.reserve(usize::MAX).is_none());
        Ok(())
    }

    #[test]
    fn form_values_cannot_add_fields() {
        assert_eq!(
            form(&[("mount", b"/a.mp3?t=1&user=x"), ("agent", "é +".as_bytes())]),
            "mount=%2Fa.mp3%3Ft%3D1%26user%3Dx&agent=%C3%A9%20%2B"
        );
    }

    #[test]
    fn basic_credentials_are_split_at_the_first_colon() {
        let value = |text: &str| HeaderValue::from_str(text).ok();
        let basic = value(&format!("Basic {}", STANDARD.encode("ann:pa:ss")));
        assert_eq!(
            credentials(basic.as_ref()),
            (b"ann".to_vec(), b"pa:ss".to_vec())
        );
        for other in [None, value("Bearer x"), value("Basic !!")] {
            assert_eq!(credentials(other.as_ref()), (Vec::new(), Vec::new()));
        }
    }
}
