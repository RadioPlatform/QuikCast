#!/usr/bin/env python3
"""Verify and prepare a downloaded ip-location-db user-country MMDB for bundling."""
import argparse
import hashlib
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("checksum", type=Path)
    parser.add_argument("--output", type=Path, default=Path(__file__).resolve().parents[1] / "assets/geoip")
    args = parser.parse_args()
    raw = args.source.read_bytes()
    expected = args.checksum.read_text().split()[0]
    if hashlib.sha256(raw).hexdigest() != expected:
        parser.error("upstream SHA-256 mismatch; bundle was not changed")

    # The upstream generator leaves description empty. maxminddb::Reader::verify
    # requires it to be nonempty. Change only this metadata value, after the tree
    # and data sections, so network mappings and record offsets stay intact.
    marker = b"\xab\xcd\xefMaxMind.com"
    start = raw.rindex(marker) + len(marker)
    empty = b"\x4bdescription\xe0"
    metadata = raw[start:]
    if metadata.count(empty) == 1:
        description = b"ip-location-db user-country (IPv4 and IPv6)"
        value = b"\xe1\x42en" + bytes([0x5d, len(description) - 29]) + description
        metadata = metadata.replace(empty, b"\x4bdescription" + value, 1)
    bundled = raw[:start] + metadata
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "user-country.mmdb").write_bytes(bundled)
    (args.output / "upstream.sha256").write_text(expected + "  user-country.mmdb\n")
    (args.output / "user-country.mmdb.sha256").write_text(
        hashlib.sha256(bundled).hexdigest() + "  user-country.mmdb\n"
    )


if __name__ == "__main__":
    main()
