# Offline country lookup fixture

`GeoIP2-Country-Test.mmdb` is synthetic test data from
https://github.com/maxmind/MaxMind-DB/blob/main/test-data/GeoIP2-Country-Test.mmdb,
retrieved 2026-10-08. Copyright (c) 2013–2026 MaxMind, Inc.; distributed under
its MIT license (see LICENSE-MIT). This is not a production GeoIP database.
Tests never fetch or update it and require no internet.

Representative fixture mappings: 81.2.69.160 -> GB; 2001:218::1 -> JP.
192.0.2.1 is absent. The test suite also checks local/private addresses,
corruption, an incompatible schema, concurrent reads, and file removal after
startup.
