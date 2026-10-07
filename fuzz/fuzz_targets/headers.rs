#![no_main]
// Compile the actual private production modules directly; no parser copies or
// production fuzz-only exports/features are introduced.
#![allow(dead_code)]
#[path = "../../src/auth.rs"] mod auth;
#[path = "../../src/icy.rs"] mod icy;
#[path = "../../src/media.rs"] mod media;
#[path = "../../src/config.rs"] mod config;
#[path = "../../src/hls/config.rs"] mod hls;
#[path = "../../src/hls/ts.rs"] mod hls_ts;
#[path = "../../src/hls/types.rs"] mod hls_types;
#[path = "../../src/error.rs"] mod error;
#[path = "../../src/metrics.rs"] mod metrics;
#[path = "../../src/protocol.rs"] mod protocol;
#[path = "../../src/ring.rs"] mod ring;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() > config::HEADER_BYTES + 1 { return; }
    let _=hls_ts::validate(data);
    let _=serde_json::from_slice::<hls_types::Publication>(data);
    let _=serde_json::from_slice::<hls_types::Master>(data);
    let _=serde_json::from_slice::<hls_types::RenditionInput>(data);
    if let Ok(mut ogg) = media::Ogg::new() {
        let _ = ogg.feed(data, |_| Ok(()));
        let _ = ogg.finish();
    }
    for format in [media::Media::Mp3, media::Media::Aac] {
        let mut detector = media::Boundaries::new(format);
        for (position, byte) in data.iter().enumerate() {
            if let Some((first, second)) = detector.byte(*byte, position as u64) {
                assert!(first < second && second <= position as u64);
            }
        }
    }
    if let Ok(head) = protocol::parse(data) {
        assert!(head.path.len() <= 2048);
        assert_eq!(protocol::canonical_path(&head.path).ok(), Some(head.path.clone()));
        let _ = icy::Update::parse(&head.query);
        if let Ok(metadata) = protocol::SourceMetadata::from_headers(&head.headers) {
            assert!(metadata.headers.values().map(|value| value.as_bytes().len()).sum::<usize>() <= 8202);
        }
        if let Ok(credential) = auth::Credential::new("source", b"reference-source-only") {
            let _ = credential.accepts(head.headers.get("authorization"));
        }
    }
    if let Ok(path) = std::str::from_utf8(data) {
        let _ = protocol::canonical_path(path);
        let _ = icy::Update::parse(path);
    }
});
