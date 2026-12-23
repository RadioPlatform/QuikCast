//! Icecast-compatible admin API on the streaming listener, so panels such as
//! Icecast control panels can treat Quikcast as a remote Icecast server: `/admin/stats`,
//! `/admin/listmounts`, `/admin/listclients`, `/admin/killclient`,
//! `/admin/killsource`, `/admin/moveclients` and `/admin/fallbacks`. Disabled
//! unless `[icecast_admin]` is configured. Authentication is HTTP Basic with the
//! configured admin credential, throttled per client like the management API.

use std::fmt::Write;

use http::{Method, Response, StatusCode, header::CONTENT_TYPE};

use crate::{
    error::Error,
    protocol::{Framing, Head},
    server::{HttpBody, Runtime, error_response, finite},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Route {
    Stats,
    ListMounts,
    ListClients,
    KillClient,
    KillSource,
    MoveClients,
    Fallbacks,
    /// Public, unauthenticated JSON status, as Icecast serves it.
    StatusJson,
}

/// Maps `/admin/<name>` (optionally with Icecast's `.xsl`/`.xml` suffix) to a route.
/// `/admin/metadata` is deliberately not here; it keeps its own source-auth handler.
pub(crate) fn route_for(path: &str) -> Option<Route> {
    if path == "/status-json.xsl" {
        return Some(Route::StatusJson);
    }
    let name = path.strip_prefix("/admin/")?;
    let name = name
        .strip_suffix(".xsl")
        .or_else(|| name.strip_suffix(".xml"))
        .unwrap_or(name);
    match name {
        "stats" => Some(Route::Stats),
        "listmounts" => Some(Route::ListMounts),
        "listclients" => Some(Route::ListClients),
        "killclient" => Some(Route::KillClient),
        "killsource" => Some(Route::KillSource),
        "moveclients" => Some(Route::MoveClients),
        "fallbacks" => Some(Route::Fallbacks),
        _ => None,
    }
}

fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\t') => {}
            c => out.push(c),
        }
    }
}
fn element(out: &mut String, name: &str, text: &str) {
    let _ = write!(out, "<{name}>");
    escape(out, text);
    let _ = write!(out, "</{name}>");
}
fn xml(status: StatusCode, body: String) -> Response<HttpBody> {
    let mut response = finite(status, body);
    response.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("text/xml; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    response
}
fn iceresponse(status: StatusCode, message: &str, code: u8) -> Response<HttpBody> {
    let mut body = String::from("<?xml version=\"1.0\"?>\n<iceresponse>");
    element(&mut body, "message", message);
    let _ = writeln!(body, "<return>{code}</return></iceresponse>");
    xml(status, body)
}

/// Icecast listener ids are integers and panels may store them as such. Quikcast ids
/// are 128-bit hex, so the first 60 bits stand in as a stable, collision-resistant integer.
fn numeric_id(id: &str) -> Option<u64> {
    u64::from_str_radix(id.get(..15)?, 16).ok()
}

/// The id the authentication URL was given, so it can act on that listener.
fn listener_number(item: &crate::management::ListenerInfo) -> Option<u64> {
    item.client.or_else(|| numeric_id(&item.id))
}

pub(crate) fn handle(
    route: Route,
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Response<HttpBody> {
    let Some(credential) = config.icecast_admin.as_ref() else {
        return error_response(&Error::NotFound, &runtime.metrics);
    };
    // A HEAD request must never change anything.
    let changes = matches!(
        route,
        Route::KillClient | Route::KillSource | Route::MoveClients | Route::Fallbacks
    );
    if head.method != Method::GET && (changes || head.method != Method::HEAD) {
        let mut response = finite(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed\n");
        response.headers_mut().insert(
            "allow",
            http::HeaderValue::from_static(if changes { "GET" } else { "GET, HEAD" }),
        );
        return response;
    }
    if !matches!(head.framing, Framing::Raw | Framing::Length(0)) {
        return error_response(&Error::MalformedRequest, &runtime.metrics);
    }
    if route != Route::StatusJson
        && let Some(refusal) = authenticate(head, runtime, config, credential)
    {
        return refusal;
    }
    let result = match route {
        Route::Stats => stats(head, runtime, true),
        Route::ListMounts => stats(head, runtime, false),
        Route::ListClients => list_clients(head, runtime),
        Route::KillClient => kill_client(head, runtime),
        Route::KillSource => kill_source(head, runtime, config),
        Route::MoveClients => move_clients(head, runtime),
        Route::Fallbacks => fallbacks(head, config),
        Route::StatusJson => status_json(head, runtime, config),
    };
    let mut response = match result {
        Ok(response) => response,
        Err(error) => error_response(&error, &runtime.metrics),
    };
    if head.method == Method::HEAD {
        *response.body_mut() =
            http_body_util::BodyExt::boxed_unsync(http_body_util::Full::new(bytes::Bytes::new()));
    }
    response
}

fn authenticate(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
    credential: &crate::auth::Credential,
) -> Option<Response<HttpBody>> {
    let client = head
        .connection
        .client_ip
        .or(head.connection.remote_address.map(|a| a.ip()))
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let exempt = config
        .management_remote
        .as_ref()
        .is_some_and(|remote| remote.throttle_exempt(&head.connection, client));
    if !exempt
        && let Some(retry) = runtime
            .admin_failures
            .locked_out(client, std::time::Instant::now())
    {
        runtime.metrics.rejected(&Error::Unauthorized);
        let mut response = finite(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many failed authentication attempts\n",
        );
        if let Ok(value) = http::HeaderValue::from_str(&retry.to_string()) {
            response.headers_mut().insert("retry-after", value);
        }
        return Some(response);
    }
    if !credential.accepts(head.headers.get("authorization")) {
        if !exempt {
            runtime
                .admin_failures
                .record_failure(client, std::time::Instant::now());
        }
        runtime.metrics.rejected(&Error::Unauthorized);
        let mut response = finite(StatusCode::UNAUTHORIZED, "You need to authenticate\n");
        response.headers_mut().insert(
            http::header::WWW_AUTHENTICATE,
            http::HeaderValue::from_static("Basic realm=\"Icecast Server\""),
        );
        return Some(response);
    }
    runtime.admin_failures.record_success(client);
    None
}

/// Quikcast keeps one title string. Icecast panels expect `artist` and `title` apart, so
/// split "Artist - Title" at its first separator; anything else is all title.
fn split_title(full: &str) -> (Option<&str>, &str) {
    match full.split_once(" - ") {
        Some((artist, title)) if !artist.trim().is_empty() && !title.trim().is_empty() => {
            (Some(artist.trim()), title.trim())
        }
        _ => (None, full),
    }
}

fn host_of(head: &Head) -> &str {
    head.headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .filter(|h| h.bytes().all(|b| b.is_ascii_graphic()))
        .unwrap_or("localhost")
}

/// `/status-json.xsl`: public JSON like Icecast's. A single source is an object and several
/// are an array, because that is what Icecast clients' parsers expect. A mount that
/// sets `hide_listener_count` reports 0 listeners, and `?mount=` narrows the result.
fn status_json(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<Response<HttpBody>, Error> {
    let (wanted, _) = mount_param(head)?;
    let host = host_of(head);
    let mut sources = Vec::new();
    let mut infos = Vec::new();
    for mount in runtime.all_mounts()? {
        let info = mount.snapshot()?;
        if info.source.is_some() && wanted.as_ref().is_none_or(|w| *w == info.path) {
            infos.push(info);
        }
    }
    infos.sort_by(|a, b| a.path.cmp(&b.path));
    for info in &infos {
        let Some(source) = &info.source else { continue };
        let meta = serde_json::to_value(&source.source_metadata).unwrap_or_default();
        let hidden = config
            .mounts
            .get(&info.path)
            .is_some_and(|m| m.hide_listener_count);
        let (artist, title) = split_title(&source.track.title);
        let mut row = serde_json::Map::new();
        row.insert(
            "listeners".into(),
            (if hidden { 0 } else { info.active_listeners }).into(),
        );
        row.insert(
            "listenurl".into(),
            format!("http://{host}{}", info.path).into(),
        );
        row.insert("server_type".into(), source.content_type.into());
        if let Some(v) = text(&meta, "name") {
            row.insert("server_name".into(), v.into());
        }
        if let Some(v) = text(&meta, "description") {
            row.insert("server_description".into(), v.into());
        }
        if let Some(v) = text(&meta, "genre") {
            row.insert("genre".into(), v.into());
        }
        if let Some(v) = text(&meta, "url") {
            row.insert("server_url".into(), v.into());
        }
        if let Some(since) = &source.connected_since {
            row.insert("stream_start_iso8601".into(), since.clone().into());
        }
        if let Some(bitrate) = meta.get("declared_bitrate_kbps").and_then(|v| v.as_u64()) {
            row.insert("bitrate".into(), bitrate.into());
        }
        if let Some(artist) = artist {
            row.insert("artist".into(), artist.into());
        }
        if !title.is_empty() {
            row.insert("title".into(), title.into());
        }
        sources.push(serde_json::Value::Object(row));
    }
    let mut icestats = serde_json::Map::new();
    icestats.insert(
        "server_id".into(),
        concat!("Quikcast/", env!("CARGO_PKG_VERSION")).into(),
    );
    match sources.len() {
        0 => {}
        1 => {
            icestats.insert("source".into(), sources.remove(0));
        }
        _ => {
            icestats.insert("source".into(), sources.into());
        }
    }
    let body = serde_json::json!({ "icestats": icestats }).to_string();
    let mut response = finite(StatusCode::OK, body);
    response.headers_mut().insert(
        CONTENT_TYPE,
        http::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert("cache-control", http::HeaderValue::from_static("no-store"));
    Ok(response)
}

fn param(head: &Head, key: &str) -> Result<Option<String>, Error> {
    Ok(crate::protocol::form_query(&head.query, 8)?
        .into_iter()
        .find_map(|(k, v)| (k == key).then_some(v)))
}

fn mount_param(head: &Head) -> Result<(Option<String>, Option<String>), Error> {
    let params = crate::protocol::form_query(&head.query, 8)?;
    let get = |key: &str| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    Ok((get("mount"), get("id")))
}

fn text(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `/admin/stats` (full) or `/admin/listmounts` (mounts with a live source and listener counts).
fn stats(head: &Head, runtime: &Runtime, full: bool) -> Result<Response<HttpBody>, Error> {
    let host = host_of(head);
    let mut mounts = Vec::new();
    for mount in runtime.all_mounts()? {
        let info = mount.snapshot()?;
        if info.source.is_some() {
            mounts.push(info);
        }
    }
    mounts.sort_by(|a, b| a.path.cmp(&b.path));
    let listeners: usize = mounts.iter().map(|m| m.active_listeners).sum();
    let mut out = String::from("<?xml version=\"1.0\"?>\n<icestats>");
    if full {
        element(&mut out, "admin", "");
        let _ = write!(out, "<clients>{}</clients>", listeners + mounts.len());
        let _ = write!(out, "<listeners>{listeners}</listeners>");
        let _ = write!(out, "<sources>{}</sources>", mounts.len());
        element(
            &mut out,
            "server_id",
            concat!("Quikcast/", env!("CARGO_PKG_VERSION")),
        );
    }
    for info in &mounts {
        let Some(source) = &info.source else { continue };
        let meta = serde_json::to_value(&source.source_metadata).unwrap_or_default();
        out.push_str("<source mount=\"");
        escape(&mut out, &info.path);
        out.push_str("\">");
        if full {
            let _ = write!(out, "<listeners>{}</listeners>", info.active_listeners);
            if let Some(v) = text(&meta, "genre") {
                element(&mut out, "genre", &v);
            }
            if let Some(v) = text(&meta, "name") {
                element(&mut out, "server_name", &v);
            }
            if let Some(v) = text(&meta, "description") {
                element(&mut out, "server_description", &v);
            }
            if let Some(v) = text(&meta, "url") {
                element(&mut out, "server_url", &v);
            }
            element(&mut out, "server_type", source.content_type);
            if let Some(since) = &source.connected_since {
                element(&mut out, "stream_start_iso8601", since);
            }
            let (artist, title) = split_title(&source.track.title);
            if let Some(artist) = artist {
                element(&mut out, "artist", artist);
            }
            if !title.is_empty() {
                element(&mut out, "title", title);
            }
            if let Some(bitrate) = meta.get("declared_bitrate_kbps").and_then(|v| v.as_u64()) {
                let _ = write!(out, "<bitrate>{bitrate}</bitrate>");
            }
            if let Some(rate) = source.sample_rate_hz {
                let _ = write!(out, "<samplerate>{rate}</samplerate>");
            }
            if let Some(channels) = source.channels {
                let _ = write!(out, "<channels>{channels}</channels>");
            }
            let mut url = format!("http://{host}");
            url.push_str(&info.path);
            element(&mut out, "listenurl", &url);
            let _ = write!(
                out,
                "<total_bytes_read>{}</total_bytes_read><total_bytes_sent>{}</total_bytes_sent>",
                source.bytes_received, info.bytes_served
            );
            if let Some(agent) = &source.connection.user_agent {
                element(&mut out, "user_agent", agent);
            }
        } else {
            let _ = write!(out, "<listeners>{}</listeners>", info.active_listeners);
        }
        out.push_str("</source>");
    }
    out.push_str("</icestats>\n");
    Ok(xml(StatusCode::OK, out))
}

fn list_clients(head: &Head, runtime: &Runtime) -> Result<Response<HttpBody>, Error> {
    let (Some(path), _) = mount_param(head)? else {
        return Ok(iceresponse(
            StatusCode::BAD_REQUEST,
            "mount parameter is required",
            0,
        ));
    };
    let Some(mount) = runtime.mount(&path)? else {
        return Ok(iceresponse(
            StatusCode::BAD_REQUEST,
            "Mount does not exist",
            0,
        ));
    };
    let page = mount.listener_page(None, usize::MAX)?;
    let mut out = String::from("<?xml version=\"1.0\"?>\n<icestats><source mount=\"");
    escape(&mut out, &path);
    let _ = write!(out, "\"><Listeners>{}</Listeners>", page.items.len());
    for item in &page.items {
        let ip = item
            .connection
            .client_ip
            .or(item.connection.remote_address.map(|a| a.ip()));
        out.push_str("<listener>");
        element(
            &mut out,
            "IP",
            &ip.map(|i| i.to_string()).unwrap_or_default(),
        );
        element(
            &mut out,
            "UserAgent",
            item.connection.user_agent.as_deref().unwrap_or(""),
        );
        let _ = write!(
            out,
            "<Connected>{}</Connected><ID>{}</ID>",
            item.duration_ms / 1000,
            listener_number(item).unwrap_or(0)
        );
        out.push_str("</listener>");
    }
    out.push_str("</source></icestats>\n");
    Ok(xml(StatusCode::OK, out))
}

fn kill_client(head: &Head, runtime: &Runtime) -> Result<Response<HttpBody>, Error> {
    let (mount, id) = mount_param(head)?;
    let (Some(path), Some(id)) = (mount, id) else {
        return Ok(iceresponse(
            StatusCode::BAD_REQUEST,
            "mount and id parameters are required",
            0,
        ));
    };
    let Some(mount) = runtime.mount(&path)? else {
        return Ok(iceresponse(
            StatusCode::BAD_REQUEST,
            "Mount does not exist",
            0,
        ));
    };
    let wanted = id.parse::<u64>().ok();
    let page = mount.listener_page(None, usize::MAX)?;
    let full = page
        .items
        .iter()
        .find(|item| wanted.is_some_and(|n| listener_number(item) == Some(n)) || item.id == id)
        .map(|item| item.id.clone());
    if let Some(full) = full
        && crate::mounts::Mount::disconnect_listener_any(vec![mount], &full)?
    {
        return Ok(iceresponse(
            StatusCode::OK,
            &format!("Client {id} has been removed"),
            1,
        ));
    }
    Ok(iceresponse(StatusCode::OK, "Client not found", 0))
}

fn refused(message: &str) -> Response<HttpBody> {
    iceresponse(StatusCode::BAD_REQUEST, message, 0)
}

fn kill_source(
    head: &Head,
    runtime: &Runtime,
    config: &crate::reload::Snapshot,
) -> Result<Response<HttpBody>, Error> {
    let Some(path) = param(head, "mount")? else {
        return Ok(refused("mount parameter is required"));
    };
    let Some(mount) = runtime.mount(&path)? else {
        return Ok(refused("Mount does not exist"));
    };
    let Some(target) = mount.source_target()? else {
        return Ok(refused("Mount has no source"));
    };
    // A relay has to be told, or it would not treat this as a deliberate disconnect.
    let removed = match config.relays.get(&path) {
        Some(relay) => relay.disconnect_source(&mount, &target)?,
        None => mount.disconnect_source(&target)?,
    };
    Ok(if removed {
        iceresponse(StatusCode::OK, "Source Removed", 1)
    } else {
        refused("Source changed, try again")
    })
}

/// Move a mount's listeners to another live mount. Only MP3 and AAC can change stream
/// without restarting the response, and only to the same format.
fn move_clients(head: &Head, runtime: &Runtime) -> Result<Response<HttpBody>, Error> {
    let (Some(from), Some(to)) = (param(head, "mount")?, param(head, "destination")?) else {
        return Ok(refused("mount and destination parameters are required"));
    };
    let (Some(source), Some(destination)) = (runtime.mount(&from)?, runtime.mount(&to)?) else {
        return Ok(refused("Mount does not exist"));
    };
    if from == to {
        return Ok(refused("mount and destination are the same"));
    }
    let Some(media) = destination.streaming_media()? else {
        return Ok(refused("Destination has no source"));
    };
    if !matches!(media, crate::media::Media::Mp3 | crate::media::Media::Aac) {
        return Ok(refused("Only MP3 and AAC listeners can be moved"));
    }
    if source
        .streaming_media()?
        .is_some_and(|current| current != media)
    {
        return Ok(refused("Destination uses a different format"));
    }
    let count = source.order_move(&destination)?;
    tracing::info!(mount=%from, destination=%to, listeners=count, "moving listeners");
    Ok(iceresponse(
        StatusCode::OK,
        &format!("Clients moved from {from} to {to}"),
        1,
    ))
}

/// Set or, with an empty `fallback`, clear a mount's backup until the next reload.
fn fallbacks(head: &Head, config: &crate::reload::Snapshot) -> Result<Response<HttpBody>, Error> {
    let (Some(path), Some(fallback)) = (param(head, "mount")?, param(head, "fallback")?) else {
        return Ok(refused("mount and fallback parameters are required"));
    };
    let target = (!fallback.is_empty()).then_some(fallback.as_str());
    Ok(match config.routes.set_fallback(&path, target) {
        Ok(()) => {
            tracing::info!(mount=%path, fallback=%fallback, "fallback changed until the next reload");
            iceresponse(StatusCode::OK, "Fallback configured", 1)
        }
        Err(Error::NotFound) => refused("Both mounts must be listed in the configuration"),
        Err(Error::StateUnavailable) => return Err(Error::StateUnavailable),
        Err(_) => refused("Fallback would form a loop or a chain that is too long"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_accept_icecast_suffixes_only_for_known_names() {
        assert_eq!(route_for("/admin/stats"), Some(Route::Stats));
        assert_eq!(route_for("/admin/stats.xml"), Some(Route::Stats));
        assert_eq!(
            route_for("/admin/listclients.xsl"),
            Some(Route::ListClients)
        );
        assert_eq!(route_for("/admin/killclient"), Some(Route::KillClient));
        assert_eq!(route_for("/status-json.xsl"), Some(Route::StatusJson));
        assert_eq!(route_for("/admin/metadata"), None);
        assert_eq!(route_for("/admin/other"), None);
        assert_eq!(route_for("/api/stats"), None);
    }
    #[test]
    fn titles_split_at_the_first_separator_only_when_both_sides_exist() {
        assert_eq!(split_title("A - B - C"), (Some("A"), "B - C"));
        assert_eq!(split_title("Just a title"), (None, "Just a title"));
        assert_eq!(split_title(" - B"), (None, " - B"));
        assert_eq!(split_title(""), (None, ""));
    }
    #[test]
    fn escapes_xml_and_derives_stable_numeric_ids() {
        let mut out = String::new();
        escape(&mut out, "a<b>&\"'\u{1}");
        assert_eq!(out, "a&lt;b&gt;&amp;&quot;&apos;");
        assert_eq!(numeric_id("00000000000000ffffffffffffffffff"), Some(0xf));
        assert_eq!(numeric_id("short"), None);
    }
}
