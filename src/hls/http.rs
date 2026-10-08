use super::{
    PLAYLIST_CAP,
    budget::{Charge, UploadCount, count},
    store::{Hls, Stream},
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
    header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, WWW_AUTHENTICATE},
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
        credential: std::sync::Arc<crate::auth::Credential>,
        cors: Option<http::HeaderValue>,
    ) -> Response<HttpBody> {
        count(&self.metrics.hls_requests);
        let result = if admin && head.path.starts_with("/internal/v1/hls/") {
            self.mutate(request.into_body(), head, &credential).await
        } else if !admin && head.path.starts_with("/hls/") {
            progress.hls.store(true, Ordering::Relaxed);
            self.serve(head, cors.as_ref())
        } else {
            Err(Error::NotFound)
        };
        match result {
            Ok(response) => {
                if response.status().is_client_error() || response.status().is_server_error() {
                    count(&self.metrics.hls_rejections);
                }
                response
            }
            Err(error) => {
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
        content_type(head, "video/mp2t")?;
        if matches!(head.framing, Framing::Raw | Framing::Length(0)) {
            return Err(Error::MalformedRequest);
        }
        let rendition = self.rendition(
            stream,
            rendition_name,
            Some(token(head, "x-hls-rendition-generation")?),
        )?;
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
            if state.segments.len() + state.retired.len() >= self.config.max_segments {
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
            self.config.max_segment_bytes + 128,
            &self.metrics,
        )?;
        let bytes = read(body, head, &charge, self.config.max_segment_bytes, deadline).await?;
        ts::validate(&bytes)?;
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::SourceTimeout);
        }
        self.accept(
            &rendition,
            sequence,
            duration_ms,
            discontinuity,
            charge.freeze(bytes),
        )?;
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
            format!(
                "{{\"generation\":\"{}\",\"revision\":{},\"ended\":{},\"deleted\":{},\"segments\":{}}}\n",
                rendition.generation,
                state.revision,
                state.ended,
                state.deleted,
                state.segments.len()
            )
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
    ) -> Result<(Bytes, String, &'static str, bool), Error> {
        if parts.len() == 3 && parts[2] == "master.m3u8" {
            let state = stream.state.lock().map_err(|_| Error::StateUnavailable)?;
            if state.deleted {
                return Err(Error::NotFound);
            }
            let snapshot = state.master.as_ref().ok_or(Error::NotFound)?;
            return Ok((
                snapshot.bytes.clone(),
                snapshot.tag.clone(),
                "application/vnd.apple.mpegurl",
                true,
            ));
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
            return Ok((
                snapshot.bytes.clone(),
                snapshot.tag.clone(),
                "application/vnd.apple.mpegurl",
                true,
            ));
        }
        let file = parts[3].strip_suffix(".ts").ok_or(Error::NotFound)?;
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
        Ok((
            segment.bytes.clone(),
            format!("\"{}-{sequence}\"", rendition.generation),
            segment.format.mime(),
            false,
        ))
    }
    fn serve(
        &self,
        head: &Head,
        cors: Option<&http::HeaderValue>,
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
            return Ok(response);
        }
        if head.method != Method::GET && head.method != Method::HEAD {
            return Ok(super_method_not_allowed());
        }
        let parts: Vec<_> = head.path.trim_start_matches('/').split('/').collect();
        if parts.len() < 3 {
            return Err(Error::NotFound);
        }
        let stream = self.stream(parts[1], None)?;
        let (bytes, tag, mime, playlist) = self.public_object(&parts, &stream)?;
        if head.headers.contains_key("range") {
            let mut response = finite(StatusCode::RANGE_NOT_SATISFIABLE, Bytes::new());
            response.headers_mut().insert(
                "content-range",
                http::HeaderValue::from_str(&format!("bytes */{}", bytes.len()))
                    .map_err(|_| Error::StateUnavailable)?,
            );
            self.cors(&mut response, cors)?;
            return Ok(response);
        }
        let unchanged = head
            .headers
            .get("if-none-match")
            .is_some_and(|value| value.as_bytes() == tag.as_bytes());
        if !playlist && !unchanged && head.method == Method::GET {
            self.metrics
                .hls_segments_served
                .fetch_add(1, Ordering::Relaxed);
        }
        let length = bytes.len();
        let mut response = finite(
            if unchanged {
                StatusCode::NOT_MODIFIED
            } else {
                StatusCode::OK
            },
            if unchanged || head.method == Method::HEAD {
                Bytes::new()
            } else {
                bytes
            },
        );
        response
            .headers_mut()
            .insert(CONTENT_TYPE, http::HeaderValue::from_static(mime));
        response.headers_mut().insert(
            ETAG,
            http::HeaderValue::from_str(&tag).map_err(|_| Error::StateUnavailable)?,
        );
        response.headers_mut().insert(
            CACHE_CONTROL,
            http::HeaderValue::from_static(if playlist {
                "no-cache"
            } else {
                "public, max-age=0, must-revalidate"
            }),
        );
        if !unchanged {
            response.headers_mut().insert(
                CONTENT_LENGTH,
                http::HeaderValue::from_str(&length.to_string())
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
                http::HeaderValue::from_static("ETag"),
            );
        }
        Ok(())
    }
}
fn super_method_not_allowed() -> Response<HttpBody> {
    let mut response = finite(StatusCode::METHOD_NOT_ALLOWED, Bytes::new());
    response.headers_mut().insert(
        "allow",
        http::HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    response
}
