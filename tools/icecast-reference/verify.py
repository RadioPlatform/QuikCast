#!/usr/bin/env python3
"""Verify captured provenance, byte integrity, event offsets, and extraction."""
import argparse
import hashlib
import json
from pathlib import Path

from capture import icy_blocks, parsed_response


def verify(directory):
    manifest = json.loads((directory / "manifest.json").read_text())
    actual_files = {file.name for file in directory.iterdir() if file.is_file()} - {"manifest.json"}
    if set(manifest) != actual_files:
        raise ValueError(f"{directory}: manifest file set mismatch")
    for name, item in manifest.items():
        data = (directory / name).read_bytes()
        if len(data) != item["bytes"] or hashlib.sha256(data).hexdigest() != item["sha256"]:
            raise ValueError(f"{directory / name}: manifest integrity mismatch")
    provenance = json.loads((directory / "provenance.json").read_text())
    if "Icecast " + provenance["release"] not in provenance["binary_version"]:
        raise ValueError(f"{directory}: binary release mismatch")
    if not provenance["image"]["Id"].startswith("sha256:"):
        raise ValueError(f"{directory}: image identity missing")
    if provenance.get("suite") == "media":
        for name, digest in provenance["media_sha256"].items():
            if hashlib.sha256((directory / name).read_bytes()).hexdigest() != digest:
                raise ValueError(f"{directory}: media provenance mismatch")
    elif hashlib.sha256((directory / "tone.mp3").read_bytes()).hexdigest() != provenance["tone_sha256"]:
        raise ValueError(f"{directory}: audio provenance mismatch")
    summary = json.loads((directory / "summary.json").read_text())
    for name, item in summary.items():
        raw = (directory / (name + ".response.bin")).read_bytes()
        parsed = parsed_response(raw)
        for key in ("status", "statuses", "headers", "body_bytes"):
            if parsed[key] != item[key]:
                raise ValueError(f"{directory}/{name}: {key} extraction mismatch")
        if "icy_blocks" in item and item["icy_blocks"] != icy_blocks(raw):
            raise ValueError(f"{directory}/{name}: ICY extraction mismatch")
        if item.get("audio_matches_fixture") is not None:
            audio = (directory / "tone.mp3").read_bytes()
            body = raw.partition(b"\r\n\r\n")[2]
            start = (audio * 2).find(body[:64])
            expected = (audio * (len(body) // len(audio) + 3))[start:start + len(body)] if start >= 0 else b""
            if (body == expected) != item["audio_matches_fixture"]:
                raise ValueError(f"{directory}/{name}: audio comparison mismatch")
    connections = 0
    for file in directory.glob("*.events.json"):
        name = file.name.removesuffix(".events.json")
        events = json.loads(file.read_text())
        sent = received = 0
        previous_time = 0
        for event in events:
            if event["at_seconds"] < previous_time:
                raise ValueError(f"{file}: time moved backwards")
            previous_time = event["at_seconds"]
            if event["event"] == "send":
                if event["request_offset"] != sent:
                    raise ValueError(f"{file}: request offset mismatch")
                sent += event["bytes"]
            if event["event"] == "receive":
                if event["response_offset"] != received:
                    raise ValueError(f"{file}: response offset mismatch")
                received += event["bytes"]
        if sent != (directory / (name + ".request.bin")).stat().st_size:
            raise ValueError(f"{file}: request length mismatch")
        if received != (directory / (name + ".response.bin")).stat().st_size:
            raise ValueError(f"{file}: response length mismatch")
        connections += 1
    print(f"{directory.name}: verified {len(manifest)} files, {connections} raw dialogues, {len(summary)} summaries")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    directories = [args.root] if (args.root / "manifest.json").exists() else sorted(
        path for path in args.root.iterdir() if path.is_dir() and (path / "manifest.json").exists())
    if not directories:
        raise ValueError("no completed captures found")
    for directory in directories:
        verify(directory)
    matrix_path = args.root / "compatibility.json"
    if matrix_path.exists():
        matrix = json.loads(matrix_path.read_text())
        allowed = {"observed-supported", "observed-rejected", "version-dependent", "unresolved"}
        for row in matrix["rows"]:
            if row["classification"] not in allowed:
                raise ValueError("unrecognized compatibility classification")
            for evidence in row["evidence"]:
                if not (args.root / evidence["fixture"]).is_file():
                    raise ValueError("missing compatibility evidence")
                item = json.loads((args.root / evidence["summary"]).read_text())[evidence["case"]]
                if evidence["status"] != item["status"] or evidence["body_bytes"] != item["body_bytes"]:
                    raise ValueError("compatibility extraction drift")
        print(f"compatibility: verified {len(matrix['rows'])} case classifications and evidence links")


if __name__ == "__main__":
    main()
