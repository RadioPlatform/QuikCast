# HLS audio fixtures

These are test-only audio objects generated with FFmpeg. Quikcast does not run FFmpeg in production.

Regenerate from the repository root with `python3 tools/hls_audio_fixtures.py`. The generator records commands, encoder version and SHA-256 hashes in `provenance.json`. Packed AAC/MP3 objects include a producer-generated ID3 PRIV transport timestamp.

The fixture lengths avoid an empty terminal FLAC fragment and a tiny final MP3 segment. These files exercise the supported audio subset; they do not establish VLC or browser compatibility.

## HE-AAC objects

`heaac-*` and `heaacv2-*` are real HE-AAC and HE-AACv2 fMP4 objects, made with the FDK-AAC encoder (`fdkaac -p 5 -b 48000` and `fdkaac -p 29 -b 32000`, MP4 output) from a 44.1 kHz stereo test tone and segmented with `ffmpeg -c copy -f hls -hls_segment_type fmp4 -hls_time 2`. Their `esds` carries an AAC-LC core at half the output rate with backward-compatible SBR (and PS) signalling, and the sample entry shows the output rate. They are kept apart from `provenance.json` because FFmpeg in this repository's generator cannot produce them.
