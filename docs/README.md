# Quikcast documentation sources

The documentation lives in the Writerside help module at `docs/Writerside`.
Open this directory in a JetBrains IDE with the Writerside plugin, select the
**Quikcast** instance (`hi`), and use its preview or export to a web archive.

- `Writerside/topics/Default-topic.md` is the overview and start page.
- `Writerside/topics/*.md` are native Writerside Markdown topics. Edit these files directly.
- `Writerside/hi.tree` defines the navigation and includes every documentation topic.
- `Writerside/resources/` contains downloadable snapshots of linked repository files.
- `Writerside/resources-manifest.json` maps each download to its repository source.
- `Writerside/images/` contains the chart used by the measured milestone 3 report.

From the repository root, refresh bundled snapshots after changing their source files:

```sh
python3 -B tools/proof/writerside_resources.py
```

Regenerate the measured milestone 3 topic and its downloads with:

```sh
python3 -B tools/proof/report.py
```

Compatibility JSON files and standalone audit artifacts remain in `docs` because
proof tooling and historical evidence reference them there. Historical paths
inside reports and evidence manifests retain their original meaning. Moving and
converting topics changes their paths and bytes; existing sealed evidence
inventories are historical snapshots and have not been resealed by this migration.
