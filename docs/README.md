# Quikcast documentation sources

The public documentation is the Writerside module at `docs/Writerside`.
Open it in a JetBrains IDE with Writerside, select the **Quikcast** instance (`hi`),
and preview or export the site.

- `Writerside/topics/Default-topic.md` is the introduction.
- `Writerside/hi.tree` lists the published operator guides.
- Topics outside that navigation are internal notes and are not part of the public site.
- `Writerside/resources/` contains only the example configuration download.
- `Writerside/resources-manifest.json` maps that download to its repository source.

Public documentation uses example hostnames and addresses. Do not include actual
server addresses, session captures, test reports, source snapshots or evidence
archives in published topics or resources.

The resource refresh tool is restricted to `config/quikcast.example.toml`:

```sh
python3 -B tools/proof/writerside_resources.py
```
