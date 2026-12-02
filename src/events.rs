//! Bounded, volatile feed of listener and source events for `GET /api/events`.
//!
//! One ring of the most recent events is shared by every subscriber. Subscribers hold only a
//! cursor, never a queue, so a slow one costs no memory: when the ring wraps past its cursor it is
//! told to `reset` and re-list. Recording starts when the first subscriber connects, so a server
//! nobody listens to pays one relaxed atomic load per listener join or leave.
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use serde::Serialize;
use std::{
    collections::VecDeque,
    convert::Infallible,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::sleep,
};
use tokio_util::sync::CancellationToken;

/// Events kept for replay. At about 300 bytes each this bounds the ring near 1.2 MB.
pub(crate) const CAPACITY: usize = 4096;
/// Most events rendered into one write.
const BATCH: usize = 128;
/// Idle time before a `: keepalive` comment, so proxies and half-open peers are noticed.
pub(crate) const KEEPALIVE: Duration = Duration::from_secs(15);
/// Reconnect delay advertised to browsers' `EventSource`.
const RETRY_MS: u32 = 3000;

#[derive(Debug)]
pub(crate) struct Event {
    pub seq: u64,
    pub kind: &'static str,
    /// Compact JSON, rendered once when the event is recorded.
    pub data: String,
}

#[derive(Serialize)]
struct Envelope<'a, T: Serialize> {
    at: u64,
    #[serde(flatten)]
    body: &'a T,
}

struct Inner {
    last: u64,
    ring: VecDeque<Arc<Event>>,
}

pub(crate) struct Events {
    armed: AtomicBool,
    epoch: String,
    capacity: usize,
    inner: Mutex<Inner>,
    head: watch::Sender<u64>,
}

/// What a cursor found in the ring.
#[derive(Debug)]
pub(crate) enum Read {
    /// Events after the cursor, possibly none.
    Events(Vec<Arc<Event>>),
    /// The ring has dropped events after the cursor; carries the current head.
    Behind(u64),
    /// The cursor is beyond anything recorded in this epoch; carries the current head.
    Ahead(u64),
}

impl Default for Events {
    fn default() -> Self {
        Self::new(CAPACITY)
    }
}

impl Events {
    fn new(capacity: usize) -> Self {
        let mut random = [0u8; 8];
        if getrandom::fill(&mut random).is_err() {
            // The epoch only has to differ between runs; the clock is enough when the OS cannot.
            random = crate::management::unix_ms().to_be_bytes();
        }
        Self {
            armed: AtomicBool::new(false),
            epoch: random.iter().map(|b| format!("{b:02x}")).collect(),
            capacity,
            inner: Mutex::new(Inner {
                last: 0,
                ring: VecDeque::with_capacity(capacity),
            }),
            head: watch::channel(0).0,
        }
    }
    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }
    /// Start recording. Idempotent; called by the first subscriber.
    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }
    /// Sequence number of the newest event, or 0 when none has been recorded.
    pub(crate) fn last(&self) -> u64 {
        self.inner.lock().map_or(0, |inner| inner.last)
    }
    /// Record an event. `body` runs only while recording, so nothing is built or allocated when
    /// no subscriber has ever connected. The ring lock covers a counter bump and a push.
    pub(crate) fn emit<T: Serialize>(&self, kind: &'static str, body: impl FnOnce() -> T) {
        if !self.armed.load(Ordering::Relaxed) {
            return;
        }
        let body = body();
        let Ok(data) = serde_json::to_string(&Envelope {
            at: crate::management::unix_ms(),
            body: &body,
        }) else {
            return;
        };
        self.push(kind, data);
    }
    fn push(&self, kind: &'static str, data: String) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.last += 1;
        let seq = inner.last;
        if inner.ring.len() >= self.capacity {
            inner.ring.pop_front();
        }
        inner.ring.push_back(Arc::new(Event { seq, kind, data }));
        self.head.send_replace(seq);
    }
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.head.subscribe()
    }
    /// Up to `max` events with a sequence number above `after`.
    pub(crate) fn read(&self, after: u64, max: usize) -> Read {
        let Ok(inner) = self.inner.lock() else {
            return Read::Behind(0);
        };
        if after > inner.last {
            return Read::Ahead(inner.last);
        }
        if after == inner.last {
            return Read::Events(Vec::new());
        }
        // `last > after >= 0`, so the ring holds at least one event.
        let Some(first) = inner.ring.front().map(|e| e.seq) else {
            return Read::Behind(inner.last);
        };
        if after + 1 < first {
            return Read::Behind(inner.last);
        }
        let skip = (after + 1 - first) as usize;
        Read::Events(inner.ring.iter().skip(skip).take(max).cloned().collect())
    }
}

/// Where a new subscription starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    /// Replay what follows this sequence number, or reset when it is not available.
    After(u64),
    /// Begin at the current head after telling the client to re-list.
    Reset(&'static str),
}

fn frame(epoch: &str, event: &Event) -> String {
    format!(
        "id: {epoch}:{}\nevent: {}\ndata: {}\n\n",
        event.seq, event.kind, event.data
    )
}
fn reset_frame(epoch: &str, head: u64, reason: &str) -> String {
    format!(
        "id: {epoch}:{head}\nevent: reset\ndata: {{\"reason\":\"{reason}\",\"epoch\":\"{epoch}\",\"seq\":{head}}}\n\n"
    )
}

/// Body of an event-stream response. A task owned by the subscription feeds it through a channel
/// of two items, so a client that stops reading stalls that task, never the server.
pub(crate) struct EventBody(mpsc::Receiver<Bytes>);
impl Body for EventBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(cx)
            .map(|bytes| bytes.map(|bytes| Ok(Frame::data(bytes))))
    }
}

/// Begin a subscription and return its response body. The feeding task ends when the body is
/// dropped (client gone, write stall, shutdown) or `shutdown` is cancelled.
pub(crate) fn stream(
    events: Arc<Events>,
    shutdown: CancellationToken,
    start: Start,
    keepalive: Duration,
) -> crate::server::HttpBody {
    // Arm before reading the head, so anything after the head is recorded.
    events.arm();
    let (tx, rx) = mpsc::channel(2);
    tokio::spawn(pump(events, shutdown, tx, start, keepalive));
    EventBody(rx).boxed_unsync()
}

async fn pump(
    events: Arc<Events>,
    shutdown: CancellationToken,
    tx: mpsc::Sender<Bytes>,
    start: Start,
    keepalive: Duration,
) {
    // Subscribe before the first read: an event landing in between still wakes `changed`.
    let mut changed = events.subscribe();
    let epoch = events.epoch().to_owned();
    let send = async |text: String| {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => false,
            sent = tx.send(Bytes::from(text)) => sent.is_ok(),
        }
    };
    if !send(format!("retry: {RETRY_MS}\n\n")).await {
        return;
    }
    let mut cursor = match start {
        Start::After(seq) => seq,
        Start::Reset(reason) => {
            let head = events.last();
            if !send(reset_frame(&epoch, head, reason)).await {
                return;
            }
            head
        }
    };
    let mut first_read = matches!(start, Start::After(_));
    loop {
        match events.read(cursor, BATCH) {
            Read::Events(batch) if !batch.is_empty() => {
                let mut text = String::new();
                for event in &batch {
                    text.push_str(&frame(&epoch, event));
                }
                cursor = batch.last().map_or(cursor, |event| event.seq);
                first_read = false;
                if !send(text).await {
                    return;
                }
                continue;
            }
            Read::Events(_) => {}
            Read::Behind(head) | Read::Ahead(head) => {
                let reason = match (first_read, cursor > head) {
                    (true, true) => "cursor_unknown",
                    (true, false) => "cursor_too_old",
                    (false, _) => "lagged",
                };
                first_read = false;
                cursor = head;
                if !send(reset_frame(&epoch, head, reason)).await {
                    return;
                }
                continue;
            }
        }
        first_read = false;
        tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            () = tx.closed() => return,
            result = changed.changed() => if result.is_err() { return },
            () = sleep(keepalive) => if !send(": keepalive\n\n".to_owned()).await { return },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn record(events: &Events, count: u64) {
        for n in 0..count {
            events.emit("listener.connected", || serde_json::json!({ "n": n }));
        }
    }
    fn seqs(read: Read) -> Result<Vec<u64>, String> {
        match read {
            Read::Events(events) => Ok(events.iter().map(|e| e.seq).collect()),
            other => Err(format!("expected events, got {other:?}")),
        }
    }
    fn ring_len(events: &Events) -> Result<usize, Box<dyn std::error::Error>> {
        Ok(events.inner.lock().map_err(|_| "poisoned")?.ring.len())
    }

    #[test]
    fn nothing_is_recorded_until_armed() {
        let events = Events::default();
        record(&events, 3);
        assert_eq!(events.last(), 0);
        events.arm();
        record(&events, 1);
        assert_eq!(events.last(), 1);
    }

    #[test]
    fn the_closure_does_not_run_while_unarmed() {
        let events = Events::default();
        events.emit("x", || -> () { panic!("built an event nobody can read") });
    }

    #[test]
    fn sequence_numbers_increase_and_carry_json() -> TestResult {
        let events = Events::default();
        events.arm();
        record(&events, 3);
        let Read::Events(all) = events.read(0, 10) else {
            return Err("expected events".into());
        };
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        let value: serde_json::Value = serde_json::from_str(&all[2].data)?;
        assert_eq!(value["n"], 2);
        assert!(value["at"].as_u64().is_some_and(|at| at > 0));
        assert_eq!(all[0].kind, "listener.connected");
        Ok(())
    }

    #[test]
    fn resume_returns_only_what_follows_the_cursor() -> TestResult {
        let events = Events::default();
        events.arm();
        record(&events, 5);
        assert_eq!(seqs(events.read(2, 10))?, [3, 4, 5]);
        assert_eq!(seqs(events.read(5, 10))?, Vec::<u64>::new());
        assert_eq!(seqs(events.read(0, 2))?, [1, 2]);
        Ok(())
    }

    #[test]
    fn the_ring_wraps_and_a_stale_cursor_is_behind() -> TestResult {
        let events = Events::new(4);
        events.arm();
        record(&events, 10);
        // Ring holds 7..=10; cursor 6 is the oldest that can still resume.
        assert_eq!(seqs(events.read(6, 10))?, [7, 8, 9, 10]);
        assert!(matches!(events.read(5, 10), Read::Behind(10)));
        assert!(matches!(events.read(0, 10), Read::Behind(10)));
        assert_eq!(ring_len(&events)?, 4);
        Ok(())
    }

    #[test]
    fn a_future_cursor_is_ahead() {
        let events = Events::default();
        events.arm();
        record(&events, 2);
        assert!(matches!(events.read(3, 10), Read::Ahead(2)));
    }

    #[test]
    fn the_ring_never_grows_past_capacity() -> TestResult {
        let events = Events::default();
        events.arm();
        record(&events, (CAPACITY * 2 + 17) as u64);
        let inner = events.inner.lock().map_err(|_| "poisoned")?;
        assert_eq!(inner.ring.len(), CAPACITY);
        assert_eq!(
            inner.ring.front().map(|e| e.seq),
            Some(inner.last - CAPACITY as u64 + 1)
        );
        Ok(())
    }

    #[test]
    fn each_process_gets_its_own_epoch() {
        let a = Events::default();
        let b = Events::default();
        assert_eq!(a.epoch().len(), 16);
        assert_ne!(a.epoch(), b.epoch());
    }

    async fn collect(
        body: &mut crate::server::HttpBody,
        until: impl Fn(&str) -> bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut text = String::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !until(&text) {
                let Some(Ok(frame)) = body.frame().await else {
                    break;
                };
                if let Ok(data) = frame.into_data() {
                    text.push_str(&String::from_utf8_lossy(&data));
                }
            }
        })
        .await
        .map_err(|_| format!("stream stalled; got {text:?}"))?;
        Ok(text)
    }

    #[tokio::test]
    async fn a_stream_replays_then_follows_live_events() -> TestResult {
        let events = Arc::new(Events::default());
        events.arm();
        record(&events, 3);
        let shutdown = CancellationToken::new();
        let mut body = stream(
            events.clone(),
            shutdown.clone(),
            Start::After(1),
            Duration::from_secs(60),
        );
        let text = collect(&mut body, |t| t.contains(":3\n")).await?;
        assert!(text.starts_with("retry: 3000\n\n"));
        assert!(text.contains(&format!(
            "id: {}:2\nevent: listener.connected",
            events.epoch()
        )));
        assert!(!text.contains(":1\n"));
        record(&events, 1);
        let text = collect(&mut body, |t| t.contains(":4\n")).await?;
        assert!(text.contains("\"n\":0"));
        shutdown.cancel();
        assert!(body.frame().await.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_new_or_stale_subscriber_is_told_to_reset() -> TestResult {
        let events = Arc::new(Events::default());
        events.arm();
        record(&events, 2);
        let shutdown = CancellationToken::new();
        let mut body = stream(
            events.clone(),
            shutdown.clone(),
            Start::Reset("no_cursor"),
            Duration::from_secs(60),
        );
        let text = collect(&mut body, |t| t.contains("event: reset")).await?;
        assert!(text.contains("\"reason\":\"no_cursor\""));
        assert!(text.contains(&format!("id: {}:2\n", events.epoch())));
        let mut body = stream(
            events.clone(),
            shutdown.clone(),
            Start::After(99),
            Duration::from_secs(60),
        );
        let text = collect(&mut body, |t| t.contains("event: reset")).await?;
        assert!(text.contains("\"reason\":\"cursor_unknown\""));
        shutdown.cancel();
        Ok(())
    }

    #[tokio::test]
    async fn a_subscriber_that_falls_behind_resets_instead_of_buffering() -> TestResult {
        let events = Arc::new(Events::default());
        events.arm();
        let shutdown = CancellationToken::new();
        let mut body = stream(
            events.clone(),
            shutdown.clone(),
            Start::After(0),
            Duration::from_secs(60),
        );
        // Not reading: the channel fills and the task waits. Wrap the ring meanwhile.
        record(&events, (CAPACITY * 2) as u64);
        let text = collect(&mut body, |t| t.contains("event: reset")).await?;
        assert!(text.contains("\"reason\":\"lagged\"") || text.contains("cursor_too_old"));
        shutdown.cancel();
        Ok(())
    }

    #[tokio::test]
    async fn idle_streams_send_keepalive_comments() -> TestResult {
        let events = Arc::new(Events::default());
        let shutdown = CancellationToken::new();
        let mut body = stream(
            events,
            shutdown.clone(),
            Start::After(0),
            Duration::from_millis(20),
        );
        let text = collect(&mut body, |t| t.contains(": keepalive")).await?;
        assert!(text.contains(": keepalive\n\n"));
        shutdown.cancel();
        Ok(())
    }

    #[tokio::test]
    async fn dropping_the_body_ends_the_task() -> TestResult {
        let events = Arc::new(Events::default());
        let shutdown = CancellationToken::new();
        let body = stream(
            events.clone(),
            shutdown,
            Start::After(0),
            Duration::from_secs(60),
        );
        drop(body);
        // The task held a clone; once it exits only our reference remains.
        tokio::time::timeout(Duration::from_secs(2), async {
            while Arc::strong_count(&events) > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| "subscription task leaked")?;
        Ok(())
    }
}
