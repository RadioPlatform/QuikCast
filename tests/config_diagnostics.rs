use quikcast::{config::Config, error::Error, server::Server};
use std::{
    error::Error as _,
    path::{Path, PathBuf},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const SECRET: &str = "private-source-secret-0123456789";
const HLS_SECRET: &str = "adaptive-ingest-secret-0123456789";
const BASE: &str = "[[mounts]]\npath='/radio'\nsecret='private-source-secret-0123456789'\n";
struct Files(PathBuf);
impl Files {
    fn new() -> Result<Self> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let path =
            std::env::temp_dir().join(format!("quikcast-diagnostics-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
    fn config(&self, text: &str) -> Result<PathBuf> {
        let path = self.0.join("config.toml");
        let text = if text.contains("[[mounts]]") && !text.contains("[limits]") {
            text.replacen("[[mounts]]", "[limits]\nmax_connections=64\nmax_handshakes=16\nmax_listeners=8\nlisteners_per_mount=8\n[[mounts]]", 1)
        } else {
            text.to_owned()
        };
        std::fs::write(&path, text)?;
        Ok(path)
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn failure(path: &Path) -> Result<Error> {
    Server::from_path(path)
        .err()
        .ok_or_else(|| "invalid configuration accepted".into())
}
fn contains(error: &Error, expected: &[&str]) {
    let rendered = error.to_string();
    for part in expected {
        assert!(rendered.contains(part), "missing {part:?} in {rendered}");
    }
    assert!(!rendered.contains(SECRET), "secret leaked: {rendered}");
    assert!(
        !format!("{error:?}").contains(SECRET),
        "secret retained in diagnostic"
    );
}
fn has_io_cause(error: &Error) {
    let mut cause: &dyn std::error::Error = error;
    loop {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
            return;
        }
        cause = cause
            .source()
            .unwrap_or_else(|| panic!("lost I/O cause: {error}"));
    }
}
#[test]
fn file_read_and_utf8_errors_keep_path_and_cause() -> Result {
    let files = Files::new()?;
    let path = files.0.join("absent.toml");
    let error = Config::load(&path).err().ok_or("missing file accepted")?;
    contains(
        &error,
        &["failed to read configuration", "absent.toml", "os error"],
    );
    has_io_cause(&error);
    let error = failure(&path)?;
    contains(&error, &["failed to resolve configuration", "absent.toml"]);
    has_io_cause(&error);
    let path = files.config("")?;
    std::fs::write(&path, [0xff])?;
    contains(
        &failure(&path)?,
        &["failed to decode configuration", "UTF-8", "invalid utf-8"],
    );
    Ok(())
}
#[test]
fn toml_errors_keep_reason_location_and_schema_path_without_excerpts() -> Result {
    let files = Files::new()?;
    let path = files.config(&format!("[sources]\nsecret=\"{SECRET}"))?;
    let error = failure(&path)?;
    contains(
        &error,
        &[
            "failed to parse configuration",
            "config.toml",
            "line 2",
            "column",
            "expected",
        ],
    );
    assert!(error.source().is_some());
    for (text, fields) in [
        (
            "[limits]\nmax_listeners='banana'",
            vec!["limits.max_listeners", "expected", "usize"],
        ),
        (
            "[ui]\nmode='unknown'",
            vec!["ui.mode", "unknown variant", "private", "public"],
        ),
        (
            "[[mounts]]\npath=123",
            vec!["mounts", "path", "expected", "string"],
        ),
    ] {
        let path = files.config(text)?;
        let error = failure(&path)?;
        contains(&error, &fields);
        contains(&error, &["failed to deserialize configuration", "schema"]);
    }
    Ok(())
}
#[test]
fn sources_conflicts_missing_credentials_and_secret_files_are_actionable() -> Result {
    let files = Files::new()?;
    for (text, expected) in [
        (
            "[sources]\nallow_dynamic_mounts=true\nusername='source'".to_owned(),
            vec!["sources", "usable credential"],
        ),
        (
            format!("[sources]\nsecret='{SECRET}'\nsecret_file='absent'"),
            vec!["sources", "secret", "secret_file", "cannot both"],
        ),
        (
            format!("{BASE}\n[sources]\nsecret_file='absent-source'"),
            vec!["sources", "secret_file", "absent-source", "os error"],
        ),
        (
            BASE.replace(&format!("secret='{SECRET}'"), "secret_file='absent-mount'"),
            vec!["mounts[0]", "secret_file", "absent-mount", "os error"],
        ),
    ] {
        let error = failure(&files.config(&text)?)?;
        contains(&error, &expected);
        if text.contains("absent-source") || text.contains("absent-mount") {
            has_io_cause(&error);
        }
    }
    let secret = files.0.join("empty");
    std::fs::write(&secret, "")?;
    let text = BASE.replace(&format!("secret='{SECRET}'"), "secret_file='empty'");
    contains(
        &failure(&files.config(&text)?)?,
        &["mounts[0]", "secret", "16..=512"],
    );
    Ok(())
}
#[test]
fn mount_paths_duplicates_fallbacks_and_cycles_identify_the_problem() -> Result {
    let files = Files::new()?;
    for (text, expected) in [
        (
            BASE.repeat(2),
            vec!["mounts[1].path", "duplicate", "/radio"],
        ),
        (
            BASE.replace("/radio", "/api/server"),
            vec!["mounts[0].path", "reserved"],
        ),
        (
            BASE.replace("/radio", "../radio"),
            vec!["mounts[0].path", "invalid mount path"],
        ),
        (
            format!("{BASE}fallback='/backup'"),
            vec!["mounts[0].fallback", "unknown fallback", "/backup"],
        ),
        (
            format!(
                "{BASE}fallback='/backup'\n[[mounts]]\npath='/backup'\nsecret='{SECRET}'\nfallback='/radio'"
            ),
            vec!["mounts", "fallback cycle", "/radio -> /backup -> /radio"],
        ),
        (
            format!("{BASE}listener_limit=10001"),
            vec!["mounts[0].listener_limit", "exceeds", "max_listeners"],
        ),
    ] {
        contains(&failure(&files.config(&text)?)?, &expected);
    }
    Ok(())
}
#[test]
fn acl_entries_include_scope_index_value_and_reason() -> Result {
    let files = Files::new()?;
    for (text, expected) in [
        (
            format!("{BASE}[mounts.source_access]\nip_allow=['127.0.0.1','10.0.0.999/24']"),
            vec![
                "mounts[0].source_access",
                "ip_allow[1]",
                "10.0.0.999/24",
                "invalid IP",
            ],
        ),
        (
            format!("{BASE}[access]\nip_deny=['127.0.0.1/99']"),
            vec!["access.ip_deny[0]", "127.0.0.1/99", "prefix"],
        ),
        (
            format!("[trusted_proxies]\nips=['127.0.0.1/99']\n{BASE}"),
            vec!["trusted_proxies.ips[0]", "127.0.0.1/99", "prefix"],
        ),
        (
            format!(
                "{BASE}[management]\ntoken='{SECRET}{SECRET}'\nallow_remote=true\nthrottle_exempt_ips=['10.0.0.1','10.0.0.999']"
            ),
            vec![
                "management.throttle_exempt_ips[1]",
                "10.0.0.999",
                "invalid IP",
            ],
        ),
        (
            format!(
                "{BASE}[management]\ntoken='{SECRET}{SECRET}'\nallow_remote=true\nthrottle_exempt_ips=['2001:db8::/129']"
            ),
            vec![
                "management.throttle_exempt_ips[0]",
                "2001:db8::/129",
                "prefix",
            ],
        ),
        (
            format!(
                "{BASE}[management]\ntoken='{SECRET}{SECRET}'\nallow_remote=true\nthrottle_exempt_ips=['::ffff:192.0.2.0/95']"
            ),
            vec!["management.throttle_exempt_ips[0]", "prefix >= 96"],
        ),
        (
            format!("{BASE}[management]\ntoken='{SECRET}'\nthrottle_exempt_ips=['10.0.0.1']"),
            vec![
                "management.throttle_exempt_ips",
                "requires management.allow_remote = true",
            ],
        ),
        (
            format!("{BASE}[access]\ncountries_allow=['US','ZZ']"),
            vec!["access.countries_allow[1]", "ZZ", "invalid country"],
        ),
        (
            format!("{BASE}[access]\nuser_agent_allow=['exact:good','regex:.*']"),
            vec!["access.user_agent_allow[1]", "expected exact:"],
        ),
    ] {
        contains(&failure(&files.config(&text)?)?, &expected);
    }
    Ok(())
}
#[test]
fn relay_hls_and_external_resources_keep_field_and_dependency_context() -> Result {
    let files = Files::new()?;
    for (text, expected) in [
        (
            format!("{BASE}[[relays]]\nmount='/radio'\nurl='http://example.com'\nurls=[]"),
            vec!["relays[0]", "exactly one", "url", "urls", "upstreams"],
        ),
        (
            format!(
                "{BASE}[[relays]]\nmount='/radio'\nurls=['http://example.com','ftp://example.com']"
            ),
            vec!["relays[0]", "urls[1]", "unsupported", "http or https"],
        ),
        (
            format!(
                "{BASE}[[relays]]\nmount='/radio'\nurl='http://example.com'\nconnect_timeout_ms=0"
            ),
            vec!["relays[0]", "connect_timeout_ms", "1..=3600000"],
        ),
        (
            format!(
                "{BASE}[[relays]]\nmount='/radio'\nupstreams=[{{url='http://example.com',username='remote',secret_file='absent-relay'}}]"
            ),
            vec![
                "relays[0]",
                "upstreams[0]",
                "secret_file",
                "absent-relay",
                "os error",
            ],
        ),
        (
            format!("{BASE}[adaptive]\nsecret='{SECRET}'\nmax_segment_bytes=0"),
            vec!["adaptive", "max_segment_bytes", "188..=16777216"],
        ),
        (
            format!("{BASE}[adaptive]\nsecret_file='absent-hls'"),
            vec!["adaptive", "secret_file", "absent-hls", "os error"],
        ),
        (
            format!("{BASE}[adaptive]\nsecret='{HLS_SECRET}'\nhls=false\ndash=false"),
            vec!["adaptive", "hls and dash cannot both be false"],
        ),
        (
            format!("{BASE}[adaptive]\nsecret='{HLS_SECRET}'\n[hls]\nsecret='{HLS_SECRET}'"),
            vec!["[adaptive] and [hls] are the same table"],
        ),
        (
            format!("{BASE}[management]\ntoken_file='absent-token'"),
            vec!["management", "token_file", "absent-token", "os error"],
        ),
        (
            format!("{BASE}[ui]\nenabled=true\nusername='operator'\npassword_file='absent-ui'"),
            vec!["ui", "password_file", "absent-ui", "os error"],
        ),
        (
            format!(
                "{BASE}[mounts.listener_auth]\ntype='signed_url'\nsecret_file='absent-signing'"
            ),
            vec![
                "mounts[0].listener_auth",
                "secret_file",
                "absent-signing",
                "os error",
            ],
        ),
        (
            format!("{BASE}[access]\ngeoip_database='absent.mmdb'"),
            vec!["access.geoip_database", "absent.mmdb", "os error"],
        ),
    ] {
        let error = failure(&files.config(&text)?)?;
        contains(&error, &expected);
        if text.contains("absent") {
            has_io_cause(&error);
        }
    }
    std::fs::write(files.0.join("corrupt.mmdb"), "not an MMDB")?;
    let error = failure(&files.config(&format!("{BASE}[access]\ngeoip_database='corrupt.mmdb'"))?)?;
    contains(
        &error,
        &["access.geoip_database", "corrupt.mmdb", "invalid MMDB"],
    );
    let mut cause: &dyn std::error::Error = &error;
    while !cause.is::<maxminddb::MaxMindDbError>() {
        cause = cause.source().ok_or("MMDB cause lost")?;
    }
    Ok(())
}
#[tokio::test]
async fn reload_returns_detailed_rejection_and_keeps_generation() -> Result {
    let files = Files::new()?;
    let path = files.config(BASE)?;
    let server = Server::from_path(&path)?;
    let reload = server.reload_handle();
    assert_eq!(reload.generation(), 1);
    files.config(&BASE.replace(
        &format!("secret='{SECRET}'"),
        "secret_file='missing-new-source'",
    ))?;
    let error = reload.reload().await.err().ok_or("bad reload accepted")?;
    contains(
        &error,
        &[
            "configuration reload rejected",
            "previous configuration remains active",
            "mounts[0]",
            "secret_file",
            "missing-new-source",
            "os error",
        ],
    );
    has_io_cause(&error);
    assert_eq!(reload.generation(), 1);
    files.config(BASE)?;
    assert_eq!(reload.reload().await?, 2);
    Ok(())
}

#[test]
fn mistyped_credentials_do_not_leak_scalar_values_or_nearby_secrets() -> Result {
    let files = Files::new()?;
    for (text, reason) in [
        (
            "[sources]\nsecret=123456789012345678".to_owned(),
            "invalid type",
        ),
        (
            "[management]\ntoken=123456789012345678".to_owned(),
            "invalid type",
        ),
        (
            format!("[sources]\nsecret='{SECRET}'\n[limits]\nmax_listeners='banana'"),
            "invalid type",
        ),
        (
            format!("[sources]\nsecret='{SECRET}'\n[ui]\nmode='{SECRET}'"),
            "unknown variant",
        ),
    ] {
        let error = failure(&files.config(&text)?)?;
        contains(&error, &["schema", reason, "expected"]);
        let rendered = error.to_string();
        assert!(!rendered.contains("123456789012345678"));
        assert!(!format!("{error:?}").contains("123456789012345678"));
        let mut cause: &dyn std::error::Error = &error;
        loop {
            assert!(!cause.to_string().contains("123456789012345678"));
            assert!(!cause.to_string().contains(SECRET));
            match cause.source() {
                Some(next) => cause = next,
                None => break,
            }
        }
    }
    Ok(())
}

#[test]
fn startup_renders_one_detailed_failure_and_exits_unsuccessfully() -> Result {
    let files = Files::new()?;
    let path = files.config(&format!("[sources]\nsecret=\"{SECRET}"))?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_quikcast"))
        .arg("--config")
        .arg(&path)
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(stderr.matches("quikcast: ").count(), 1);
    assert!(stderr.contains("failed to parse configuration"));
    assert!(stderr.contains("line 2"));
    assert!(stderr.contains("expected"));
    assert!(!stderr.contains(SECRET));
    assert!(output.stdout.is_empty());
    Ok(())
}

#[test]
fn structured_proxy_diagnostics_survive_file_loading() -> Result {
    let files = Files::new()?;
    for (fields, expected) in [
        (
            "trusted_proxies=['127.0.0.1/32']",
            vec!["trusted_proxies", "expected"],
        ),
        (
            "[trusted_proxies]\ncidrs=['127.0.0.1/32']",
            vec!["unknown field", "cidrs", "ips", "providers"],
        ),
        (
            "[trusted_proxies]\nproviders=['cloudflare','cloudfare']",
            vec![
                "trusted_proxies.providers[1]",
                "unknown provider",
                "cloudfare",
                "cloudflare",
            ],
        ),
        (
            "[trusted_proxies]\nips=['127.0.0.1','10.0.0.999']",
            vec![
                "trusted_proxies.ips[1]",
                "invalid IP address or CIDR",
                "10.0.0.999",
            ],
        ),
        (
            "[trusted_proxies]\nips=['2001:db8::/999']",
            vec![
                "trusted_proxies.ips[0]",
                "invalid IP address or CIDR",
                "2001:db8::/999",
            ],
        ),
    ] {
        contains(
            &failure(&files.config(&format!("{fields}\n{BASE}"))?)?,
            &expected,
        );
    }
    Ok(())
}

#[test]
fn adaptive_table_and_its_old_hls_name_load_the_same_settings() -> Result {
    let files = Files::new()?;
    for table in ["adaptive", "hls"] {
        let path = files.config(&format!(
            "{BASE}[{table}]\nsecret='{HLS_SECRET}'\ndash=false\n"
        ))?;
        let config = Config::load(&path)?;
        let adaptive = config.hls.ok_or("table missing")?;
        assert!(adaptive.hls && !adaptive.dash, "[{table}]");
    }
    Ok(())
}
