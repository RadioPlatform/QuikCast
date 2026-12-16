use super::{
    PLAYLIST_CAP,
    budget::{Charge, UploadCount, count},
    format::{Format, Kind},
    mp4, packed,
    store::{Hls, MediaContext, Stream},
    ts,
    types::{Master, Publication, RenditionInput, Revision},
};
use crate::{
    error::Error,
    protocol::{Framing, Head},
    server::{HttpBody, error_response, finite},
    transport::WriteProgress,
};
use bytes::Bytes;
use http::{
    Method, Response, StatusCode,
    header::{
        ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
        IF_NONE_MATCH, RANGE, WWW_AUTHENTICATE,
    },
};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tokio::time::{timeout, timeout_at};

fn number(value: &str) -> Result<u64, Error> {
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::MalformedRequest);
    }
    let number = value.parse().map_err(|_| Error::MalformedRequest)?;
    if format!("{number}") != value {
        return Err(Error::MalformedRequest);
    }
    Ok(number)
}
fn token(head: &Head, name: &str) -> Result<u64, Error> {
    number(
        head.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::MalformedRequest)?,
    )
}
fn content_type(head: &Head, mime: &str) -> Result<(), Error> {
    if head
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next() == Some(mime))
    {
        Ok(())
    } else {
        Err(Error::UnsupportedMedia)
    }
}
fn empty(head: &Head) -> Result<(), Error> {
    if matches!(head.framing, Framing::Raw | Framing::Length(0)) {
        Ok(())
    } else {
        Err(Error::MalformedRequest)
    }
}
async fn read(
    mut body: Incoming,
    head: &Head,
    charge: &Charge,
    cap: usize,
    deadline: tokio::time::Instant,
) -> Result<Vec<u8>, Error> {
    if let Framing::Length(n) = head.framing
        && n > cap as u64
    {
        return Err(Error::BodyTooLarge);
    }
    let mut bytes = charge.buffer(cap)?;
    loop {
        let frame = timeout_at(deadline, timeout(Duration::from_secs(10), body.frame()))
            .await
            .map_err(|_| Error::SourceTimeout)?
            .map_err(|_| Error::SourceTimeout)?;
        let Some(frame) = frame else {
            break;
        };
        let frame = frame?;
        if frame.is_trailers() {
            return Err(Error::MalformedRequest);
        }
        if let Ok(data) = frame.into_data() {
            if data.len() > cap - bytes.len() {
                return Err(Error::BodyTooLarge);
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(bytes)
}
fn created(generation: u64) -> Response<HttpBody> {
    json(
        StatusCode::CREATED,
        format!("{{\"generation\":\"{generation}\",\"revision\":0}}\n"),
    )
}
fn revision(revision: u64) -> Response<HttpBody> {
    json(StatusCode::OK, format!("{{\"revision\":{revision}}}\n"))
}
fn json(status: StatusCode, text: String) -> Response<HttpBody> {
    let mut response = finite(status, text);
    response.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}
struct PublicObject {
    bytes: Bytes,
    tag: String,
    mime: &'static str,
    kind: Kind,
    /// In-memory objects are named by generation and never change; files in a
    /// served directory may be rewritten, so they get a bounded lifetime instead.
    immutable: bool,
}
enum Api {
    Master,
    Rendition,
    Publication,
    End,
}
impl Hls {
    pub(crate) async fn route(
        &self,
        request: hyper::Request<Incoming>,
        head: &Head,
        admin: bool,
        progress: &WriteProgress,
        credential: Option<std::sync::Arc<crate::auth::Credential>>,
        config: &crate::reload::Snapshot,
    ) -> Response<HttpBody> {
        count(&self.metrics.hls_requests);
        let result = if admin && head.path.starts_with("/internal/v1/hls/") {
            match &credential {
                Some(credential) => self.mutate(request.into_body(), head, credential).await,
                None => Err(Error::NotFound),
            }
        } else if !admin && head.path.starts_with("/hls/") {
            if head.method == Method::GET {
                count(&self.metrics.hls_get_responses);
            }
            if head.method == Method::HEAD {
                count(&self.metrics.hls_head_responses);
            }
            let identity = head.path.split('/').take(3).collect::<Vec<_>>().join("/");
            let grant = if matches!(head.method, Method::GET | Method::HEAD) {
                match config
                    .hls_listener_auth
                    .get(&identity)
                    .map(|p| p.verify(&identity, &head.query, head.connection.client_ip))
                    .transpose()
                {
                    Ok(grant) => grant.flatten(),
                    Err(()) => {
                        count(&self.metrics.hls_signed_auth_denied);
                        count(&self.metrics.hls_rejections);
                        return crate::server::signed_auth_denied(head);
                    }
                }
            } else {
                None
            };
            self.serve_public(head, config.hls_cors.as_ref(), grant.as_ref())
                .await
        } else {
            Err(Error::NotFound)
        };
        match result {
            Ok(response) => {
                if !admin {
                    if matches!(
                        response.status(),
                        StatusCode::OK | StatusCode::PARTIAL_CONTENT
                    ) && matches!(head.method, Method::GET | Method::HEAD)
                    {
                        progress.hls.store(true, Ordering::Relaxed);
                    }
                    match response.status() {
                        StatusCode::PARTIAL_CONTENT => count(&self.metrics.hls_partial_responses),
                        StatusCode::NOT_MODIFIED => count(&self.metrics.hls_not_modified_responses),
                        StatusCode::RANGE_NOT_SATISFIABLE => {
                            count(&self.metrics.hls_range_rejections)
                        }
                        _ => {}
                    }
                }
                if response.status().is_client_error() || response.status().is_server_error() {
                    count(&self.metrics.hls_rejections);
                }
                response
            }
            Err(error) => {
                tracing::debug!(reason = hls_error_reason(&error), "HLS request rejected");
                count(&self.metrics.hls_rejections);
                let mut response = error_response(&error, &self.metrics);
                if matches!(error, Error::Unauthorized) {
                    response.headers_mut().insert(
                        WWW_AUTHENTICATE,
                        http::HeaderValue::from_static("Basic realm=\"Quikcast HLS\""),
                    );
                }
                response
            }
        }
    }
    /// Serve a public request, from the in-memory store or, when no ingested stream
    /// has that name, from the configured directory.
    async fn serve_public(
        &self,
        head: &Head,
        cors: Option<&http::HeaderValue>,
        grant: Option<&crate::listener_auth::Grant>,
    ) -> Result<Response<HttpBody>, Error> {
        let preloaded = self.directory_object(head).await?;
        let kind = preloaded.as_ref().map(|object| object.kind);
        let response = self.respond(head, cors, grant, preloaded)?;
        if let (Some(kind), Some(directory)) = (kind, &self.directory)
            && head.method == Method::GET
            && matches!(
                response.status(),
                StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
            )
            && let Some(stream) = head.path.split('/').nth(2)
        {
            let user_agent = head.connection.user_agent.as_deref();
            let bytes = response
                .headers()
                .get(http::header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if directory.record(stream, head.connection.client_ip, user_agent, kind, bytes) {
                self.metrics
                    .history
                    .start_estimated(head.connection.client_ip);
            }
        }
        Ok(response)
    }
    /// `Ok(None)` means the request belongs to the in-memory store (or is not a read).
    async fn directory_object(&self, head: &Head) -> Result<Option<PublicObject>, Error> {
        let Some(directory) = &self.directory else {
            return Ok(None);
        };
        if !matches!(head.method, Method::GET | Method::HEAD) {
            return Ok(None);
        }
        empty(head)?;
        let parts: Vec<_> = head.path.trim_start_matches('/').split('/').collect();
        if parts.len() < 3 || parts[0] != "hls" {
            return Ok(None);
        }
        match self.stream(parts[1], None) {
            Ok(_) => return Ok(None),
            Err(Error::NotFound) => {}
            Err(error) => return Err(error),
        }
        let loaded = directory.load(parts[1], &parts[2..]).await?;
        Ok(Some(PublicObject {
            bytes: loaded.bytes,
            tag: loaded.tag,
            mime: loaded.mime,
            kind: loaded.kind,
            immutable: false,
        }))
    }
    async fn mutate(
        &self,
        body: Incoming,
        head: &Head,
        credential: &crate::auth::Credential,
    ) -> Result<Response<HttpBody>, Error> {
        if !credential.accepts(head.headers.get("authorization")) {
            return Err(Error::Unauthorized);
        }
        // Option A: every new producer mutation/upload is rejected at request admission.
        // Previously admitted requests retain ownership and may finish through normal lifecycle.
        if head.method != Method::GET {
            self.lifecycle.admit()?;
        }
        if !head.query.is_empty() {
            return Err(Error::MalformedRequest);
        }
        let parts: Vec<_> = head.path.trim_start_matches('/').split('/').collect();
        if parts.len() < 5 || parts[..4] != ["internal", "v1", "hls", "streams"] {
            return Err(Error::NotFound);
        }
        let stream_name = parts[4];
        if parts.len() == 5 && head.method == Method::PUT {
            empty(head)?;
            return Ok(created(self.register(stream_name)?));
        }
        if head.method == Method::GET
            && (parts.len() == 5 || (parts.len() == 7 && parts[5] == "renditions"))
        {
            empty(head)?;
            let stream = self.stream(stream_name, None)?;
            return self.inspect(&stream, parts.get(6).copied());
        }
        let stream = self.stream(stream_name, Some(token(head, "x-hls-generation")?))?;
        if parts.len() == 5 && head.method == Method::DELETE {
            empty(head)?;
            self.delete_stream(&stream)?;
            return Ok(finite(StatusCode::NO_CONTENT, Bytes::new()));
        }
        if parts.len() == 6 && parts[5] == "end" && head.method == Method::POST {
            empty(head)?;
            self.end_stream(&stream)?;
            return Ok(finite(StatusCode::NO_CONTENT, Bytes::new()));
        }
        if parts.len() == 9
            && parts[5] == "renditions"
            && parts[7] == "segments"
            && head.method == Method::PUT
        {
            return self.upload(body, head, &stream, parts[6], parts[8]).await;
        }
        if parts.len() == 9
            && parts[5] == "renditions"
            && parts[7] == "initializations"
            && head.method == Method::PUT
        {
            return self
                .upload_initialization(body, head, &stream, parts[6], parts[8])
                .await;
        }
        if parts.len() == 7 && parts[5] == "renditions" && head.method == Method::DELETE {
            empty(head)?;
            let rendition = self.rendition(
                &stream,
                parts[6],
                Some(token(head, "x-hls-rendition-generation")?),
            )?;
            self.delete_rendition(&stream, parts[6], &rendition)?;
            return Ok(finite(StatusCode::NO_CONTENT, Bytes::new()));
        }
        let api = match parts.as_slice() {
            [_, _, _, _, _, "master"] if head.method == Method::PUT => Api::Master,
            [_, _, _, _, _, "renditions", _] if head.method == Method::PUT => Api::Rendition,
            [_, _, _, _, _, "renditions", _, "publication"] if head.method == Method::PUT => {
                Api::Publication
            }
            [_, _, _, _, _, "renditions", _, "end"] if head.method == Method::POST => Api::End,
            _ => return Err(Error::NotFound),
        };
        self.mutate_json(body, head, &stream, &parts, api).await
    }
    async fn upload(
        &self,
        body: Incoming,
        head: &Head,
        stream: &Stream,
        rendition_name: &str,
        sequence_name: &str,
    ) -> Result<Response<HttpBody>, Error> {
        if matches!(head.framing, Framing::Raw | Framing::Length(0)) {
            return Err(Error::MalformedRequest);
        }
        let rendition = self.rendition(
            stream,
            rendition_name,
            Some(token(head, "x-hls-rendition-generation")?),
        )?;
        content_type(head, rendition.format.mime())?;
        let initialization = if rendition.format == Format::Fmp4 {
            let id = token(head, "x-hls-initialization")?;
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            let init = state
                .initializations
                .get(&id)
                .cloned()
                .ok_or(Error::HlsConflict)?;
            if std::sync::Arc::strong_count(&init) == 2 && init.expires <= Instant::now() {
                return Err(Error::HlsConflict);
            }
            Some(init)
        } else {
            if head.headers.contains_key("x-hls-initialization") {
                return Err(Error::MalformedRequest);
            }
            None
        };
        let sequence = number(sequence_name)?;
        let duration_ms = u32::try_from(token(head, "x-hls-duration-ms")?)
            .map_err(|_| Error::MalformedRequest)?;
        {
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            if state.deleted
                || state.ended
                || state.segments.contains_key(&sequence)
                || state.expired_floor.is_some_and(|floor| sequence <= floor)
                || state.retired.binary_search(&sequence).is_ok()
            {
                return Err(Error::HlsConflict);
            }
            if state.segments.len() + state.retired.len() + state.initializations.len()
                >= self.config.max_segments
            {
                return Err(Error::CapacityExhausted);
            }
            if duration_ms == 0
                || u64::from(duration_ms) + 500 >= (u64::from(rendition.target) + 1) * 1000
            {
                return Err(Error::MalformedRequest);
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let discontinuity = match head
            .headers
            .get("x-hls-discontinuity")
            .map(|v| v.as_bytes())
        {
            None | Some(b"0") => false,
            Some(b"1") => true,
            _ => return Err(Error::MalformedRequest),
        };
        let _permit = self
            .uploads
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let _count = UploadCount::new(&self.metrics);
        let charge = Charge::new(
            &self.global,
            Some(&rendition.budget),
            self.config.max_segment_bytes
                + if rendition.format == Format::Fmp4 {
                    256
                } else {
                    128
                },
            &self.metrics,
        )?;
        let bytes = read(body, head, &charge, self.config.max_segment_bytes, deadline).await?;
        let mut start = None;
        let properties = match rendition.format {
            Format::MpegTs => {
                ts::validate(&bytes)?;
                None
            }
            Format::PackedAac | Format::PackedMp3 => {
                Some(packed::validate(&bytes, rendition.format)?)
            }
            Format::Fmp4 => {
                start = Some(mp4::fragment(
                    &bytes,
                    &initialization.as_ref().ok_or(Error::HlsConflict)?.info,
                )?);
                None
            }
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::SourceTimeout);
        }
        let length = bytes.len();
        self.accept(
            &rendition,
            sequence,
            duration_ms,
            discontinuity,
            MediaContext {
                initialization,
                properties,
                start,
            },
            charge.freeze(bytes),
        )?;
        tracing::debug!(
            rendition = rendition_name,
            container = rendition.format.container(),
            codec = rendition.codec,
            object_kind = "media",
            bytes = length,
            "HLS object accepted"
        );
        Ok(finite(StatusCode::CREATED, Bytes::new()))
    }
    async fn upload_initialization(
        &self,
        body: Incoming,
        head: &Head,
        stream: &Stream,
        name: &str,
        id: &str,
    ) -> Result<Response<HttpBody>, Error> {
        let rendition = self.rendition(
            stream,
            name,
            Some(token(head, "x-hls-rendition-generation")?),
        )?;
        if rendition.format != Format::Fmp4 {
            return Err(Error::UnsupportedMedia);
        }
        content_type(head, Format::Fmp4.mime())?;
        if matches!(head.framing, Framing::Raw | Framing::Length(0))
            || head.headers.contains_key("x-hls-duration-ms")
            || head.headers.contains_key("x-hls-initialization")
            || head.headers.contains_key("x-hls-discontinuity")
        {
            return Err(Error::MalformedRequest);
        }
        let id = number(id)?;
        {
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            if state.deleted
                || state.ended
                || state.initializations.contains_key(&id)
                || state.initialization_floor.is_some_and(|floor| id <= floor)
            {
                return Err(Error::HlsConflict);
            }
            if state.segments.len() + state.retired.len() + state.initializations.len()
                >= self.config.max_segments
            {
                return Err(Error::CapacityExhausted);
            }
        }
        let _permit = self
            .uploads
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let _count = UploadCount::new(&self.metrics);
        let cap = self.config.max_segment_bytes.min(mp4::INIT_CAP);
        let charge = Charge::new(
            &self.global,
            Some(&rendition.budget),
            cap + 512,
            &self.metrics,
        )?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let bytes = read(body, head, &charge, cap, deadline).await?;
        let info = mp4::initialization(&bytes, rendition.codec)?;
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::SourceTimeout);
        }
        let length = bytes.len();
        self.accept_initialization(&rendition, id, info, charge.freeze(bytes))?;
        tracing::debug!(
            rendition = name,
            container = "fmp4",
            codec = rendition.codec,
            object_kind = "initialization",
            bytes = length,
            "HLS object accepted"
        );
        Ok(finite(StatusCode::CREATED, Bytes::new()))
    }
    async fn mutate_json(
        &self,
        body: Incoming,
        head: &Head,
        stream: &Stream,
        parts: &[&str],
        api: Api,
    ) -> Result<Response<HttpBody>, Error> {
        content_type(head, "application/json")?;
        let _permit = self
            .mutations
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let charge = Charge::new(
            &self.global,
            None,
            2 * PLAYLIST_CAP + 64 * 1024,
            &self.metrics,
        )?;
        let bytes = read(
            body,
            head,
            &charge,
            PLAYLIST_CAP,
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await?;
        match api {
            Api::Master => {
                let input: Master =
                    serde_json::from_slice(&bytes).map_err(|_| Error::MalformedRequest)?;
                Ok(revision(self.master(stream, input)?))
            }
            Api::Rendition => {
                let input: RenditionInput =
                    serde_json::from_slice(&bytes).map_err(|_| Error::MalformedRequest)?;
                Ok(created(self.register_rendition(stream, parts[6], input)?))
            }
            Api::Publication => {
                let rendition = self.rendition(
                    stream,
                    parts[6],
                    Some(token(head, "x-hls-rendition-generation")?),
                )?;
                let input: Publication =
                    serde_json::from_slice(&bytes).map_err(|_| Error::MalformedRequest)?;
                Ok(revision(self.publish(&rendition, input)?))
            }
            Api::End => {
                let rendition = self.rendition(
                    stream,
                    parts[6],
                    Some(token(head, "x-hls-rendition-generation")?),
                )?;
                let input: Revision =
                    serde_json::from_slice(&bytes).map_err(|_| Error::MalformedRequest)?;
                Ok(revision(
                    self.end_rendition(&rendition, input.expected_revision)?,
                ))
            }
        }
    }
    fn inspect(&self, stream: &Stream, name: Option<&str>) -> Result<Response<HttpBody>, Error> {
        let _permit = self
            .mutations
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::CapacityExhausted)?;
        let charge = Charge::new(&self.global, None, 16 * 1024 + 4096, &self.metrics)?;
        let text = if let Some(name) = name {
            let rendition = self.rendition(stream, name, None)?;
            let state = rendition
                .state
                .lock()
                .map_err(|_| Error::StateUnavailable)?;
            serde_json::to_string(&serde_json::json!({
                "generation":rendition.generation.to_string(),"revision":state.revision,
                "ended":state.ended,"deleted":state.deleted,"segments":state.segments.len(),
                "format":rendition.format,"container":rendition.format.container(),"codec":rendition.codec,
                "content_type":rendition.format.mime(),"initialization_object_count":state.initializations.len(),
                "initialization_object":state.current_initialization.as_ref().map(|init|format!("{}-init-{}.mp4",rendition.generation,init.id)),
                "audio_properties":state.configuration.as_ref().map(|config|config.properties).or(state.packed_properties)
            })).map_err(|_|Error::StateUnavailable)?
        } else {
            let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
            format!(
                "{{\"generation\":\"{}\",\"revision\":{},\"ended\":{},\"deleted\":{},\"renditions\":{}}}\n",
                stream.generation,
                state.revision,
                state.ended,
                state.deleted,
                state.renditions.len()
            )
        };
        let mut bytes = charge.buffer(16 * 1024)?;
        bytes.extend_from_slice(text.as_bytes());
        let mut response = finite(StatusCode::OK, charge.freeze(bytes));
        response.headers_mut().insert(
            CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        response
            .headers_mut()
            .insert(CACHE_CONTROL, http::HeaderValue::from_static("no-store"));
        Ok(response)
    }
    fn public_object(
        &self,
        parts: &[&str],
        stream: &Stream,
        grant: Option<&crate::listener_auth::Grant>,
    ) -> Result<PublicObject, Error> {
        if parts.len() == 3 && parts[2] == super::dash::MANIFEST {
            let (bytes, tag) = self.dash_manifest(stream, grant.map(|g| g.query.as_str()))?;
            return Ok(PublicObject {
                bytes,
                tag,
                mime: super::dash::MPD_MIME,
                kind: Kind::Playlist,
                immutable: false,
            });
        }
        if parts.len() == 3 && parts[2] == "master.m3u8" {
            let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
            if state.deleted {
                return Err(Error::NotFound);
            }
            let snapshot = state.master.as_ref().ok_or(Error::NotFound)?;
            return Ok(PublicObject {
                bytes: snapshot.bytes.clone(),
                tag: snapshot.tag.clone(),
                mime: "application/vnd.apple.mpegurl",
                kind: Kind::Playlist,
                immutable: true,
            });
        }
        if parts.len() != 4 {
            return Err(Error::NotFound);
        }
        let rendition = self.rendition(stream, parts[2], None)?;
        let state = rendition
            .state
            .lock()
            .map_err(|_| Error::StateUnavailable)?;
        if parts[3] == "index.m3u8" {
            if state.deleted {
                return Err(Error::NotFound);
            }
            let snapshot = state.snapshot.as_ref().ok_or(Error::NotFound)?;
            return Ok(PublicObject {
                bytes: snapshot.bytes.clone(),
                tag: snapshot.tag.clone(),
                mime: "application/vnd.apple.mpegurl",
                kind: Kind::Playlist,
                immutable: true,
            });
        }
        if let Some(file) = parts[3].strip_suffix(".mp4") {
            let (generation, id) = file.split_once("-init-").ok_or(Error::NotFound)?;
            if number(generation)? != rendition.generation {
                return Err(Error::NotFound);
            }
            let init = state
                .initializations
                .get(&number(id)?)
                .ok_or(Error::NotFound)?;
            if std::sync::Arc::strong_count(init) == 1 && init.expires <= Instant::now() {
                return Err(Error::NotFound);
            }
            return Ok(PublicObject {
                bytes: init.bytes.clone(),
                tag: format!("\"{}-init-{}\"", rendition.generation, init.id),
                mime: init.format.mime(),
                kind: init.kind,
                immutable: true,
            });
        }
        let (file, extension) = parts[3].rsplit_once('.').ok_or(Error::NotFound)?;
        if extension != rendition.format.extension() {
            return Err(Error::NotFound);
        }
        let (generation, sequence) = file.split_once('-').ok_or(Error::NotFound)?;
        if number(generation)? != rendition.generation {
            return Err(Error::NotFound);
        }
        let sequence = number(sequence)?;
        let segment = state.segments.get(&sequence).ok_or(Error::NotFound)?;
        // Accepted staging is available by object URI, but never appears in a playlist before publication.
        if !segment.advertised && segment.expires <= Instant::now() {
            return Err(Error::NotFound);
        }
        Ok(PublicObject {
            bytes: segment.bytes.clone(),
            tag: format!("\"{}-{sequence}\"", rendition.generation),
            mime: segment.format.mime(),
            kind: segment.kind,
            immutable: true,
        })
    }
    #[cfg(test)]
    pub(super) fn serve(
        &self,
        head: &Head,
        cors: Option<&http::HeaderValue>,
    ) -> Result<Response<HttpBody>, Error> {
        self.respond(head, cors, None, None)
    }
    fn respond(
        &self,
        head: &Head,
        cors: Option<&http::HeaderValue>,
        grant: Option<&crate::listener_auth::Grant>,
        preloaded: Option<PublicObject>,
    ) -> Result<Response<HttpBody>, Error> {
        empty(head)?;
        if head.method == Method::OPTIONS {
            if cors.is_none() {
                return Ok(super_method_not_allowed());
            }
            let mut response = finite(StatusCode::NO_CONTENT, Bytes::new());
            self.cors(&mut response, cors)?;
            response.headers_mut().insert(
                "access-control-allow-methods",
                http::HeaderValue::from_static("GET, HEAD, OPTIONS"),
            );
            response.headers_mut().insert(
                "access-control-allow-headers",
                http::HeaderValue::from_static("Range, If-None-Match, If-Range"),
            );
            return Ok(response);
        }
        if head.method != Method::GET && head.method != Method::HEAD {
            return Ok(super_method_not_allowed());
        }
        let parts: Vec<_> = head.path.trim_start_matches('/').split('/').collect();
        if parts.len() < 3 {
            return Err(Error::NotFound);
        }
        if let Some((_, extension)) = parts[parts.len() - 1].rsplit_once('.') {
            let extension = extension.to_ascii_lowercase();
            if (extension == "mpd" && !self.config.dash)
                || (extension == "m3u8" && !self.config.hls)
            {
                return Err(Error::NotFound);
            }
        }
        let from_directory = preloaded.is_some();
        let PublicObject {
            mut bytes,
            mut tag,
            mime,
            kind,
            immutable,
        } = match preloaded {
            Some(object) => object,
            None => {
                let stream = self.stream(parts[1], None)?;
                self.public_object(&parts, &stream, grant)?
            }
        };
        let playlist = kind == Kind::Playlist;
        let manifest = mime == super::dash::MPD_MIME;
        // Generated manifests carry the signed query themselves. A manifest read from a
        // directory cannot be rewritten safely, so signed streams do not serve it.
        if manifest && from_directory && grant.is_some() {
            return Err(Error::NotFound);
        }
        if playlist
            && !manifest
            && let Some(grant) = grant
        {
            let charge = Charge::new(&self.global, None, 4 * PLAYLIST_CAP, &self.metrics)?;
            let mut output = charge.buffer(4 * PLAYLIST_CAP)?;
            propagate_playlist(&bytes, &grant.query, &mut output)?;
            bytes = charge.freeze(output);
            use sha2::Digest;
            tag = format!("\"{:x}\"", sha2::Sha256::digest(&bytes));
        }
        let unchanged = if_none_match(&head.headers, &tag);
        let length = bytes.len();
        // RFC 9110 section 14.2 defines Range only for GET. If-Range selects
        // between the requested range and the full representation: a strong
        // validator match honors the range, any other value sends 200
        // (section 13.1.5). Dates never match; no Last-Modified is emitted.
        let range = if !unchanged
            && !playlist
            && head.method == Method::GET
            && if_range_allows(&head.headers, &tag)
        {
            byte_range(&head.headers, length)
        } else {
            Ok(None)
        };
        let (status, selected, content_range) = if unchanged {
            (StatusCode::NOT_MODIFIED, None, None)
        } else {
            match range {
                Ok(Some(slice)) => (
                    StatusCode::PARTIAL_CONTENT,
                    Some(slice.clone()),
                    Some(format!("bytes {}-{}/{length}", slice.start, slice.end - 1)),
                ),
                Ok(None) => (StatusCode::OK, Some(0..length), None),
                Err(()) => (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    None,
                    Some(format!("bytes */{length}")),
                ),
            }
        };
        if kind == Kind::MediaSegment && selected.is_some() && head.method == Method::GET {
            crate::observability::add(&self.metrics.hls_segments_served, 1);
        }
        let selected_length = selected.as_ref().map_or(0, |slice| slice.len());
        let body = if head.method == Method::HEAD {
            Bytes::new()
        } else {
            selected.map_or_else(Bytes::new, |slice| bytes.slice(slice))
        };
        let mut response = finite(status, body);
        if !playlist {
            response
                .headers_mut()
                .insert(ACCEPT_RANGES, http::HeaderValue::from_static("bytes"));
        }
        if let Some(value) = content_range {
            response.headers_mut().insert(
                CONTENT_RANGE,
                http::HeaderValue::from_str(&value).map_err(|_| Error::StateUnavailable)?,
            );
        }
        response
            .headers_mut()
            .insert(CONTENT_TYPE, http::HeaderValue::from_static(mime));
        response.headers_mut().insert(
            ETAG,
            http::HeaderValue::from_str(&tag).map_err(|_| Error::StateUnavailable)?,
        );
        response.headers_mut().insert(
            CACHE_CONTROL,
            http::HeaderValue::from_static(if grant.is_some() {
                "private, no-store"
            } else if playlist {
                "no-cache"
            } else if !immutable {
                "public, max-age=3600"
            } else {
                "public, max-age=31536000, immutable"
            }),
        );
        if !unchanged {
            response.headers_mut().insert(
                CONTENT_LENGTH,
                http::HeaderValue::from_str(&selected_length.to_string())
                    .map_err(|_| Error::StateUnavailable)?,
            );
        }
        self.cors(&mut response, cors)?;
        Ok(response)
    }
    fn cors(
        &self,
        response: &mut Response<HttpBody>,
        cors: Option<&http::HeaderValue>,
    ) -> Result<(), Error> {
        if let Some(origin) = cors {
            response
                .headers_mut()
                .insert("access-control-allow-origin", origin.clone());
            response.headers_mut().insert(
                "access-control-expose-headers",
                http::HeaderValue::from_static("ETag, Accept-Ranges, Content-Range"),
            );
        }
        Ok(())
    }
}
// No structured conditional/range headers are provided by `http`. Scan bounded
// header bytes without building a validator/range list. Invalid conditions are
// ignored as a whole; weak comparison is required for If-None-Match on GET/HEAD.
fn if_none_match(headers: &http::HeaderMap, tag: &str) -> bool {
    let mut matched = false;
    let mut values = headers.get_all(IF_NONE_MATCH).iter();
    if let Some(value) = values.next()
        && trim_ows(value.as_bytes()) == b"*"
    {
        return values.next().is_none();
    }
    let mut validators = 0;
    for value in headers.get_all(IF_NONE_MATCH) {
        let mut rest = value.as_bytes();
        loop {
            rest = trim_ows(rest);
            if rest.is_empty() {
                break;
            }
            if rest.first() == Some(&b',') {
                rest = &rest[1..];
                continue;
            }
            if rest.starts_with(b"W/") {
                rest = &rest[2..];
            }
            if rest.first() != Some(&b'"') {
                return false;
            }
            let Some(end) = rest[1..].iter().position(|b| *b == b'"').map(|i| i + 1) else {
                return false;
            };
            if !rest[1..end]
                .iter()
                .all(|b| *b == 0x21 || (0x23..=0x7e).contains(b) || *b >= 0x80)
            {
                return false;
            }
            matched |= &rest[..=end] == tag.as_bytes();
            validators += 1;
            rest = trim_ows(&rest[end + 1..]);
            if rest.is_empty() {
                break;
            }
            if rest.first() != Some(&b',') {
                return false;
            }
            rest = &rest[1..];
        }
    }
    matched && validators > 0
}
// RFC 9110 section 13.1.5: If-Range carries exactly one validator. A strong
// entity-tag match keeps the requested range; anything else (weak tag, date,
// multiple fields, mismatch) falls back to the full representation. Absence
// also keeps the range path. Comparison is byte-exact with no allocation.
fn if_range_allows(headers: &http::HeaderMap, tag: &str) -> bool {
    let mut values = headers.get_all("if-range").iter();
    let Some(value) = values.next() else {
        return true;
    };
    if values.next().is_some() {
        return false;
    }
    trim_ows(value.as_bytes()) == tag.as_bytes()
}
fn trim_ows(value: &[u8]) -> &[u8] {
    let start = value
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t'))
        .map_or(start, |i| i + 1);
    &value[start..end]
}

// Half-open offsets use the object's native length type; clamping precedes
// incrementing an inclusive end. No allocations depend on client offsets.
fn byte_range(
    headers: &http::HeaderMap,
    length: usize,
) -> Result<Option<std::ops::Range<usize>>, ()> {
    let mut values = headers.get_all(RANGE).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    let value = value.to_str().map_err(|_| ())?.trim_matches([' ', '\t']);
    let (unit, set) = value.split_once('=').ok_or(())?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Ok(None);
    }
    if length == 0 || set.contains(',') {
        return Err(());
    }
    let (start, end) = set.trim_matches([' ', '\t']).split_once('-').ok_or(())?;
    let decimal = |text: &str| -> Result<usize, ()> {
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        text.parse().map_err(|_| ())
    };
    let slice = if start.is_empty() {
        let suffix = decimal(end)?;
        if suffix == 0 {
            return Err(());
        }
        length.saturating_sub(suffix)..length
    } else {
        let start = decimal(start)?;
        if start >= length {
            return Err(());
        }
        let end = if end.is_empty() {
            length - 1
        } else {
            decimal(end)?
        };
        if end < start {
            return Err(());
        }
        start..end.min(length - 1).checked_add(1).ok_or(())?
    };
    Ok(Some(slice))
}

fn super_method_not_allowed() -> Response<HttpBody> {
    let mut response = finite(StatusCode::METHOD_NOT_ALLOWED, Bytes::new());
    response.headers_mut().insert(
        "allow",
        http::HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    response
}

/// Generated playlists contain only relative object lines and EXT-X-MAP URI attributes.
/// Rewrite response bytes, never the shared publication; copy only verified auth fields.
fn propagate_playlist(bytes: &[u8], query: &str, output: &mut Vec<u8>) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::StateUnavailable)?;
    for line in text.split_inclusive('\n') {
        let rewritten = if let Some((prefix, rest)) = line.split_once("URI=\"") {
            let (uri, suffix) = rest.split_once('"').ok_or(Error::StateUnavailable)?;
            format!("{prefix}URI=\"{uri}?{query}\"{suffix}")
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            let uri = line.trim_end_matches('\n');
            format!(
                "{uri}?{query}{}",
                if line.ends_with('\n') { "\n" } else { "" }
            )
        } else {
            line.to_owned()
        };
        if output.len() + rewritten.len() > 4 * PLAYLIST_CAP {
            return Err(Error::BodyTooLarge);
        }
        output.extend_from_slice(rewritten.as_bytes());
    }
    Ok(())
}

fn hls_error_reason(error: &Error) -> &'static str {
    match error {
        Error::Unauthorized => "authentication",
        Error::HlsConflict => "conflict",
        Error::MalformedMedia | Error::UnsupportedMedia => "media",
        Error::MalformedRequest | Error::BodyTooLarge => "request",
        Error::CapacityExhausted => "capacity",
        Error::NotFound => "not_found",
        Error::ServerDraining | Error::ShuttingDown => "lifecycle",
        _ => "transport_or_internal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_empty_and_integer_boundaries() -> Result<(), http::header::InvalidHeaderValue> {
        let mut headers = http::HeaderMap::new();
        for value in ["bytes=0-0", "bytes=-1", "bytes=0-"] {
            headers.insert(RANGE, value.parse()?);
            assert_eq!(byte_range(&headers, 0), Err(()));
        }
        headers.insert(RANGE, format!("bytes=0-{}", usize::MAX).parse()?);
        assert_eq!(byte_range(&headers, 10), Ok(Some(0..10)));
        headers.insert(RANGE, format!("bytes=-{}", usize::MAX).parse()?);
        assert_eq!(byte_range(&headers, 10), Ok(Some(0..10)));
        headers.insert(RANGE, "bytes=9-9".parse()?);
        assert_eq!(byte_range(&headers, 10), Ok(Some(9..10)));
        Ok(())
    }
    #[test]
    fn if_range_keeps_range_only_on_strong_match() -> Result<(), http::header::InvalidHeaderValue> {
        let tag = "\"1-0\"";
        let allows = |values: &[&str]| -> Result<bool, http::header::InvalidHeaderValue> {
            let mut headers = http::HeaderMap::new();
            for value in values {
                headers.append("if-range", value.parse()?);
            }
            Ok(if_range_allows(&headers, tag))
        };
        assert!(allows(&[])?);
        assert!(allows(&[tag])?);
        assert!(allows(&["  \"1-0\"\t"])?);
        assert!(!allows(&["\"stale\""])?);
        assert!(!allows(&["W/\"1-0\""])?);
        assert!(!allows(&["Wed, 21 Oct 2015 07:28:00 GMT"])?);
        assert!(!allows(&[tag, tag])?);
        assert!(!allows(&[""])?);
        Ok(())
    }
    proptest::proptest! {
        #[test]
        fn arbitrary_headers_cannot_escape_slice_bounds(value in "[ -~]{0,512}", length in 0usize..65536) {
            let mut headers = http::HeaderMap::new();
            if let Ok(value) = http::HeaderValue::from_str(&value) {
                headers.insert(RANGE, value.clone());
                headers.insert(IF_NONE_MATCH, value);
                let _ = if_none_match(&headers, "\"object\"");
                if let Ok(Some(slice)) = byte_range(&headers, length) {
                    proptest::prop_assert!(slice.start < slice.end && slice.end <= length);
                }
            }
        }
    }
}
