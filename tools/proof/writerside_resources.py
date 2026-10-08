#!/usr/bin/env python3
"""Refresh the repository-file snapshots bundled with the Writerside help."""
import html
import json
import shutil
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MODULE = ROOT / 'docs/Writerside'
MANIFEST = MODULE / 'resources-manifest.json'


def bundle(relative):
    source = ROOT / relative
    name = relative.replace('/', '--')
    destination = MODULE / 'resources' / name
    if source.suffix == '.tsx':
        name += '.zip'
        destination = MODULE / 'resources' / name
        with zipfile.ZipFile(destination, 'w', zipfile.ZIP_DEFLATED) as archive:
            archive.write(source, arcname=source.name)
    else:
        shutil.copy2(source, destination)
    return name


def evidence_link(scenario, filename, label):
    relative = f'evidence/milestone-3/{scenario}/{filename}'
    name = bundle(relative)
    manifest = json.loads(MANIFEST.read_text())
    manifest[name] = relative
    MANIFEST.write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    return f'{label} (<resource src="{html.escape(name, quote=True)}"/>)'


def refresh():
    manifest = json.loads(MANIFEST.read_text())
    for name, relative in manifest.items():
        if bundle(relative) != name:
            raise ValueError(f'Resource name mismatch: {name}')
    shutil.copy2(ROOT / 'evidence/milestone-3/memory.png',
                 MODULE / 'images/milestone-3-memory.png')
    print(f'Refreshed {len(manifest)} Writerside resource snapshots and the memory chart.')


if __name__ == '__main__':
    refresh()
