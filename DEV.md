# Developer Guide — Copperpour

Start with the [developer overview](docs/DEVELOPER_OVERVIEW.md).
For tool changes, use [Developing Tools](docs/DEVELOPING_TOOLS.md),
[Tool System](docs/TOOL_SYSTEM.md), the
[reliability contract](docs/RELIABILITY_CONTRACT.md), and the
[naming conventions](docs/NAMING_CONVENTIONS.md).

## Quick Start

See [build requirements](#build-requirements) for Rust and Protobuf setup.

```bash
cargo check --workspace --locked
cargo test --workspace --locked --lib --tests
cargo test --locked -p copperpour-tool-api -p copperpour-tools-library -p copperpour-routing -p copperpour-tools-schematic -p copperpour-tools-pcb -p copperpour-tools-fab -p copperpour-tools-design -p copperpour-core -p copperpour --no-default-features --lib --tests
cargo build --release --locked -p copperpour
```

### Nix

On Linux, use `nix build .#copperpour`, `nix run .#copperpour`, or `nix develop`.
Review `cargoBuildFlags` and `preCheck` in `flake.nix` when changing workspace
dependencies, the server binary, or test environment variables. Keep
`dontCargoUseSystemLibs` so the build uses vendored AWS-LC and SQLite.

## Architecture

See [Architecture](docs/ARCHITECTURE.md) for crate ownership and runtime flows.
These modules are common entry points for implementation changes.

| Module | Ownership |
|---|---|
| `copperpour-tool-api/src/tools/board_source.rs` and `live_board.rs` | Live and saved board provenance and editor authority |
| `copperpour-tool-api/src/tools/cli.rs` | KiCad CLI checks and exports |
| `copperpour-tools-schematic/src/tools/sch_connectivity.rs` | Schematic net identity |
| `copperpour-tools-design/src/tools/pcb_sync.rs` and `copperpour-tools-pcb/src/tools/pcb_footprint_update.rs` | Pure plans and one-commit IPC apply |
| `copperpour-sexp/src/geometry.rs` | Canonical schematic pin geometry |
| `copperpour-sexp/src/writer.rs` and `transaction.rs` | Revision-checked writes and multi-file journals |
| `copperpour-schematic-editor/src/sexp` | Indent-preserving schematic serialization |
| `copperpour-ipc/src/builders.rs` and `transform.rs` | Protobuf builders, mm-to-nm conversion, and footprint children in absolute board coordinates (on KiCad 11, zone outlines in the footprint's frame) |

## KiCad integration

### IPC API (PCB editor, real time)

NNG over IPC sockets (Windows named pipes), protobuf3 `ApiRequest`/`ApiResponse`.
Socket path from `KICAD_API_SOCKET` (set by KiCad for plugins). Full CRUD on board items,
layers and design rules. On KiCad 10, schematic-editor IPC is export-only (SVG, PDF, BOM,
netlist), with no item CRUD. Copperpour edits schematic items in the file on every
version.

KiCad tracks at most one open commit per IPC client name and every client in a server
process shares `copperpour-<pid>`, so `client/gate.rs` serializes commit windows
(`run_commit*`) per normalized endpoint URL from pre-commit snapshot or `BeginCommit`
through publish, drop, or late-reply recovery. Distinct endpoints do not block each other.
This gate coordinates one Copperpour server process only; separate processes and manual
KiCad edits remain external and are caught by per-tool revision checks where supported.

`crates/copperpour-ipc/proto/` vendors the protocol, and `proto-manifest.toml` beside it
names the KiCad release. `cargo xtask kicad-drift <kicad-checkout> <tag>` lists what
another release changes in it, and which API commands, `kicad-cli` commands and options,
file format versions, design rule keywords, and DRC and ERC checks are new or gone.
`cargo xtask kicad-matrix` prints a table of KiCad's API commands and what of Copperpour
sends each. One it doesn't send has its outcome in `kicad-outcomes.toml`, beside the
manifest. `cargo xtask kicad-sync <kicad-checkout> <tag>` replaces the vendored protocol
with another release's and rewrites the manifest, for review: `build.rs`, the code and
the supported versions are changed by hand.

### S-expression file editing (schematic, offline)

- Direct `.kicad_sch` read/write; symbols embedded from KiCad's stock libraries, power
  symbols from `power`, each a `.kicad_symdir` folder or a single `.kicad_sym` file.
- Existing-file edits are revision-checked atomic replacements: read exact source, take a
  cooperative lock, stage and sync a unique sibling scratch file, then recheck target type
  and exact bytes before rename. Unlocked writers can still save between check and rename.
- Locks live in `COPPERPOUR_STATE_DIR/locks` (absolute override) or platform local-data
  `copperpour/locks`. Reads never create files in the project. Lock files are never
  removed; [clearing them](docs/TROUBLESHOOTING.md#the-lock-directory-keeps-growing) needs
  every Copperpour process stopped. `.cargo/config.toml` points `cargo test` and
  `cargo run` at `target/copperpour-state` instead, unless `COPPERPOUR_STATE_DIR` is set.
  A server started with `cargo run` therefore shares no locks, pending reports or call
  log with an installed one; export the same `COPPERPOUR_STATE_DIR` for both if they
  edit the same files.
- Writes refuse while KiCad's `~<name>.kicad_sch.lck` exists (user/host only, so
  staleness is unprovable; valid, foreign, empty, and malformed locks fail closed).
  Checked before journal creation and again at the final write.
- The same check asks the reachable KiCad which sheets it holds, since KiCad 11's
  `kicad-cli api-server` takes no such lock. The first schematic write of a tool call asks
  (`tools/open_schematics.rs`), and the answer holds for the rest of it. A handler that
  writes a schematic on a blocking thread uses `open_schematics::spawn_blocking_write`;
  after a plain `spawn_blocking`, KiCad is not asked.
- Multi-file changes use project-local `.copperpour-transaction-*.json` write-ahead
  journals holding full before/after images (mode `0600` on Unix; keep the project dir
  private elsewhere). `FileTransition::guard` locks and checks a dependency without
  rewriting it; equal before/after images let recovery detect divergence and stop. Resolve
  a pending journal before replanning a guarded commit. `FileTransition::guard_absent`
  checks absence without a placeholder and uses journal version 2 (others use version 1);
  recover pending version 2 journals with a supporting release before downgrading.
- Apply and recovery recheck each target against its before image after staging and before
  rename, leaving targets untouched and retaining the journal on mismatch without rolling
  back earlier replacements. Cooperative locks coordinate Copperpour writers only; outside
  writers can still save between the final check and rename or between readback and
  journal removal.
- New design files and exports use `0666 & ~umask` on Unix; replacements preserve the
  destination's mode.
- `copperpour_schematic_editor::Schematic` keeps creation separate from replacement:
  `save(new_path)` is create-only; `save(loaded_path)` and `overwrite()` replace only if
  the file matches the loaded source (reload and reapply on conflict). Intentional
  replacement uses revision-aware writer/command APIs — never delete the destination or
  weaken `save()`.
- Journals: `copperpour transaction status | recover`, and force-gated `copperpour
  transaction abandon` ([Troubleshooting](docs/TROUBLESHOOTING.md#transaction-recovery-is-blocked-by-divergent-content)).

### Board reads, CLI, and plugin

- **Board reads and write gates:** `board_source = auto | live | saved` (default `auto`),
  `sources`/`source_evidence` provenance, and write gates live in
  `crates/copperpour-tool-api/src/tools/{board_source.rs,live_board.rs}` and
  `crates/copperpour-tools-pcb/src/tools/pcb_board/write_gate.rs`. See
  [KiCad integration](docs/KICAD_INTEGRATION.md#board-state-source-contract).
- **`kicad-cli`:** `crates/copperpour-tool-api/src/tools/cli.rs` runs ERC, DRC,
  rendering, and supported exports. Schematic annotation runs in Rust; PCB sync and
  Specctra exchange use the PCB editor path (see
  [Specctra boundaries](docs/ARCHITECTURE.md#specctra-snapshot-and-writer-boundaries)).
- **Plugin:** Installed via PCM zip to
  `C:\Users\<YOU>\Documents\KiCad\10.0\3rdparty\plugins\com_github_copperpour_copperpour\`
  (`11.0` on KiCad 11);
  ships `plugin.json` (IPC action running `copperpour settings`) and `__init__.py`
  (`native_bridge.py` startup). `native_bridge.py` is a KiCad-10-only opt-in Specctra
  export bridge (`prefer`/`require`; Rust exporter stays default; the plugin owns and
  deletes the temp artifact and callers cannot choose its path) — do not grow it into a
  general Python RPC surface or KiCad 11 architecture.

## Structured Errors

Failures are typed by `ToolErrorKind` (`crates/copperpour-tool-api/src/mcp/error.rs`). MCP's
`CallToolResult` has no top-level `data`, so the error rides in the text content as JSON,
with `is_error: true`:

```json
{
  "message": "Tool 'place_component' is in toolset 'pcb_components' — call load_toolset('pcb_components') first, then retry.",
  "error": { "kind": "toolset_not_loaded", "toolset": "pcb_components", "tool": "place_component" }
}
```

Plain clients show `message`, structured ones match `kind`; the observer's `error_kind`
column comes from `extract_error_kind()`, so JSONL logs share the vocabulary.

A result whose only block is a JSON object, such as this one, is also served as
`structuredContent` (`CallToolResult::into_response`).

| `kind` | When |
|--------|------|
| `toolset_not_loaded` | Tool exists but its toolset isn't loaded |
| `unknown_tool` | No toolset has that tool |
| `tool_not_permitted` | `call_tool` may not run the target — carries `tool`, `reason` (`writes_not_enabled`, `never_through_call_tool`, `legacy_protocol_only`); nothing of the target ran, and it stays callable under its own name when listed (after `load_toolset` on `2025-06-18`, or in the startup list on `2026-07-28`; otherwise only the operator can enable it, and `legacy_protocol_only` targets are unavailable on `2026-07-28`) |
| `invalid_argument` | Required argument missing/malformed |
| `file_not_found` | Referenced file or project-discovery directory missing or unreadable |
| `conflict` | File changed, a write would replace existing paths, schematic project ownership is not provably unique, or Copperpour's document lock directory cannot be prepared (a file where the `locks` directory belongs, or an uncreatable state root) — carries the paths; ownership conflicts include the schematic dir and all candidate roots. For the lock-directory case `paths` names that directory: fix it or `COPPERPOUR_STATE_DIR`, then retry (reloading the document does not help) |
| `wrong_document` | Requested PCB is not among KiCad's positively identified open documents — carries `requested`, `open_documents`; path-bearing IPC never substitutes another board |
| `ambiguous_target` | Several observed UUIDs, reference/units, fields, instances or PCB identities match, or instance records conflict across projects, units or hierarchy paths — carries `target`, stable `candidates`; the caller must choose |
| `stale_target` | A bound PCB is no longer uniquely open, saved instance metadata disagrees with the proven hierarchy, or prospective state lacks the expected document, UUID/reference, unit, library, hierarchy, position, rotation or property — carries `target`, `reason`; refused before writing |
| `plan_blocked` | The requested operation was not applied — carries `operation`, `reasons`. Covers a refusal before writing and an apply whose requested changes were rolled back: when a file move fails, `rename_project` moves the earlier files back and returns `plan_blocked`, or `mutation_outcome_uncertain` if moving them back fails |
| `mutation_outcome_uncertain` | Edit committed, or a remote upload was or may have been sent, but readback or the answer could not prove it — carries `operation`, `path`, `reason`; reload and inspect the file, live board or remote target before retrying |
| `ambiguous_open_board` | KiCad's open-document list is not a complete set of comparable board identities — carries `path`; neither live nor file path may run |
| `invalid_configuration` | `config.json` or `.copperpour/project.json` exists but is unusable — carries `path`, `reason` (`malformed_json:` / `unreadable:`); defaults are never substituted, since the next save would overwrite the user's settings |
| `malformed_file` | Referenced KiCad file exists and was read, but its structure is malformed so the operation refused to mutate it — carries `path`, `reason` |
| `handler_error` | Catch-all for unclassified handler failures |

Use the [failure classification and reporting contract](docs/RELIABILITY_CONTRACT.md#failure-classification-and-reporting)
when adding or changing a failure path.

In a handler:

```rust
if !path.exists() {
    return Ok(CallToolResult::error_kind(
        ToolErrorKind::file_not_found(&path),
        format!("Project file not found: {}", path.display()),
    ));
}
```

New kind: add the variant in `mcp/error.rs` and its `short_code()` arm;
`short_code_matches_serialized_kind_field` fails if they drift.

Dispatch enforces Draft 2020-12 schemas, and handlers also use checked readers from
`crates/copperpour-tool-api/src/tools/mod.rs` (see
[argument contracts](docs/TOOL_SYSTEM.md#argument-contracts)). `get_path` returns
`MissingArgument` for dispatch downcast; return specific typed errors for known refusals,
reserve `handler_error` for unclassified failures, preserve typed partial/uncertain
outcomes, classify by typed marker (e.g. `copperpour_ipc::TransportUnreachable`), and
use `project.rs::handle_get_project_info` as a structured-error example.

### Unrepresentable layers crash KiCad

Use `builders::try_layer_from_name` on writes. Unknown layers map to
`BL_UNDEFINED` in the infallible reader, which can crash the editor and lose
unsaved work if sent over IPC. `client/footprint_read.rs::build_footprint_item`
validates footprint, pad and graphic layers and expands KiCad's `*.Cu`, `*.Mask`
and `*.Paste` wildcards. Read paths that use the infallible mapper must filter
`BL_UNDEFINED`.

## Observability

`McpHandler::execute_tool` wraps every `tools/call` with:

- a ring buffer of the last 100 `CallRecord`s (`get_recent_calls`);
- per-tool counters: totals, errors, duration, last status/error (`server_stats`);
- a JSONL line per call in `COPPERPOUR_STATE_DIR/logs/calls.jsonl` when
  `COPPERPOUR_STATE_DIR` is set to an absolute path; unset or empty uses
  `<copperpour dir>/logs/calls.jsonl` — Windows `%APPDATA%\copperpour`, macOS
  `~/Library/Application Support/copperpour`, Linux `~/.copperpour`; a relative
  value disables the file log with a startup warning. A write that would exceed
  10 MiB rotates `calls.jsonl` to `calls.jsonl.1` (keeping at most one backup);
- `tracing` events `tool_call_start`/`tool_call_end` with `call_id`, `tool`, `toolset`,
  `status`, `dur_ms`.

`CallRecord`: `call_id`, `ts` (unix ms), `tool`, `toolset` (`None` for meta-tools),
`dur_ms`, `status` (`ok`/`error`/`not_found`), `error_kind`, `args_bytes`,
`result_bytes`. Real server entry points (`main.rs` and `ffi.rs`) pass the resolved
call-log path via `McpHandler::new_with_calls_log`; `McpHandler::new` and
`ToolContext::new(...)` stay in-memory only so tests never append to the user's call
log. JSONL IO failures never fail a call (`tracing::warn!`, dropped). Source:
`crates/copperpour-tool-api/src/observability.rs`.

## Build Requirements

- Rust pinned by [`rust-toolchain.toml`](rust-toolchain.toml).
  The pinned version IS the MSRV: bump it deliberately, in its own commit, after the full
  local gate passes on it.
- `protoc`, from `PROTOC` or PATH
  ([releases](https://github.com/protocolbuffers/protobuf/releases)). Well-known-type
  includes (`google/protobuf/any.proto`) come from `<protoc>/../../include` after
  resolving the binary, which fits both `bin/protoc` beside `include/` and
  `/usr/bin/protoc` → `/usr/include`. Set `PROTOC_INCLUDE` when they live apart —
  notably Chocolatey and scoop shims. Debian/Ubuntu need `protobuf-compiler` **and**
  `libprotobuf-dev`, Fedora `protobuf-compiler` and `protobuf-devel`; otherwise the build
  fails with `google/protobuf/any.proto: File not found`.

## Build Features

`copperpour-core` has a feature for each integration that reaches the network or
an outside program, and `copperpour` forwards them. All are on by default,
and release, PCM and Nix builds use the defaults:

| Feature | Adds | Dependencies |
| --- | --- | --- |
| `jlcpcb` | JLCPCB parts catalog, its download, LCSC and EasyEDA lookups, the order upload | `rusqlite`, `reqwest`, `zip` |
| `freerouting` | Freerouting discovery and headless routing (a Java subprocess) | `zip` (JAR manifest checks) |
| `native-bridge` | KiCad plugin's Specctra export bridge (HTTP to localhost) | `reqwest` |
| `update-check` | On-demand GitHub release check in Settings and `status --check-update`; in `copperpour` only | `reqwest`, `semver` |
| `dblib` | Read-only SQLite database libraries (`.kicad_dbl`) in `search_symbols`, `get_symbol_info`, and schematic placement/update tools | `rusqlite` |

Cargo features only add code, so the offline build is `--no-default-features`, not
a feature of its own. CI's `offline` job builds, lints and tests it, fails if its
dependency tree has an HTTP client, SQLite or `zip`, or its binaries name an LCSC,
JLCPCB, EasyEDA or GitHub API host, and checks each feature alone. `xtask` keeps the default
features: the documented tool counts are for the default build, and the tests that
check prose against the registry are ignored in other builds.

A tool of a missing feature isn't registered, so a call to it is `unknown_tool`, and
a toolset left with no tools isn't listed. `sourcing::LcscCatalog` stays in every
build: without `jlcpcb` it reports every catalog as missing from the build, so
placement and `estimate_cost` work unchanged. Without `dblib`, database libraries are
refused with a message saying the build lacks the feature.

## Test Suite

Run workspace unit and integration tests with
`PROTOC=<path> cargo test --workspace --lib --tests`. See the
[coverage map](docs/TESTING_AND_RELEASE.md#coverage-map) for per-crate scope and
[the viewer README](crates/copperpour-viewer/README.md) for `copperpour-viewer` and
`examples/browser_viewer.rs` details.

## Current Stats

- **33 toolsets, 333 tools** + 12 meta-tools (6 routing + 2 observability + 1 guidance + 1 runtime
  diagnostic + 2 issue reporting — see `tool-directory.md`). The standalone Unix executable adds
  `reload_server` over stdio only — not embedded, HTTP, mixed transport or Windows.
- Baseline `tools/list`: 26 tools / ~4,600 tokens (~18 KB). Full catalogue: 345 tools (333 registered + 12 meta) / ~134,000 tokens (~534 KB).
