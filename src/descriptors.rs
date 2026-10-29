//! Process file-descriptor budget: limit discovery, startup raise, admission cap and accept-error
//! classification. Every public connection costs one descriptor, so connection admission has to
//! be sized against `RLIMIT_NOFILE` rather than only against `limits.max_connections`.
use std::io;

/// Descriptors for the administration listener's fixed connection reserve.
pub const ADMIN_RESERVE: u64 = 32;
/// Baseline (stdio, log, listeners, reactor, signals) plus room for sources, relays and reloads.
pub const HEADROOM: u64 = 128;
/// Soft limit requested at startup when the hard limit allows it.
pub const PREFERRED_SOFT_LIMIT: u64 = 65_536;

/// Descriptors needed to serve `max_connections` public connections safely.
pub fn required(max_connections: usize) -> u64 {
    (max_connections as u64)
        .saturating_add(ADMIN_RESERVE)
        .saturating_add(HEADROOM)
}

/// The public connection cap that fits inside `soft`, never above the configured maximum.
pub fn public_cap(soft: u64, max_connections: usize) -> usize {
    let available = soft.saturating_sub(ADMIN_RESERVE + HEADROOM).max(1);
    available.min(max_connections as u64) as usize
}

/// `u64::MAX` stands for an unlimited value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoFile {
    pub soft: u64,
    pub hard: u64,
}

#[cfg(unix)]
pub fn nofile() -> io::Result<NoFile> {
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    Ok(NoFile {
        soft: limit.current.unwrap_or(u64::MAX),
        hard: limit.maximum.unwrap_or(u64::MAX),
    })
}
#[cfg(not(unix))]
pub fn nofile() -> io::Result<NoFile> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Raise the soft limit to at least `wanted` (bounded by the hard limit) and report the result.
/// The soft limit is never lowered.
#[cfg(unix)]
pub fn raise_soft_limit(wanted: u64) -> io::Result<NoFile> {
    let current = nofile()?;
    let target = wanted.min(current.hard);
    if target <= current.soft {
        return Ok(current);
    }
    rustix::process::setrlimit(
        rustix::process::Resource::Nofile,
        rustix::process::Rlimit {
            current: Some(target),
            maximum: (current.hard != u64::MAX).then_some(current.hard),
        },
    )?;
    nofile()
}
#[cfg(not(unix))]
pub fn raise_soft_limit(_wanted: u64) -> io::Result<NoFile> {
    nofile()
}

/// Currently open descriptors of this process, if the platform exposes them.
pub fn open_count() -> Option<u64> {
    ["/proc/self/fd", "/dev/fd"].iter().find_map(|path| {
        let entries = std::fs::read_dir(path).ok()?;
        // The directory handle itself is listed.
        Some((entries.count() as u64).saturating_sub(1))
    })
}

/// How `accept()` failures are handled by the server loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcceptFault {
    /// The peer went away before accept; retry at once.
    Transient,
    /// Process or system resources are exhausted; back off and retry.
    Exhausted,
    /// The listening socket itself is unusable.
    Fatal,
}

pub fn classify_accept_error(error: &io::Error) -> AcceptFault {
    use io::ErrorKind::{ConnectionAborted, ConnectionReset, Interrupted, WouldBlock};
    if matches!(
        error.kind(),
        ConnectionAborted | ConnectionReset | Interrupted | WouldBlock
    ) {
        return AcceptFault::Transient;
    }
    #[cfg(unix)]
    if let Some(code) = error.raw_os_error() {
        use rustix::io::Errno;
        let is = |errno: Errno| code == errno.raw_os_error();
        if is(Errno::MFILE) || is(Errno::NFILE) || is(Errno::NOBUFS) || is(Errno::NOMEM) {
            return AcceptFault::Exhausted;
        }
        if is(Errno::PROTO) || is(Errno::CONNABORTED) {
            return AcceptFault::Transient;
        }
    }
    AcceptFault::Fatal
}

/// Bounded exponential backoff: 10 ms, 20 ms, ... capped at one second.
pub fn backoff(consecutive: u32) -> std::time::Duration {
    std::time::Duration::from_millis((10_u64 << consecutive.min(7)).min(1000))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn os(errno: rustix::io::Errno) -> io::Error {
        io::Error::from_raw_os_error(errno.raw_os_error())
    }

    #[test]
    fn exhaustion_is_retried_and_unusable_sockets_are_fatal() {
        use rustix::io::Errno;
        assert_eq!(
            classify_accept_error(&os(Errno::MFILE)),
            AcceptFault::Exhausted
        );
        assert_eq!(
            classify_accept_error(&os(Errno::NFILE)),
            AcceptFault::Exhausted
        );
        assert_eq!(
            classify_accept_error(&os(Errno::CONNABORTED)),
            AcceptFault::Transient
        );
        assert_eq!(classify_accept_error(&os(Errno::BADF)), AcceptFault::Fatal);
    }

    #[test]
    fn cap_reserves_descriptors_for_admin_and_headroom() {
        assert_eq!(public_cap(1024, 12000), 1024 - 160);
        assert_eq!(public_cap(65_536, 12000), 12000);
        assert_eq!(public_cap(10, 12000), 1);
        assert_eq!(public_cap(u64::MAX, 12000), 12000);
        assert_eq!(required(10_000), 10_160);
    }

    #[test]
    fn backoff_is_bounded() {
        assert_eq!(backoff(0).as_millis(), 10);
        assert_eq!(backoff(3).as_millis(), 80);
        assert_eq!(backoff(1000).as_millis(), 1000);
    }

    #[test]
    fn open_count_sees_a_new_descriptor() {
        let before = open_count().unwrap_or(0);
        let file = std::fs::File::open("/dev/null");
        assert!(file.is_ok());
        assert!(open_count().unwrap_or(0) > before);
    }
}
