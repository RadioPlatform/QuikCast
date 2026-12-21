# Bundled country database

`user-country.mmdb` is the combined IPv4/IPv6 **user-country** dataset from
[sapics/ip-location-db](https://github.com/sapics/ip-location-db), retrieved
2026-12-21 from the `latest` release. Upstream recommends this dataset for
end-user country lookups and distributes it under the
[Public Domain Dedication and License v1.0](https://opendatacommons.org/licenses/pddl/1.0/)
(see `LICENSE-PDDL.html`).

Source: https://github.com/sapics/ip-location-db/releases/download/latest/user-country.mmdb

Upstream checksum: `upstream.sha256`. Prepared asset checksum:
`user-country.mmdb.sha256`. The source checksum was verified before preparation.

The upstream file has an empty metadata `description`, which maxminddb 0.32's
full verifier rejects. `tools/bundle_geoip.py` fills only that metadata value;
all network mappings, country records and offsets remain unchanged. The records
use `country_code`, including `XK` for Kosovo. Lookup normalizes `FX` to `FR`
and `AC`/`TA` to `SH`. Legacy `AN` has multiple successor territories and is
treated as unknown rather than guessed. Quikcast also supports the MaxMind
`country.iso_code` schema for operator-supplied databases.

The prepared file is embedded in the executable, verified once per process and
shared across configuration reloads. It is used whenever `access.geoip_database`
is omitted, including when `[access]` is absent. An explicit path takes precedence;
an unreadable or invalid explicit file fails startup/reload without falling back.
No runtime download or automatic refresh occurs. Update the embedded snapshot
and rebuild to refresh it, or configure a managed external database.

The `Refresh GeoIP database` workflow (`.github/workflows/geoip-refresh.yml`) does
this weekly: if upstream has a new checksum it bundles the file, runs the access
tests and opens a pull request on the `automation/geoip-refresh` branch. Nothing
reaches `main` or a release until that pull request is merged.

To refresh the snapshot by hand, download the source and its checksum, then run:

```sh
curl -fL https://github.com/sapics/ip-location-db/releases/download/latest/user-country.mmdb -o /tmp/user-country.mmdb
curl -fL https://github.com/sapics/ip-location-db/releases/download/checksum/user-country.mmdb.sha256 -o /tmp/user-country.mmdb.sha256
python3 tools/bundle_geoip.py /tmp/user-country.mmdb /tmp/user-country.mmdb.sha256
cargo test --lib access::tests
```

Update the retrieval date above and commit the database and both checksum files.

## Bundled ASN database

`origin-asn.mmdb` is the combined IPv4/IPv6 **origin-asn** dataset from the same
project (PDDL 1.0, no attribution required), retrieved 2026-11-16 from the
`latest` release. Upstream compiles it from RIR delegated stats, Route Views and
RIPE RIS BGP data, plus geofeeds. It is stored unmodified: its SHA-256 equals the
upstream checksum in `origin-asn.mmdb.sha256`, and unlike the country file it
needs no metadata fix.

Source: https://github.com/sapics/ip-location-db/releases/download/latest/origin-asn.mmdb

It is embedded, verified once per process the first time an ASN rule needs it,
and shared across reloads. An explicit `access.asn_database` takes precedence, as
does a `access.geoip_database` that itself holds ASN records. The refresh
workflow updates it alongside the country file.
