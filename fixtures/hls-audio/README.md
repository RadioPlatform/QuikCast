# HLS audio fixtures

These are test-only audio objects generated with FFmpeg. Quikcast does not run FFmpeg in production.

Regenerate from the repository root with `python3 tools/proof/hls_audio_fixtures.py`. The generator records commands, encoder version and SHA-256 hashes in `provenance.json`. Packed AAC/MP3 objects include a producer-generated ID3 PRIV transport timestamp.

Run `python3 tools/proof/hls_audio_smoke.py` to upload these objects to the actual daemon, verify byte-preserving GET/HEAD responses and decode all five modes from their served master playlists. The MPEG-TS baseline uses the existing HLS fixtures. Evidence is written to `evidence/generalized-hls-audio/`.

The fixture lengths avoid an empty terminal FLAC fragment and a tiny final MP3 segment. These files exercise the supported audio subset; they do not establish VLC or browser compatibility.
