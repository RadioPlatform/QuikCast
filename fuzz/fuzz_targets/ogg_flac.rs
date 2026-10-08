#![no_main]
#![allow(dead_code)]
#[path = "../../src/error.rs"] mod error;
#[path = "../../src/media.rs"] mod media;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() > 2 * media::MAX_PAGE { return; }
    let fixture = include_bytes!("../../fixtures/ogg-flac/ffmpeg.ogg");
    for prefix in [0, 79, 162, fixture.len()] {
        if let Ok(mut ogg) = media::Ogg::new() {
            let _ = ogg.feed(&fixture[..prefix], |_| Ok(()));
            let mut emitted = 0;
            let _ = ogg.feed(data, |page| {
                emitted += page.bytes.len();
                if let Some(init) = page.initialization { assert!(init.len() <= media::MAX_HEADERS); }
                Ok(())
            });
            let _ = ogg.finish();
            assert!(emitted <= data.len());
        }
    }
});
