#![no_main]
// Compile the actual private production modules directly; no parser copies or
// production fuzz-only exports/features are introduced.
#![allow(dead_code)]
#[path = "../../src/auth.rs"] mod auth;
#[path = "../../src/config.rs"] mod config;
#[path = "../../src/error.rs"] mod error;
#[path = "../../src/metrics.rs"] mod metrics;
#[path = "../../src/protocol.rs"] mod protocol;
#[path = "../../src/ring.rs"] mod ring;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() > config::HEADER_BYTES + 1 { return; }
    if let Ok(head) = protocol::parse(data) {
        assert!(head.path.len() <= 2048);
        assert_eq!(protocol::canonical_path(&head.path).ok(), Some(head.path.clone()));
        if let Ok(metadata) = protocol::SourceMetadata::from_headers(&head.headers) {
            assert!(metadata.headers.values().map(|value| value.as_bytes().len()).sum::<usize>() <= 8202);
        }
        if let Ok(credential) = auth::Credential::new("source", b"reference-source-only") {
            let _ = credential.accepts(head.headers.get("authorization"));
        }
    }
    if let Ok(path) = std::str::from_utf8(data) {
        let _ = protocol::canonical_path(path);
    }
});
