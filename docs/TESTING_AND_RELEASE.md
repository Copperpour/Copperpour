# Testing And Release

Run the [Rust baseline and applicable CI jobs](../AGENTS.md#before-you-push).
See [build requirements](../DEV.md#build-requirements) for Protobuf setup.

## Coverage Map

| Area | Source of tests |
|---|---|
| MCP protocol, CLI, and asset contracts | `crates/copperpour/tests` and `crates/copperpour/src` unit tests |
| Router and toolset invariants | `crates/copperpour-core/src/router` tests |
| Dispatch and required-argument behavior | `crates/copperpour-core/src/mcp/handler.rs` tests |
| Domain handlers and evidence rules | tests beside handlers in `crates/copperpour-tools-*`, plus full-catalogue tests in `crates/copperpour-core/src/tools` |
| S-expression parsing and atomic writes | `crates/copperpour-sexp` tests |
| Typed schematic model | `crates/copperpour-schematic-editor` tests |
| IPC builders, transport, and client behavior | `crates/copperpour-ipc` tests |
| Real KiCad behavior | ignored live tests and the real-KiCad job (`e2e-kicad.yml`) |
| Viewer engine and browser service | `crates/copperpour-viewer` engine and HTTP/SSE tests, included in workspace checks |
| Python plugin | `plugin/tests` and the plugin CI job |
| PCM package | `packaging/validate-pcm.py` and packaging CI jobs |
| Claude Desktop extension (`.mcpb`) | `packaging/build-mcpb.py`, `packaging/validate-mcpb.py`, `packaging/tests/test_mcpb.py`, and packaging/release CI jobs |
| Official MCP Registry (`server.json`) | `packaging/mcp-server.json`, `packaging/mcp-registry-server.py`, `packaging/tests/test_mcp_registry.py`, `ci.yml`, `release.yml`, and `mcp-registry.yml` |

Run the engine tests without GUI prerequisites using
`cargo test -p copperpour-viewer --locked`. Workspace commands compile the
embedded frontend assets along with the engine/service, but do not execute their
JavaScript. Browser visual/CSP execution checks and native KiCad-renderer
smoke tests are separate evidence; HTTP header tests do not substitute for them.

## Integration Test Targets

Each file directly under a crate's `tests/` is a separate binary that links the whole
crate. Add a new test file to `tests/integration/` and list it in its `main.rs`, so it
shares one binary. Run one file's tests with, for example,
`cargo test -p copperpour --test integration protocol_stdio::`.

Give a file its own target only when a workflow or script runs it by name, or when it
changes its process's environment or working directory.

## Evidence-Focused Regression Tests

When a tool returns a count, success state, or verdict, test the evidence behind
that field. Reference cases include:

- complete DRC category parsing in `crates/copperpour-tool-api/src/tools/cli.rs`;
- DRC-backed review/readiness decisions in
  `crates/copperpour-tools-design/src/tools/design_review.rs` and
  `crates/copperpour-tools-fab/src/tools/manufacturing.rs`;
- footprint-type discrimination in `copperpour-ipc/src/builders.rs` and
  post-commit read-back in
  `crates/copperpour-tools-design/src/tools/pcb_sync/live_board.rs`;
- closed-board placement and flip refusal cases under `crates/copperpour-tools-pcb/src/`:
  `tools/pcb_components/closed_board.rs` (tested in
  `tools/pcb_components/tests/`).

Use real KiCad-generated fixtures for formats KiCad owns. For an IPC path, unit
tests should prove request construction and failure classification; an ignored
live test or the end-to-end workflow should prove behavior that depends on a
running editor.

IPC doubles in core and the domain crates must use the shared `copperpour_tool_api::test_support::MockIpcServer`.
The returned guard owns an already-listening, process-unique `inproc://`
endpoint and joins its worker when dropped. Retain that guard for the whole
test. Do not discover a free TCP port by binding it, dropping the listener, and
then asking NNG to bind the same port: another process can claim the port in
between, making otherwise deterministic tests fail with `AddressInUse`.

Use the equivalent `tests/mock_kicad` guard in `copperpour-ipc` integration
tests. Both guards keep listening until dropped.

The Specctra import undo boundary has a manual live gate because KiCad IPC can
create a named commit but cannot invoke the editor's Undo action. Open a
disposable copy of
`crates/copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb`,
set `COPPERPOUR_LIVE_SPECCTRA_BOARD`, `KICAD_API_SOCKET`, and (when it is not on
`PATH`) `KICAD_CLI_PATH`, set `FREEROUTING_JAR` to the local Freerouting 2.3.0
JAR, then run:

```text
cargo test -p copperpour-tools-pcb --features freerouting --locked one_undo_restores_the_exact_pre_import_board_snapshot -- --ignored --nocapture
```

When the test prints `LIVE_UNDO_READY`, press Ctrl+Z once in PCB Editor. The
test passes only when the exact pre-import IPC snapshot returns.

## Zone deletion live check

Open a disposable board with at least two copper zones in KiCad and enable its
IPC API. Set `COPPERPOUR_ZONE_TEST_BOARD` to that copy and
`COPPERPOUR_ZONE_TEST_IPC_ADDRESS` to the endpoint serving it, then run:

```text
cargo test -p copperpour-tools-pcb --locked live_zone_delete_on_configured_disposable_board --lib -- --ignored --nocapture
```

This deletes one observed zone, waits through KiCad's asynchronous refill, and
requires stable live readback with the target absent, other zones preserved,
and remaining copper reported filled. It does not invoke Undo. On KiCad 10.0.5,
refill and deletion produce separate undo entries: undo the refill, then the
deletion. Compare the restored IPC snapshot with the pre-delete state, then
save and independently check the board with pcbnew.

## CI And Live Validation

PR CI runs on GitHub Actions ([GOVERNANCE.md](../GOVERNANCE.md#where-ci-runs)):
`ci.yml` runs on every PR: the Rust workspace on Linux, formatting, clippy,
documentation tests, plugin, Nix, licenses, PCM validation and the offline
build; `windows.yml`, `macos.yml` and `linux-aarch64.yml` run Check & Test on
those systems (Linux aarch64 on `ubuntu-24.04-arm`).
`e2e-kicad.yml` checks for KiCad 10.0.9 on Windows, macOS, and Ubuntu
before running tests weekly, on demand, and for releases.
Its `live-ipc` job runs the ignored live
IPC tests against a running PCB Editor on `ubuntu-24.04` through
`scripts/live-ipc-tests.sh`, which also runs locally on a display of its own.
Ask a maintainer to apply the
`run:e2e-kicad` label to a pull request when KiCad-facing behavior needs that
evidence.

`kicad-drift.yml` compares KiCad with the vendored IPC protocol, weekly and on
demand (`gh workflow run kicad-drift.yml`), and keeps its report in one issue,
*KiCad drift report*. A second issue, *KiCad API matrix*, has a row per API
command: the KiCad release that first has a handler for it, what of Copperpour
sends it, and what the live tests saw KiCad answer. It begins with what is still
to decide: each command Copperpour doesn't send and each protocol change it
hasn't vendored needs an outcome in `crates/copperpour-ipc/kicad-outcomes.toml`.

Before creating a release tag, run `cargo xtask collect-api-migrations
<version>` and `cargo xtask fix-doc-counts`, and commit the result. The first
moves the notes in `docs/api-migrations/` into `docs/API_MIGRATIONS.md` and
archives releases older than the two most recent minor series into
`docs/api-migrations/archive/`; the second rewrites the tool counts in the
docs, which PRs leave alone. Then a maintainer runs `release.yml` against the
exact candidate ref
(`gh workflow run release.yml --ref <candidate> -f version=<version>`). It runs
the `doc-counts` check, which fails on a stale count, and the `kicad-outcomes`
check, which fails while anything in a supported KiCad version still needs an
outcome or blocks the release. It builds the Linux x86_64
and aarch64, Windows and both macOS release binaries, the four PCM packages and
Claude Desktop extensions (`.mcpb`), validates them (the Linux aarch64 binary
must need no glibc newer than GLIBC_2.36, the x86_64 release's floor), merges
the Linux x86_64 and aarch64 PCM zips into `copperpour-pcm-v<version>-linux.zip`,
writes the per-OS addon repository metadata for Linux, macOS, and Windows,
renders and validates the Official MCP Registry `server.json`, and runs the
real-KiCad job. It publishes nothing. The offline `server.json` checks are
mandatory; the live `mcp-publisher validate` call only warns, so a registry
outage can't block a release. Resolve that warning before publishing the draft.

Pushing the tag runs the same graph on the tagged commit. When every job
passes, it creates a draft release with all the assets. A failure in any job
means no draft, so no partial set of assets is published. A maintainer replaces
the generated notes with written ones and publishes the draft. Publishing a
stable release triggers `.github/workflows/mcp-registry.yml`, which downloads
the four `.mcpb` release assets, verifies their SHA-256 digests against the
GitHub Release metadata and MCPB validators, validates the rendered
`server.json` with `mcp-publisher validate`, authenticates via GitHub Actions
OIDC, and publishes `io.github.Copperpour/copperpour` to
`registry.modelcontextprotocol.io`.

Include a short **"Which asset should I download?"** table near the top of the
written GitHub Release notes so first-time users pick one artifact instead of
installing duplicates:

| If you use… | Download |
|---|---|
| **Claude Desktop** | `copperpour-v<version>-<os>-<arch>.mcpb` (self-contained; KiCad PCM is optional) |
| **KiCad 10 with Claude Code, Codex, Cursor, Antigravity, or other MCP clients** | `copperpour-pcm-v<version>-<os>.zip` (Linux bundles `x86_64` + `aarch64`; macOS is universal) |
| **Standalone CLI binary (without the KiCad toolbar button or native Specctra bridge)** | `copperpour-v<version>-<target>.{tar.gz,zip}` (or Homebrew / `cargo-binstall`) |
| **KiCad addon repository submission (maintainers)** | `copperpour-pcm-v<version>-metadata.json` |

In the PR description, list every command run and explicitly name checks skipped
because they require KiCad, another operating system, credentials, or release
infrastructure.

## Documentation

For a public behavior change, inspect README, `DEV.md`, `tool-directory.md`,
these developer maps, and bundled guidance under
`crates/copperpour/assets/skills` and `assets/agents`. Tool-count locations and
their enforcement are defined by `CONTRIBUTING.md` and
`crates/copperpour/tests/doc_tool_counts.rs`; link to the authoritative catalogue
instead of copying totals into new documents.

Every behavioral claim in these maps should name its source module. When the
module changes, a contributor can find the claim by searching for the old path.
Describe unimplemented future behavior explicitly as design intent rather than
current capability.

## Packaging And Release

Build the server and embedded viewer with `cargo build --release -p copperpour`.
Changes to plugin files, binary layout, metadata,
icons, or release scripts require PCM assembly and
`packaging/validate-pcm.py` validation, which also applies KiCad's addon
guidelines; its tests run with `python -m unittest discover -s packaging/tests`.
Keep tool and toolset counts out of the package descriptions, since they change
every release. The template's version `status` is `stable`, since KiCad's addon
repository lists Copperpour. KiCad's **Install** button picks the newest compatible
`stable` version and falls back to a `testing` one when there is none. So `testing`
keeps a release from being the default only while a compatible `stable` version is
listed; leave a release that must not reach users out of the repository.

`packaging/build-pcm.ps1` and `build-pcm.sh` enumerate the files staged into the
PCM archive. Developer documentation stays in the repository and is not added
to release zips.

KiCad's official addon repository lists a package from a metadata file whose
versions carry `download_sha256` and `download_url`, values that exist only
once the zips are built. `packaging/metadata.json` therefore stays a template
with one bare version entry; do not stamp release hashes into it. The release
workflow builds per-OS zips (`build-pcm.ps1` / `build-pcm.sh`, each stamping
its encoded PCM version `patch * 10 + os`: `1` = Linux, `2` = macOS, `3` =
Windows), merges the Linux `x86_64` and `aarch64` zips with
`packaging/merge-pcm.py` into `copperpour-pcm-v<version>-linux.zip`, runs
`packaging/pcm-submission-metadata.py` across the three per-OS zips (`linux`,
`macos`, `windows`), and attaches those three zips and
`copperpour-pcm-v<version>-metadata.json` to the GitHub release. The metadata
has three single-OS version entries with unique encoded versions (`0.22.1`,
`0.22.2`, `0.22.3` for `0.22.0`) and says `"license": "open-source"`, because
the repository also checks against the v1 schema, which has no AGPL entry. To
list a release, copy all three `versions` entries and top-level
`keep_on_update` rule into `packages/<identifier>/metadata.json` in a merge
request to <https://gitlab.com/kicad/addons/metadata>. The keep rule preserves
the existing plugin `settings.json` across the upgrade. The macOS and Windows
PR checks run `packaging/smoke-pcm-settings.py` to verify the installed
launcher and a settings save against a simulated upgrade.

Official MCP Registry publishing follows the same template-and-hash split:
`packaging/mcp-server.json` stays a template without hardcoded `packages`
entries, because `fileSha256` digests only exist once the four `.mcpb` bundles
are built. The server name keeps `io.github.Copperpour/copperpour` to match the
case-sensitive `repository_owner` claim issued by GitHub Actions OIDC
(`modelcontextprotocol/registry#689`). On `release: types: [published]` (or a
manual `workflow_dispatch` on `.github/workflows/mcp-registry.yml`, which
defaults to `dry_run: true`), `packaging/mcp-registry-server.py from-release`
verifies the published release's four `.mcpb` assets and renders `server.json`,
then `mcp-publisher` validates it against `registry.modelcontextprotocol.io`
and publishes with `--skip-existing` so reruns for an identical active version
stay idempotent. That live validation is mandatory: if the registry was down,
rerun the workflow. Its Python dependencies are installed from the hash-locked
`packaging/mcp-registry-requirements.txt`, whose header says how to regenerate
it. Verify a published entry via:

```bash
curl -fsSL "https://registry.modelcontextprotocol.io/v0/servers?search=io.github.Copperpour/copperpour"
```

WinGet publishing renders its manifests from the published release.
`.github/workflows/winget.yml` runs `packaging/render-winget-manifest.py`, which checks
the Windows archive against the release's SHA-256, then `winget validate`, then
`wingetcreate submit`, which opens the `Copperpour.Copperpour` PR on
`microsoft/winget-pkgs`. The first version and later ones use the same path. A manual
`workflow_dispatch` defaults to `dry_run: true`, which stops after validation. A rerun
skips a version whose PR is open or merged. Microsoft reviews and merges the PR.

To set it up once, create a bot account with no access to this repository. Fork
`microsoft/winget-pkgs` there, create a classic token with the `public_repo` scope
(wingetcreate rejects fine-grained tokens), and store it:

```bash
gh secret set WINGET_TOKEN --repo Copperpour/Copperpour --env winget
```

The bot must accept Microsoft's contributor license agreement on its first PR, by the
comment that PR's CLA check asks for.

WinGet unpacks to `%LOCALAPPDATA%\Microsoft\WinGet\Packages\<package>_<source>\`, with
no version in the path. `install.rs::winget_package_exe` registers that path instead of
the `WinGet\Links` symlink, because an upgrade without the right to create symlinks
deletes the link. An upgrade also fails with `Access is denied` while a client still
runs `copperpour.exe`. To check a manifest on Windows, run
`winget settings --enable LocalManifestFiles` as administrator, then
`winget install --manifest <dir>`.

For the first release with the browser settings action, smoke-test the candidate
PCM archive with Debian's packaged KiCad 10. Use a fresh KiCad profile, select
`/usr/bin/python3`, enable the KiCad API, and install the archive through PCM.
Start with the matching Python venv package absent and record whether the action
appears and what diagnostic KiCad shows. Install `python3-venv`, recreate the
plugin environment in PCB Editor preferences, and verify that **Copperpour
Settings** opens from the toolbar and saves a change to the installed
`settings.json`. Record the Debian suite, KiCad and Python versions, and both
outcomes in the release validation notes.

On Debian testing (forky), KiCad `10.0.8+dfsg-1` and Python 3.14.10,
Python reported missing `ensurepip` without `python3-venv`. The toolbar
action also stayed hidden when the archive omitted `requirements.txt`.
Both PCM builders now include the comment-only manifest that KiCad's Python
loader expects, and the PCM validator requires it. In a fresh profile with
`python3-venv`, the rebuilt merged archive installed through PCM, exposed
the toolbar action, and saved a change to the installed `settings.json`.

## Browser viewer

Design crate tests for `open_schematic_viewer` exercise its served MCP schema,
canonical-root reuse, saved-data HTTP response and context teardown,
plus opener success/failure/timeout and startup recovery. Run
`cargo test -p copperpour-tools-design --locked tools::viewer` and the workspace gates.
Also check `--no-default-features`: this loopback service is available offline.

Check browser launch and interaction on the affected desktop platforms.

## Server guidance delivery

Run `cargo test -p copperpour-core --locked guidance` for served resource/tool
success and refusal cases, embedded asset inventory, and instructions with/without
a drift probe. `cargo test -p copperpour --locked --test integration guidance`
checks the real binary: guidance works without `init`, no native skill files are
installed, and the one-time drift notice does not suppress rules on later starts.
Resource-not-found and malformed-parameter errors remain JSON-RPC errors; bad
`get_guidance` inputs remain structured tool errors. Local profile edits are not
served as resources. The normal workspace gates cover catalog/installer sharing.

## Native/Rust Specctra selection

`cargo test -p copperpour-routing -p copperpour-tools-pcb -p copperpour-core --locked --lib specctra` covers the shared model,
existing parser/adoption corpus and exporter selection. The native-profile mode
matrix uses a child process with an isolated bridge directory, an authenticated
HTTP bridge double serving KiCad-authored DSNs and a bound IPC double. It checks
all modes, unavailable/invalid native exports, Rust fallback, shared safety
refusals and post-export source changes. Model identities are compared against
identities derived from Rust DSNs in the fixture corpus.

The circular-cutout fixture is generated/exported by KiCad and routed by
Freerouting. Its manifest-bound SES apply is served with an IPC double and a
native-import board oracle; created geometry/layers/nets are compared with that
oracle. The default test uses a DRC stub only for control-flow evidence. For real
KiCad DRC on the resulting candidate, run
`cargo test -p copperpour-tools-pcb --features native-bridge --locked --lib native_profile_circle_manifest_apply_with_native_drc -- --ignored --nocapture`.
This does not claim a real GUI IPC transaction; native bridge/UI observations
on other platforms remain separate evidence. Fixture provenance is recorded
beside the board.
