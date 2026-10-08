#![no_main]
#![allow(dead_code)]
#[path = "../../src/error.rs"] mod error;
#[path = "../../src/media/flac.rs"] mod flac;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() > 128 * 1024 { return; }
    for initialized in [false, true] {
        if let Ok(mut parser) = flac::Flac::new(65536, 128 * 1024) {
            if initialized {
                let fixture = include_bytes!("../../fixtures/flac/ffmpeg-native.flac");
                let _ = parser.feed(&fixture[..8288], |_| Ok(()));
            }
            let mut published = 0;
            let result = parser.feed(data, |unit| {
                if let flac::Unit::Frame(bytes) = unit { published += bytes.len(); }
                Ok(())
            });
            if result.is_ok() {
                let _ = parser.finish(|unit| {
                    if let flac::Unit::Frame(bytes) = unit { published += bytes.len(); }
                    Ok(())
                });
            }
            assert!(published <= data.len());
        }
    }
});
