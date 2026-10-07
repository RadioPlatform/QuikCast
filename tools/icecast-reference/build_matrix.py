#!/usr/bin/env python3
"""Publish reviewed classifications tied to actual reference fixture paths."""
import argparse
import json
from pathlib import Path


def build(root):
    rows = []

    def row(identity, classification, names, observation, contract, suffix=""):
        evidence = []
        for release in ("2.4.4", "2.5.0"):
            directory = root / (release + suffix)
            summary = json.loads((directory / "summary.json").read_text())
            for name in names:
                item = summary[name]
                evidence.append({"release": release, "fixture": f"{directory.name}/{name}.response.bin",
                                 "status": item["status"], "body_bytes": item["body_bytes"],
                                 "summary": f"{directory.name}/summary.json", "case": name})
        rows.append({"id": identity, "classification": classification, "observation": observation,
                     "quikcast_contract": contract, "evidence": evidence})

    row("put-eof-audio", "observed-supported", ["put-eof-listener"],
        "Both delivered byte-identical audio from EOF-delimited PUT.", "Support bounded EOF source adapter.")
    row("source-admission-timing", "version-dependent", ["put-eof", "put-expect", "source-ice"],
        "2.4.4 early final 200; 2.5.0 raw PUT did not emit final 200 in the captured window; both accepted SOURCE immediately.",
        "Raw/legacy use early acceptance; framed HTTP uses normal completion. Never infer rejection from response absence.")
    row("legacy-source", "observed-supported", ["source-ice-listener", "source-http-listener"],
        "Both legacy request-line forms delivered matching audio in both releases.", "Support these two SOURCE forms only.")
    row("auth-invalid-or-empty", "observed-rejected", ["auth-failure", "auth-missing"],
        "Invalid or empty Basic tokens received 401 in both releases. auth-missing has an empty token, not an absent header.",
        "Reject invalid/missing credentials before admission/body consumption.")
    row("expect-auth-failure", "observed-rejected", ["expect-auth-denied"],
        "401 without interim 100 in both releases.", "No 100 for failed authentication.", "-followup")
    row("chunked-audio-integrity", "version-dependent", ["put-chunked", "put-chunked-listener"],
        "2.4.4 admitted but relayed literal chunk markers; 2.5.0 delivered matching decoded audio and final 200 after zero chunk.",
        "Decode framing correctly; do not reproduce corruption.")
    row("finite-content-length", "version-dependent", ["put-content-length", "put-content-length-listener"],
        "2.4.4 finite upload remained listenable; 2.5.0 post-upload listener saw 404. Coverage does not establish full semantics.",
        "Implement standard declared-length semantics and integration-test longer incremental uploads.")
    row("source-half-close", "version-dependent", ["put-eof-half-close", "put-length-incremental"],
        "Focused dialogue retains observed responses/absence and partial-body listener statuses; no guessed final response.",
        "Cleanly end the generation on EOF; do not confuse half-close with successor state.", "-followup")
    row("icy-disabled", "observed-supported", ["icy-disabled"],
        "Encoded audio matched the fixture with no ICY insertion.", "Unmodified encoded bytes when ICY is not requested.")
    row("icy-empty", "observed-supported", ["icy-empty"],
        "16000-byte interval; padded StreamTitle='' initially, then zero-length unchanged blocks.",
        "Match the measured interval/block format in milestone 4.")
    row("metadata-update-and-fields", "observed-supported", ["metadata-set-icy", "metadata-change-icy", "metadata-fields-icy"],
        "Song changes and artist/title composition arrived after historical burst metadata; extra fields accepted, not proven emitted.",
        "Typed latest metadata per interval; explicit song precedence; document historical-burst timing difference.")
    row("metadata-unicode-quotes", "observed-supported", ["metadata-unicode-quote-icy"],
        "Sample UTF-8 title preserves apostrophe and backslash bytes in both releases.",
        "Preserve measured bytes; untested embedded delimiters/control cases require targeted evidence before milestone 4.")
    row("metadata-clearing", "version-dependent", ["metadata-clear", "metadata-clear-icy"],
        "song= cleared on 2.4.4; 2.5.0 acknowledged success but retained previous title in the extended window.",
        "Explicit empty song clears; omitted values remain distinguishable.")
    row("metadata-authorization", "observed-rejected", ["metadata-cross-mount-denied", "metadata-no-auth"],
        "Wrong mount credentials and genuinely absent Authorization returned 401.", "Authorize only the target mount/current generation.")
    row("metadata-own-mount", "observed-supported", ["metadata-other-authorized"],
        "Mount-specific credentials permitted their own update.", "Per-mount credential scope.")
    row("source-disconnect-reconnect", "observed-supported", ["source-disconnect-listener", "inactive-after-disconnect", "reconnect-icy-cleared"],
        "Listener EOF after source close, inactive GET 404, reconnect with initial empty title.", "Generation-local lifecycle; never cross generations.")
    row("curl-finite-upload", "version-dependent", ["curl-listener"],
        "2.4.4 delivered audio but curl timed out at 3s; 2.5.0 returned an empty reply and probe saw 404.",
        "Do not claim all live curl combinations passed; preserve the exact finite-file trace.")
    row("ffmpeg-source", "observed-supported", ["ffmpeg-listener"],
        "FFmpeg exited 0; listener HTTP 200 in both. Output includes an ID3 tag absent from the input tone.",
        "Encoder compatibility test; no FFmpeg runtime dependency.")
    for release in ("2.4.4", "2.5.0"):
        directory = root / release
        raw = (directory / "ffmpeg-listener.response.bin").read_bytes().partition(b"\r\n\r\n")[2]
        if raw[:3] != b"ID3" or len(raw) < 10:
            raise ValueError("unexpected FFmpeg fixture prefix")
        tag_size = 10 + sum((raw[6 + i] & 127) << (7 * (3 - i)) for i in range(4))
        matches = raw[tag_size:] == (directory / "tone.mp3").read_bytes()[:len(raw) - tag_size]
        if not matches:
            raise ValueError("FFmpeg audio after ID3 differs from input")
        rows[-1].setdefault("derived_checks", []).append(
            {"release": release, "id3_bytes": tag_size, "remaining_audio_matches_input_prefix": matches})
    row("liquidsoap-source-and-icy", "observed-supported", ["liquidsoap-listener", "liquidsoap-icy"],
        "See dedicated bounded readiness captures and source/admin access logs; this classification requires both successful listener probes.",
        "Automated real source/metadata compatibility client; no server-side media process.", "-liquidsoap")
    for release in ("2.4.4", "2.5.0"):
        summary = json.loads((root / (release + "-liquidsoap") / "summary.json").read_text())
        if any(" 200 " not in summary[name]["status"] or summary[name]["body_bytes"] == 0
               for name in ("liquidsoap-listener", "liquidsoap-icy")):
            raise ValueError("Liquidsoap listener readiness/delivery not demonstrated")
    rows.append({"id": "remaining-reference-coverage", "classification": "unresolved", "evidence": [],
                 "observation": "Absent source Authorization, large/slow finite bodies, metadata maxima/delimiters/charset, broader client/player versions not measured.",
                 "quikcast_contract": "Add targeted fixtures before freezing those ambiguous details; no presumed passes."})
    result = {"schema_version": 1, "capture_date_utc": "2026-10-07", "rows": rows}
    (root / "compatibility.json").write_text(json.dumps(result, indent=2) + "\n")
    print(f"Wrote {len(rows)} reviewed compatibility cases")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    build(parser.parse_args().root)
