# Build and release workflow

`workflows/release.yml` runs on every branch/tag push and supports manual runs.
Formatting, Clippy and the Rust test suite must pass before release builds begin.

The native build matrix produces Linux x64/ARM64, macOS Intel/Apple Silicon and
Windows x64 binaries. Linux builds use Ubuntu 22.04 and require glibc 2.35 or newer.
The bundled MMDB and UI assets are embedded directly by Rust; the workflow does
not require Python or a frontend build.

Each successful run publishes `build-<run-id>` to GitHub Releases. Linux/macOS
archives use `.tar.gz`; Windows uses `.zip`. `SHA256SUMS` accompanies the archives.
Packages include the binary, example configuration, commit ID and bundled GeoIP
license and provenance.

Default-branch builds are regular releases. A build of the current default-branch
commit is marked latest; older builds do not replace it. Other branches and tags
produce prereleases. Releases remain drafts until all five builds succeed and
all assets are uploaded. Reruns reuse the release and skip an already published
release.

Only the publishing job has `contents: write`. It uses the automatic
`GITHUB_TOKEN`; no custom release token is needed.
