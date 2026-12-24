use crate::{
    error::DisconnectReason,
    mounts::{Generation, ListenerLease},
    ring::Read,
    transport::FlushGate,
};
use bytes::Bytes;
use hyper::body::{Body, Frame};
use std::{
    convert::Infallible,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
};
use tokio::sync::watch;
use tokio_util::sync::ReusableBoxFuture;

#[derive(Clone)]
pub(crate) struct Monitor {
    generation: Arc<Generation>,
    position: Arc<AtomicU64>,
    reason: Arc<AtomicU8>,
    cancelled: tokio_util::sync::CancellationToken,
    wake: Arc<Mutex<Option<Waker>>>,
    migratable: Arc<AtomicBool>,
}
impl Monitor {
    pub(crate) fn check(&self) -> Option<DisconnectReason> {
        if self.cancelled.is_cancelled() {
            return Some(DisconnectReason::AdministrativeDisconnect);
        }
        let migratable = self.migratable.load(Ordering::Relaxed);
        if migratable
            && let Ok(wake) = self.wake.lock()
            && let Some(waker) = wake.as_ref()
        {
            waker.wake_by_ref();
        }
        if self.generation.cancelled.is_cancelled() {
            return if migratable {
                None
            } else {
                Some(DisconnectReason::SourceDisconnected)
            };
        }
        match self
            .generation
            .lagged(self.position.load(Ordering::Acquire))
        {
            Ok(true) => Some(DisconnectReason::SlowConsumer),
            Err(_) => Some(DisconnectReason::InternalFault),
            _ => None,
        }
    }
    pub(crate) fn stop(&self, reason: DisconnectReason) {
        let _ = self
            .reason
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                if old == DisconnectReason::AdministrativeDisconnect as u8 {
                    None
                } else {
                    Some(reason as u8)
                }
            });
    }
}
pub(crate) type Observation = Arc<Mutex<Option<Monitor>>>;

async fn changed(mut receiver: watch::Receiver<()>) -> watch::Receiver<()> {
    let _ = receiver.changed().await;
    receiver
}

pub(crate) struct AudioBody {
    lease: ListenerLease,
    notification: ReusableBoxFuture<'static, watch::Receiver<()>>,
    gate: Arc<FlushGate>,
    pending_epoch: Option<u64>,
    icy: bool,
    remaining: usize,
    last_title: Option<u64>,
    pending_audio: Bytes,
    runtime: Arc<crate::server::Runtime>,
    progress: Arc<crate::transport::WriteProgress>,
    observation: Observation,
    wake: Arc<Mutex<Option<Waker>>>,
    seam: crate::media::Seam,
    /// MP3 and AAC can change source mid-response, so their frames are followed.
    framed: bool,
    /// Whether routing may move this listener; turns on if a fallback is added.
    migratable: Arc<AtomicBool>,
    intro: Bytes,
    intro_source: Option<Arc<crate::intro::Intro>>,
    limit: Option<Pin<Box<tokio::time::Sleep>>>,
    /// Holds this listener's per-address slots until the body is dropped.
    ip_permit: Option<crate::bans::IpPermit>,
    /// Reports the departure to the authentication URL when the body is dropped.
    session: Option<crate::url_auth::Session>,
}
impl AudioBody {
    pub(crate) fn authenticated(mut self, session: Option<crate::url_auth::Session>) -> Self {
        self.session = session;
        self
    }
    pub(crate) fn hold(mut self, permit: Option<crate::bans::IpPermit>) -> Self {
        self.ip_permit = permit;
        self
    }
    /// End the session after `max` from its start, if that is sooner than the mount's own limit.
    /// A `max` beyond what the clock can hold, which some applications send for "no limit", is none.
    pub(crate) fn cap(mut self, max: Option<std::time::Duration>) -> Self {
        if let Some(deadline) = max.and_then(|max| self.lease.record.start().checked_add(max)) {
            let deadline = tokio::time::Instant::from_std(deadline);
            if self
                .limit
                .as_ref()
                .is_none_or(|current| deadline < current.deadline())
            {
                self.limit = Some(Box::pin(tokio::time::sleep_until(deadline)));
            }
        }
        self
    }
    pub(crate) fn new(
        lease: ListenerLease,
        gate: Arc<FlushGate>,
        observation: &Observation,
        icy: bool,
        runtime: Arc<crate::server::Runtime>,
        progress: Arc<crate::transport::WriteProgress>,
        settings: Option<&crate::reload::MountSettings>,
    ) -> Self {
        let wake = Arc::new(Mutex::new(None));
        let media = lease.generation.metadata.media;
        let framed = matches!(media, crate::media::Media::Mp3 | crate::media::Media::Aac);
        let migratable = Arc::new(AtomicBool::new(
            framed
                && runtime
                    .config
                    .load()
                    .routes
                    .live_enabled(lease.requested_mount()),
        ));
        let monitor = Monitor {
            generation: lease.generation.clone(),
            position: lease.position.clone(),
            reason: lease.reason.clone(),
            cancelled: lease.record.cancelled.clone(),
            wake: wake.clone(),
            migratable: migratable.clone(),
        };
        if let Ok(mut current) = observation.lock() {
            *current = Some(monitor);
        }
        if !framed {
            lease.refuse_moves();
        }
        let notification = ReusableBoxFuture::new(changed(lease.generation.subscribe()));
        let intro_source = settings
            .and_then(|s| s.intro.clone())
            .filter(|intro| intro.matches(media));
        let intro = intro_source
            .as_ref()
            .map(|intro| intro.bytes.clone())
            .unwrap_or_default();
        let limit = settings.and_then(|s| s.max_listener_duration).map(|max| {
            Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(
                lease.record.start() + max,
            )))
        });
        Self {
            lease,
            notification,
            gate,
            pending_epoch: None,
            icy,
            remaining: crate::icy::INTERVAL,
            last_title: None,
            pending_audio: Bytes::new(),
            runtime,
            progress,
            observation: observation.clone(),
            wake,
            seam: crate::media::Seam::new(media),
            framed,
            migratable,
            intro,
            intro_source,
            limit,
            ip_permit: None,
            session: None,
        }
    }
}
impl AudioBody {
    fn migratable(&self) -> bool {
        self.migratable.load(Ordering::Relaxed)
    }
    fn migrate(&mut self) -> bool {
        if !self.framed {
            return false;
        }
        if !self.seam.boundary() {
            if self.seam.lost() {
                self.lease.refuse_moves();
            }
            return false;
        }
        let was_silent = self.lease.generation.silent;
        let ordered = self.lease.move_ordered();
        // A move still waiting for its destination must not stop ordinary fallback.
        let moved_by_order = ordered && self.lease.take_move();
        let moved = moved_by_order
            || self.migratable()
                && self
                    .runtime
                    .config
                    .load()
                    .routes
                    .migrate(&mut self.lease, self.seam.key)
                    .unwrap_or(false);
        if !moved {
            return false;
        }
        // An administrator may move a listener to a stream with other audio settings.
        if moved_by_order || was_silent || self.lease.generation.silent {
            // Silence is made to sound like the stream, but it need not use the same channel
            // mode (joint or plain stereo), which the seam would take for a broken stream.
            // Starting afresh is safe: this is a frame boundary on both sides.
            self.seam = crate::media::Seam::new(self.lease.generation.metadata.media);
        }
        // The previous frame has flushed before ownership/counters change.
        self.pending_audio = Bytes::new();
        self.last_title = None;
        self.notification
            .set(changed(self.lease.generation.subscribe()));
        if let Ok(mut counter) = self.progress.mount_bytes.lock() {
            *counter = Some(self.lease.serving_bytes());
        }
        if let Ok(mut observation) = self.observation.lock()
            && let Some(monitor) = observation.as_mut()
        {
            monitor.generation = self.lease.generation.clone();
        }
        true
    }
    /// A source that ends mid-frame leaves this listener holding half a frame. When the mount
    /// can move the listener onto silence, finish that frame with zeros (one damaged frame, which
    /// players conceal) instead of disconnecting.
    fn finish_torn_frame(&mut self) -> bool {
        if !self.migratable()
            || !self.lease.generation.cancelled.is_cancelled()
            || !self.pending_audio.is_empty()
        {
            return false;
        }
        let Some(missing) = self.seam.torn() else {
            return false;
        };
        if !self
            .runtime
            .config
            .load()
            .routes
            .keeps_alive(self.lease.requested_mount())
        {
            return false;
        }
        self.pending_audio = Bytes::from(vec![0u8; missing]);
        true
    }
    fn audio_frame(&mut self) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let length = if self.icy {
            self.pending_audio.len().min(self.remaining)
        } else {
            self.pending_audio.len()
        };
        // Cut at frame ends only when a move may follow.
        let length = if self.framed && (self.migratable() || self.lease.move_ordered()) {
            self.seam.consume(&self.pending_audio[..length])
        } else {
            if self.framed {
                self.seam.observe(&self.pending_audio[..length]);
            }
            length
        };
        let bytes = self.pending_audio.split_to(length);
        self.gate.metadata_frame(false);
        if self.icy {
            self.remaining -= length;
        }
        self.pending_epoch = Some(self.gate.epoch());
        Poll::Ready(Some(Ok(Frame::data(bytes))))
    }
}
impl Body for AudioBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.lease.record.cancelled.is_cancelled() {
            return Poll::Ready(None);
        }
        if let Some(limit) = self.limit.as_mut()
            && limit.as_mut().poll(cx).is_ready()
        {
            self.lease
                .reason
                .store(DisconnectReason::DurationLimit as u8, Ordering::Relaxed);
            return Poll::Ready(None);
        }
        if self.framed
            && !self.migratable()
            && self
                .runtime
                .config
                .load()
                .routes
                .live_enabled(self.lease.requested_mount())
        {
            self.migratable.store(true, Ordering::Relaxed);
        }
        // One frame is outstanding until transport flush. This also bounds tiny-chunk
        // bookkeeping; byte-only limits would allow thousands of queued references.
        if let Some(epoch) = self.pending_epoch
            && !self.gate.poll_after(epoch, cx)
        {
            return Poll::Pending;
        }
        self.pending_epoch = None;
        if let Ok(mut wake) = self.wake.lock() {
            *wake = Some(cx.waker().clone());
        }
        self.migrate();
        if self.finish_torn_frame() {
            return self.audio_frame();
        }
        if self.lease.generation.cancelled.is_cancelled()
            && !(self.migratable() && !self.seam.boundary() && !self.pending_audio.is_empty())
        {
            self.lease.reason.store(
                DisconnectReason::SourceDisconnected as u8,
                Ordering::Relaxed,
            );
            return Poll::Ready(None);
        }
        if self.icy && self.remaining == 0 {
            let (revision, block) = match self.lease.generation.title() {
                Ok(title) => title,
                Err(_) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::InternalFault as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
            };
            let bytes = if self.last_title == Some(revision) {
                Bytes::from_static(b"\0")
            } else {
                block
            };
            self.gate.metadata_frame(true);
            self.last_title = Some(revision);
            self.remaining = crate::icy::INTERVAL;
            self.pending_epoch = Some(self.gate.epoch());
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if !self.lease.initialization.is_empty() {
            let length = self
                .lease
                .initialization
                .len()
                .min(crate::config::CHUNK_BYTES);
            let bytes = self.lease.initialization.split_to(length);
            self.gate.metadata_frame(false);
            self.pending_epoch = Some(self.gate.epoch());
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if let Some(source) = self.intro_source.clone() {
            // Look at the first live frame before committing to the intro: a clip with
            // a different sample rate or channel count would break the player's decoder.
            let generation = self.lease.generation.clone();
            loop {
                let mut peek = self.lease.cursor;
                match generation.read(&mut peek) {
                    Ok(Read::Data(bytes)) => {
                        if !source.agrees(
                            self.lease.requested_mount(),
                            self.lease.generation.metadata.media,
                            &bytes,
                        ) {
                            self.intro = Bytes::new();
                        }
                        break;
                    }
                    Ok(Read::Wait) => match self.notification.poll(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(receiver) => self.notification.set(changed(receiver)),
                    },
                    _ => break,
                }
            }
            self.intro_source = None;
        }
        if !self.intro.is_empty() {
            // The live ring keeps moving while the clip plays; follow it so a long intro
            // cannot leave this listener behind the oldest retained audio.
            if let Ok((cursor, _)) = self.lease.generation.join(self.runtime.limits.join_bytes) {
                self.lease
                    .position
                    .store(cursor.sequence, Ordering::Release);
                self.lease.cursor = cursor;
            }
            let mut length = self.intro.len().min(crate::config::CHUNK_BYTES);
            if self.icy {
                length = length.min(self.remaining);
                self.remaining -= length;
            }
            let bytes = self.intro.split_to(length);
            self.gate.metadata_frame(false);
            self.pending_epoch = Some(self.gate.epoch());
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if !self.pending_audio.is_empty() {
            return self.audio_frame();
        }
        loop {
            let generation = self.lease.generation.clone();
            match generation.read(&mut self.lease.cursor) {
                Ok(Read::Data(bytes)) => {
                    self.lease
                        .position
                        .store(self.lease.cursor.sequence, Ordering::Release);
                    self.pending_audio = bytes;
                    return self.audio_frame();
                }
                Ok(Read::Wait) => match self.notification.poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(receiver) => self.notification.set(changed(receiver)),
                },
                Ok(Read::Lagged) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::SlowConsumer as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
                Ok(Read::Closed) => {
                    if self.migrate() {
                        continue;
                    }
                    self.lease.reason.store(
                        DisconnectReason::SourceDisconnected as u8,
                        Ordering::Relaxed,
                    );
                    return Poll::Ready(None);
                }
                Err(_) => {
                    self.lease
                        .reason
                        .store(DisconnectReason::InternalFault as u8, Ordering::Relaxed);
                    return Poll::Ready(None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{error::Error, protocol::SourceMetadata};
    fn frames(payload: u8) -> Vec<u8> {
        let mut bytes = vec![payload; 417 * 3];
        for offset in [0, 417, 834] {
            bytes[offset..offset + 6].copy_from_slice(&[0xff, 0xfb, 0x90, 0, 0, 0]);
        }
        bytes
    }
    fn setup() -> Result<Arc<crate::server::Runtime>, Error> {
        let mut config: crate::config::Config = toml::from_str(
            r#"
[[mounts]]
path = "/main"
fallback = "/backup"
secret = "0123456789abcdef"
[[mounts]]
path = "/backup"
secret = "0123456789abcdef"
"#,
        )
        .map_err(|_| Error::StateUnavailable)?;
        config.limits.max_listeners = 2;
        config.limits.listeners_per_mount = 2;
        config.limits.join_bytes = 0;
        Ok(crate::server::Server::new(config)?.runtime)
    }
    fn body(runtime: Arc<crate::server::Runtime>, icy: bool) -> Result<AudioBody, Error> {
        let progress = Arc::new(crate::transport::WriteProgress::new(
            runtime.metrics.clone(),
        ));
        let lease = runtime.config.load().routes.listener(
            "/main",
            &Arc::new(tokio::sync::Semaphore::new(2)),
            Default::default(),
            progress.bytes.clone(),
            icy,
        )?;
        Ok(AudioBody::new(
            lease,
            progress.gate.clone(),
            &Arc::new(Mutex::new(None)),
            icy,
            runtime,
            progress,
            None,
        ))
    }
    fn poll(body: &mut AudioBody) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Pin::new(body).poll_frame(&mut Context::from_waker(Waker::noop()))
    }
    fn expect_audio(body: &mut AudioBody, expected: &[u8]) {
        let Poll::Ready(Some(Ok(frame))) = poll(body) else {
            panic!("expected audio")
        };
        assert_eq!(frame.into_data().unwrap_or_default().as_ref(), expected);
    }
    #[tokio::test]
    async fn body_flush_subscription_idle_failback_icy_interval_and_source_eof() -> Result<(), Error>
    {
        let runtime = setup()?;
        let main = &runtime.mounts()["/main"];
        let backup_mount = &runtime.mounts()["/backup"];
        let mut primary = main.claim(SourceMetadata::default())?;
        primary.start()?;
        let mut backup = backup_mount.claim(SourceMetadata::default())?;
        backup.start()?;
        let mut body = body(runtime.clone(), true)?;
        primary.publish(&frames(0x11), &runtime.metrics, 16384)?;
        backup.publish(&frames(0x22), &runtime.metrics, 16384)?;
        expect_audio(&mut body, &frames(0x11)[..417]);
        drop(primary);
        // Even source loss cannot transfer a body frame still owned by transport.
        assert!(poll(&mut body).is_pending());
        assert!(body.lease.serves(main));
        body.gate.flush_for_test();
        expect_audio(&mut body, &frames(0x22)[834..]);
        assert!(body.lease.serves(backup_mount));
        assert_eq!(body.remaining, crate::icy::INTERVAL - 834);
        body.gate.flush_for_test();
        assert!(poll(&mut body).is_pending());
        let mut recovered = main.claim(SourceMetadata::default())?;
        recovered.start()?;
        assert!(poll(&mut body).is_pending()); // not ready until a proven frame exists
        recovered.publish(&frames(0x33), &runtime.metrics, 16384)?;
        // The monitor wakes an otherwise idle body; its source-loss check follows
        // the new serving generation after each successful migration.
        let monitor = body
            .observation
            .lock()
            .map_err(|_| Error::StateUnavailable)?
            .clone()
            .ok_or(Error::StateUnavailable)?;
        assert!(monitor.check().is_none());
        expect_audio(&mut body, &frames(0x33)[834..]);
        assert!(body.lease.serves(main));
        assert_eq!(body.remaining, crate::icy::INTERVAL - 1251);
        body.gate.flush_for_test();
        assert!(main.disconnect_source(&recovered.generation)?);
        expect_audio(&mut body, &frames(0x22)[834..]);
        body.gate.flush_for_test();
        drop(backup);
        assert!(matches!(poll(&mut body), Poll::Ready(None)));
        drop(body);
        assert_eq!(runtime.metrics.active_listeners.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[tokio::test]
    async fn body_finishes_held_partial_frame_and_refreshes_same_revision_icy_title()
    -> Result<(), Error> {
        let runtime = setup()?;
        let main = &runtime.mounts()["/main"];
        let backup_mount = &runtime.mounts()["/backup"];
        let mut primary = main.claim(SourceMetadata::default())?;
        primary.start()?;
        let mut backup = backup_mount.claim(SourceMetadata::default())?;
        backup.start()?;
        main.update_title(crate::icy::block("Primary")?)?;
        backup_mount.update_title(crate::icy::block("Backup")?)?;
        let mut body = body(runtime.clone(), true)?;
        // Model the remaining interval after earlier frames on this connection.
        body.remaining = 100;
        primary.publish(&frames(0x11), &runtime.metrics, 16384)?;
        backup.publish(&frames(0x22), &runtime.metrics, 16384)?;
        expect_audio(&mut body, &frames(0x11)[..100]);
        body.gate.flush_for_test();
        drop(primary);
        expect_audio(&mut body, &crate::icy::block("Primary")?);
        body.gate.flush_for_test();
        // The already-held bytes complete the old frame before the splice.
        expect_audio(&mut body, &frames(0x11)[100..417]);
        body.gate.flush_for_test();
        expect_audio(&mut body, &frames(0x22)[834..]);
        assert!(body.lease.serves(backup_mount));
        body.gate.flush_for_test();
        body.remaining = 0;
        expect_audio(&mut body, &crate::icy::block("Backup")?);
        Ok(())
    }
    #[tokio::test]
    async fn body_partial_frame_eof_and_incompatible_destination_close_safely() -> Result<(), Error>
    {
        for partial in [false, true] {
            let runtime = setup()?;
            let mut primary = runtime.mounts()["/main"].claim(SourceMetadata::default())?;
            primary.start()?;
            let mut backup = runtime.mounts()["/backup"].claim(SourceMetadata::default())?;
            backup.start()?;
            let mut body = body(runtime.clone(), false)?;
            let data = frames(0x11);
            let bytes = if partial { &data[..100] } else { &data[..417] };
            primary.publish(bytes, &runtime.metrics, 16384)?;
            expect_audio(&mut body, bytes);
            body.gate.flush_for_test();
            let mut other = frames(0x22);
            if !partial {
                for offset in [0, 417, 834] {
                    other[offset + 3] = 0xc0;
                }
            }
            backup.publish(&other, &runtime.metrics, 16384)?;
            drop(primary);
            assert!(matches!(poll(&mut body), Poll::Ready(None)));
            assert!(body.lease.serves(&runtime.mounts()["/main"]));
        }
        Ok(())
    }

    #[tokio::test]
    async fn silence_completes_a_torn_frame_keeps_the_stream_going_and_rejoins_the_source()
    -> Result<(), Error> {
        let mut config: crate::config::Config = toml::from_str(
            r#"
[[mounts]]
path = "/live"
silence = true
secret = "0123456789abcdef"
"#,
        )
        .map_err(|_| Error::StateUnavailable)?;
        config.limits.max_listeners = 2;
        config.limits.listeners_per_mount = 2;
        config.limits.join_bytes = 0;
        let runtime = crate::server::Server::new(config)?.runtime;
        let mount = &runtime.mounts()["/live"];
        let mut source = mount.claim(SourceMetadata::default())?;
        source.start()?;
        let progress = Arc::new(crate::transport::WriteProgress::new(
            runtime.metrics.clone(),
        ));
        let lease = runtime.config.load().routes.listener(
            "/live",
            &Arc::new(tokio::sync::Semaphore::new(2)),
            Default::default(),
            progress.bytes.clone(),
            false,
        )?;
        let mut body = AudioBody::new(
            lease,
            progress.gate.clone(),
            &Arc::new(Mutex::new(None)),
            false,
            runtime.clone(),
            progress,
            None,
        );
        // One whole frame and the first hundred bytes of the next. Joint stereo, as most
        // encoders send, which silence (plain stereo) does not match.
        let joint = |mut data: Vec<u8>| {
            for offset in [0, 417, 834] {
                data[offset + 3] = 0x40;
            }
            data
        };
        let data = joint(frames(0x11));
        source.publish(&data[..517], &runtime.metrics, 16384)?;
        expect_audio(&mut body, &data[..417]);
        body.gate.flush_for_test();
        expect_audio(&mut body, &data[417..517]);
        body.gate.flush_for_test();
        drop(source);
        // The encoder died mid-frame. The frame is finished so the stream stays valid...
        expect_audio(&mut body, &[0u8; 317]);
        body.gate.flush_for_test();
        // ...and the listener, still connected, hears silence frame by frame.
        let mut silence: Vec<Bytes> = Vec::new();
        for _ in 0..200 {
            if silence.len() == 5 {
                break;
            }
            if let Poll::Ready(Some(Ok(frame))) = poll(&mut body) {
                silence.push(frame.into_data().unwrap_or_default());
                body.gate.flush_for_test();
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        assert_eq!(silence.len(), 5, "silence should keep flowing in real time");
        assert!(body.lease.generation.silent);
        for frame in &silence {
            // 64 kbit/s, 44.1 kHz, stereo; the padding bit alternates.
            assert!(
                matches!(&frame[..4], [0xff, 0xfb, 0x50 | 0x52, 0x00]),
                "{:02x?}",
                &frame[..4]
            );
            assert!(frame[4..].iter().all(|byte| *byte == 0));
        }
        assert_eq!(runtime.metrics.active_listeners.load(Ordering::Relaxed), 1);
        // The encoder reconnects; there is no conflict, and the listener moves to it.
        let mut again = mount.claim(SourceMetadata::default())?;
        again.start()?;
        again.publish(&joint(frames(0x33)), &runtime.metrics, 16384)?;
        let Poll::Ready(Some(Ok(_))) = poll(&mut body) else {
            panic!("expected audio");
        };
        assert!(!body.lease.generation.silent);
        assert!(Arc::ptr_eq(&body.lease.generation, &again.generation));
        // And back: the source's own key was adopted afresh, so it can be lost again.
        body.gate.flush_for_test();
        drop(again);
        let mut back = false;
        for _ in 0..200 {
            if let Poll::Ready(Some(Ok(_))) = poll(&mut body) {
                body.gate.flush_for_test();
            }
            if body.lease.generation.silent {
                back = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(back, "the listener should be on silence again");
        Ok(())
    }
}
