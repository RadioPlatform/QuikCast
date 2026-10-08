# Native FLAC fixtures

`ffmpeg-native.flac` is a deterministic 3-second, 997 Hz sine, 48 kHz stereo,
16-bit native FLAC bitstream generated with FFmpeg 8.1.2 (test tooling only):

```sh
ffmpeg -hide_banner -loglevel error -f lavfi \
  -i 'sine=frequency=997:sample_rate=48000:duration=3' \
  -ac 2 -c:a flac -f flac pipe:1 > fixtures/flac/ffmpeg-native.flac
ffprobe -v error -show_packets -show_entries packet=pos,size -of json \
  fixtures/flac/ffmpeg-native.flac > fixtures/flac/packets.json
```

The pipe output intentionally retains live/unknown STREAMINFO frame sizes, sample
count and MD5. `packets.json` is an independent FFprobe packet-boundary oracle for
socket tests. Parser tests verify exact preservation including the final CRC-16.
No encoder/decoder subprocess is used by the production server or Rust tests.
