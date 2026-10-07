//! Concrete lossy CLI logging: bounded records and one nonblocking syscall, no worker.
use crate::metrics::Metrics;
use std::{fs::File, io, sync::Arc};
use tracing_subscriber::fmt::MakeWriter;

const RECORD_BYTES: usize = 4096;

#[derive(Clone)]
pub struct NonBlockingLog {
    file: Arc<File>,
    metrics: Arc<Metrics>,
}
impl NonBlockingLog {
    #[cfg(unix)]
    pub fn stdout(metrics: Arc<Metrics>) -> io::Result<Self> {
        let file = File::from(rustix::io::dup(std::io::stdout())?);
        // O_NONBLOCK does not prevent regular-file writes from blocking on storage.
        if file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "logging stdout must be a pipe, socket, terminal, or character device; use a draining collector",
            ));
        }
        let flags = rustix::fs::fcntl_getfl(&file)?;
        rustix::fs::fcntl_setfl(&file, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Self {
            file: Arc::new(file),
            metrics,
        })
    }
    #[cfg(not(unix))]
    pub fn stdout(_metrics: Arc<Metrics>) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "nonblocking CLI logging currently requires Unix",
        ))
    }
}

pub struct Record {
    sink: NonBlockingLog,
    bytes: Vec<u8>,
    truncated: bool,
}
impl<'a> MakeWriter<'a> for NonBlockingLog {
    type Writer = Record;
    fn make_writer(&'a self) -> Self::Writer {
        Record {
            sink: self.clone(),
            bytes: Vec::with_capacity(RECORD_BYTES),
            truncated: false,
        }
    }
}
impl io::Write for Record {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = bytes.len().min(RECORD_BYTES - self.bytes.len());
        self.bytes.extend_from_slice(&bytes[..length]);
        self.truncated |= length != bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Record {
    fn drop(&mut self) {
        #[cfg(unix)]
        let complete = rustix::io::write(&*self.sink.file, &self.bytes)
            .is_ok_and(|size| size == self.bytes.len());
        #[cfg(not(unix))]
        let complete = false;
        if self.truncated || !complete {
            self.sink
                .metrics
                .log_dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        io::Write, os::fd::OwnedFd, os::unix::net::UnixStream, sync::atomic::Ordering,
        time::Instant,
    };
    #[test]
    fn stopped_sink_drops_bounded_records_without_waiting() -> io::Result<()> {
        let (writer, _stopped_reader) = UnixStream::pair()?;
        writer.set_nonblocking(true)?;
        let fd: OwnedFd = writer.into();
        let metrics = Arc::new(Metrics::default());
        let logger = NonBlockingLog {
            file: Arc::new(File::from(fd)),
            metrics: metrics.clone(),
        };
        let begin = Instant::now();
        for _ in 0..1000 {
            logger.make_writer().write_all(&[b'x'; RECORD_BYTES])?;
        }
        assert!(metrics.log_dropped.load(Ordering::Relaxed) > 0);
        assert!(begin.elapsed().as_secs_f64() < 1.0);
        let mut oversized = logger.make_writer();
        oversized.write_all(&[b'x'; RECORD_BYTES + 1])?;
        assert_eq!(oversized.bytes.len(), RECORD_BYTES);
        assert!(oversized.truncated);
        Ok(())
    }
}
