#!/usr/bin/env python3
"""Verify the milestone 4 raw capture, title blocks, clients and evidence links."""
import argparse
import hashlib
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/icecast-reference"))
from capture import icy_blocks
from verify import verify as verify_reference


def deinterleave(data):
    result = bytearray()
    position = 0
    while position < len(data):
        end = min(position + 16000, len(data))
        result.extend(data[position:end])
        position = end
        if position < len(data):
            units = data[position]
            if units > 65:
                raise ValueError("Quikcast metadata wire ceiling exceeded")
            position += 1 + units * 16
    return bytes(result)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=pathlib.Path)
    args = parser.parse_args()
    directory = args.directory.resolve()
    manifest = json.loads((directory / "manifest.json").read_text())
    if set(manifest) != {p.name for p in directory.iterdir() if p.is_file()} - {"manifest.json"}:
        raise ValueError("capture manifest file set mismatch")
    for name, digest in manifest.items():
        if hashlib.sha256((directory / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"capture integrity mismatch: {name}")
    provenance = json.loads((directory / "provenance.json").read_text())
    if provenance["result"] != "passed":
        raise ValueError("capture failed")
    for line in provenance["built_source_manifest"].splitlines():
        digest, name = line.split(maxsplit=1)
        if hashlib.sha256((ROOT / name.strip()).read_bytes()).hexdigest() != digest:
            raise ValueError(f"current production source differs from image: {name}")
    summary = json.loads((directory / "summary.json").read_text())
    tone = (directory / "tone.mp3").read_bytes()
    for name in ["curl-player-plain", "curl-player-icy-request"]:
        raw = (directory / f"{name}.mp3").read_bytes()
        audio = deinterleave(raw) if name.endswith("icy-request") else raw
        start = (tone * 2).find(audio[:256])
        if start < 0 or (tone * (len(audio) // len(tone) + 3))[start:start + len(audio)] != audio:
            raise ValueError("curl recovered audio differs")
        if summary[name]["exit_code"] != 28 or not summary[name]["byte_exact"]:
            raise ValueError("curl capture did not meet contract")
    for name, title in [("metadata-set-icy", "StreamTitle='Artist - Title';"), ("metadata-clear-icy", "StreamTitle='';")]:
        raw = (directory / f"{name}.response.bin").read_bytes()
        blocks = icy_blocks(raw)
        if blocks != summary[name]["icy_blocks"] or not any(block["text"] == title for block in blocks):
            raise ValueError("metadata raw extraction/delivery mismatch")
        audio = deinterleave(raw.partition(b"\r\n\r\n")[2])
        start = (tone * 2).find(audio[:256])
        if start < 0 or (tone * (len(audio) // len(tone) + 3))[start:start + len(audio)] != audio:
            raise ValueError("metadata-enabled recovered audio differs")
    for name in ["curl", "ffmpeg", "liquidsoap"]:
        item = summary[name + "-listener"]
        if not item["matches_captured_producer_bytes"] or item["external_decode_exit_code"] != 0:
            raise ValueError("external producer failed")
    metadata_responses = list(directory.glob("liquidsoap-extra-*.response.bin"))
    if not metadata_responses or not all(b" 200 " in p.read_bytes().split(b"\r\n", 1)[0] and b"<return>1</return>" in p.read_bytes() for p in metadata_responses):
        raise ValueError("Liquidsoap metadata update did not succeed")
    for release in ["2.4.4", "2.5.0"]:
        verify_reference(ROOT / "fixtures/icecast" / (release + "-metadata-edges"))
    matrix = json.loads((ROOT / "docs/internal/milestone-4-compatibility.json").read_text())
    for row in matrix["rows"]:
        for evidence in row["evidence"]:
            item = json.loads((ROOT / "docs" / evidence["summary"]).read_text())[evidence["case"]]
            if item["status"] != evidence["status"] or item["body_bytes"] != evidence["body_bytes"] or not (ROOT / "docs" / evidence["fixture"]).is_file():
                raise ValueError("reference matrix evidence mismatch")
    report = {"result": "passed", "capture_files_verified": len(manifest), "reference_dialogues": 42,
              "reference_matrix_cases": len(matrix["rows"]), "production_source_matches_image": True,
              "curl_audio_recovery": True, "title_setting_and_clearing": True,
              "external_producers": ["curl", "ffmpeg", "liquidsoap"],
              "liquidsoap_successful_metadata_requests": len(metadata_responses)}
    (directory.parent / "verification.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
