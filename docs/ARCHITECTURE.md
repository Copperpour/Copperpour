# Architecture

See [DEV.md](../DEV.md) for implementation details and build requirements.

## Static Boundaries

### Server process: `crates/copperpour`

`crates/copperpour/src/main.rs` classifies help, version, installer, transaction,
and server invocations before any server-side writes occur. It loads
`Config`, initializes tracing on stderr, constructs `McpHandler`, and selects
stdio, HTTP, or both transports.

`crates/copperpour/src/config.rs` owns TOML/JSON discovery and the environment
fallback for `KICAD_API_SOCKET`. The transport implementations live in
`crates/copperpour/src/transport/stdio.rs` and `http.rs`. Client guidance
installation is owned by `crates/copperpour/src/install.rs`; schematic transaction
inspection and recovery commands are owned by `transaction_cli.rs`.

`crates/copperpour/src/ffi.rs` is the C ABI that runs the server inside another
process. `crates/copperpour-plugin` links it as the `copperpour_plugin` shared
library, so building or testing the server does not link that library.

### MCP and domain logic: `crates/copperpour-tool-api` and `crates/copperpour-core`

`crates/copperpour-tool-api/src/mcp/handler.rs` holds the generic MCP dispatch
kernel (method dispatch, input schema validation, error envelopes, tool-list
notifications, and call recording through `observability.rs`).
`crates/copperpour-core/src/mcp/handler.rs` supplies the full toolset registry,
guidance, runtime diagnostics, and issue reporting. A tool crate can supply
its own tool list and run served tests through the same dispatcher.

`crates/copperpour-core/src/router/registry.rs` declares toolsets and resolves each
toolset to its definitions. `crates/copperpour-tool-api/src/router/mod.rs` tracks
loaded definitions, and `router/meta_tools.rs` implements the always-visible
discovery, loading, and observability tools. `runtime_info.rs` supplies the
read-only serving-build, installation, KiCad, and IPC evidence returned by
`get_installation_info`.

`crates/copperpour-tool-api/src/tools/mod.rs` owns the shared `ToolDef`,
`ToolContext`, `ServerConfig`, and argument, path, and library helpers. These
types have no type parameter, so each tool crate compiles its own handlers once.
A host adds its database reader, parts catalog and reporting hook through
`ToolCatalogue::services`; core does so in `router/registry.rs`. The workspace-private
crates under `crates/` compile the handlers by area:

- `copperpour-tools-library` owns symbol, footprint and 3D model tools.
- `copperpour-routing` owns route planning and external router integration.
- `copperpour-tools-schematic` owns schematic editing, analysis and export.
- `copperpour-tools-pcb` owns board editing, placement, routing tools,
  verification and board export.
- `copperpour-tools-fab` owns manufacturing, cost estimates and the parts catalog.
- `copperpour-tools-design` combines these areas for projects, templates, design
  review, editor navigation, configuration and integrations. Core registers its
  `update_pcb_from_schematic` alongside the other `sch_export` tools.

Tool handlers in `src/tools` delegate vendor and external program logic to
domain modules.

- `copperpour-routing/src/autorouting/freerouting`: Freerouting discovery, the
  Java checks and the headless routing session, for the `autorouting` toolset's
  `check_freerouting` and `route_specctra_dsn`.
- `copperpour-routing/src/routed_board.rs`: what a board file routed elsewhere adds
  to the board KiCad holds, for `plan_routed_board_import`. The handler lives beside
  `apply_copper`, whose checks and kept plans it uses.
- `copperpour-tools-fab/src/fab`: each fab house as a `FabProfile`, with its
  design-rule limits, price model and assembly format. `fab/jlcpcb` holds
  JLCPCB's assembly output (the CPL from native pad midpoints, its rotation
  corrections, and the BOM and CPL designator checks) and its catalog part
  pricing. The `manufacturing` handlers read the profile instead of naming a fab
  house.
- `copperpour-tools-fab/src/sourcing/catalog` builds the local JLCPCB
  parts database from the feed and queries it. In `copperpour-tools-design`,
  `sourcing/lcsc_api` and
  `sourcing/easyeda` reach the LCSC product API and the EasyEDA component API.
  `LcscCatalog` is the one way a tool reads the local catalog, so every tool
  finds it in the same place and reports a missing or unreadable one alike.

`sourcing/catalog`, `sourcing/lcsc_api` and `sourcing/easyeda` need the
`jlcpcb` Cargo feature, and `autorouting/freerouting` needs `freerouting`.
`native_specctra_bridge.rs` reaches the KiCad plugin only with `native-bridge`,
and reading SQLite database libraries (`.kicad_dbl`) needs `dblib`.
All four features are on by default. `fab` and `sourcing`'s
`LcscCatalog` are in every build: fabrication and assembly output need no
network. See [Build Features](../DEV.md#build-features).

### KiCad data layers

`crates/copperpour-sexp` owns low-level KiCad S-expression parsing, edits, geometry,
layer/net primitives, atomic replacement, reversible commands, and multi-file
transaction journals. It does not require a live KiCad process.

`crates/copperpour-schematic-editor` owns the typed schematic model, library symbol
resolution, and parse-mutate-serialize workflows for symbols, wires, labels,
sheets, and related schematic concepts.

`crates/copperpour-ipc` owns the KiCad IPC client, generated protobuf types, NNG
request/reply transport, typed board operations, and the distinction among an
unreachable transport, a requested board positively absent from KiCad's complete
open-document set, an ambiguous document set, and a request KiCad rejected.
Policy for when to use IPC belongs in the calling tool handler.

### Shared viewer engine

`crates/copperpour-viewer` owns sheet discovery, snapshot SVG rendering of sheets and of
a board's layers, incremental cache selection and event-batching helpers. It is a
workspace member with no Tauri or GUI dependency. Its `browser` module adds a root-bound
loopback HTTP/SSE service with owned watcher/render tasks. Browser frontend assets
are embedded from `crates/copperpour-viewer/frontend`.
The MCP launch tool uses the browser service. A `ToolContext` registry serializes
starts and reuses an instance per canonical root and board; dropping the context signals
shutdown of its viewers. Browser-launch status describes the OS opener separately
from successful service startup.

### Non-workspace and non-Rust boundaries

`plugin` is the thin Python KiCad integration layer. `packaging` contains the
PCM build scripts, metadata, schema, and package validation. Bundled AI guidance under `crates/copperpour/assets/skills` and
`assets/agents` is user-facing workflow behavior and must track the tools it
names.

### Specctra snapshot and writer boundaries

`specctra::RoutingSnapshot` owns the validated live-board model and manifest
inputs. Rust DSN generation and native DSN adoption consume that same model.
Native correlation uses the shared snapshot directly via `RoutingSnapshot::identity`.
`specctra::prepare_export` captures the import-owned board model without invoking
the Rust DSN writer; `export_rust` owns Edge.Cuts outline geometry and flattening
checks; and `adopt_native` preserves the actual native DSN and rewrites only its
reverse-manifest identifiers and outline label after validation.
`handle_export_specctra_dsn` keeps one stable IPC snapshot and rules capture while
rechecking the live board revision after receiving a native DSN. Source stability,
identity correlation and strict SES import remain shared. The optional native bridge
is KiCad-10-only; see [selection and safety checks](KICAD_INTEGRATION.md).

## Server Startup

```text
crates/copperpour/src/main.rs
  -> classify invocation
  -> Config::load or Config::load_from
  -> McpHandler::new
  -> ToolRouter with starter toolsets (or every toolset when configured)
  -> stdio and/or HTTP transport
```

`McpHandler::new` in `mcp/handler.rs` uses the `STARTER_KIT` declared by
`router/registry.rs` unless `eager_toolsets` requests a complete initial list
(`2025-06-18` only). The latter exists for clients that do not refresh after
`notifications/tools/list_changed`; the configuration contract is documented
beside the fields in `crates/copperpour/src/config.rs`. At `initialize`, a
client named in `CLIENTS_THAT_CACHE_TOOL_LIST` gets every toolset loaded too
(`2025-06-18` only). For MCP `2026-07-28` requests, `router/startup.rs` builds
a fixed startup catalogue with every tool by default, or `STARTER_KIT` plus
`startup_tools` when `startup_tools` is set. Which clients refresh is recorded
in [TROUBLESHOOTING.md](TROUBLESHOOTING.md#which-clients-see-a-loaded-toolset).

## Server guidance

`copperpour-core::guidance` owns one embedded catalog consumed by both MCP
endpoints and the standalone skill installer. `initialize` always combines short
operating rules with the optional drift notice. The always-visible `get_guidance`
meta-tool lists bundle paths or reads one exact path, with Markdown links resolving
within the skill's resource directory. Together with `resources/list` and
`resources/read`, it exposes the same immutable skill and reference bytes.
Resource identities use `copperpour://guidance/` and match exactly against the
catalog, with no filesystem reads or URL normalization; the static catalog
advertises `resources: {}` and returns JSON-RPC `-32002` for unknown resources and
`-32602` for malformed requests or continuation cursors. Resources are static for a
running build; upgrades require reconnecting to the new server. Client-side adoption
of guidance is separate from successful delivery.

On MCP `2026-07-28`, `server/discover` also declares the `io.modelcontextprotocol/skills`
extension in `capabilities.extensions` with no optional features. `skills/list` returns
the six bundled skills with each skill's `SKILL.md` `uri`, `frontmatter`, and `resources`
entries (`uri`, `sha256:` `digest`, and byte `size` for the bytes `resources/read`
serves), and `skills/get` returns one entry for a skill's `SKILL.md` `uri`. An unknown or
non-`SKILL.md` `skills/get` URI or a `skills/list` continuation cursor returns JSON-RPC
`-32602`, while `2025-06-18` does not declare the extension and answers both
methods with `-32601`.

## Listing, Loading, And Calling Tools

```text
tools/list
  -> McpHandler::dispatch
  -> meta_tools::meta_tool_descriptions
  -> ToolRouter::active_tools

tools/call load_toolset
  -> router/meta_tools.rs
  -> ToolRouter::load
  -> notifications/tools/list_changed

tools/call domain_tool
  -> McpHandler::execute_tool
  -> meta-tool or loaded domain definition
  -> schema validation
  -> handler
  -> CallToolResult and observability record
```

`load_toolset` accepts one name or an array of names in
`router/meta_tools.rs`. If an unloaded tool is called, `mcp/handler.rs` either
auto-loads its owner when configured or returns a structured
`toolset_not_loaded` error. Stdio delivers list-change notifications through
`transport/stdio.rs`; HTTP delivers them through the SSE path in
`transport/http.rs`. MCP `2026-07-28` requests bypass session toolsets and are
dispatched statelessly by `mcp/handler/modern.rs` against the fixed startup
catalogue, using `find_tools` and `call_tool` instead of `load_toolset` (see
[MCP `2026-07-28`](TOOL_SYSTEM.md#mcp-2026-07-28)).

## Schematic File Mutation

Schematic handlers in `tools/sch_*.rs` read a saved schematic, mutate it through
`copperpour-schematic-editor` or `copperpour-sexp`, and commit with revision-aware
atomic replacement. If the source changes after it is read, the writer must
return a conflict instead of overwriting it.

Multi-file schematic changes use the write-ahead journal in
`copperpour-sexp/src/transaction.rs`. The `copperpour transaction` commands in
`crates/copperpour/src/transaction_cli.rs` inspect, recover, or explicitly abandon
those journals.

## Board Mutation And Write Gates

Board writes use three distinct patterns:

1. Live IPC handlers call `KiCadIpcClient::ensure_board_is_active` in
   `copperpour-ipc/src/client/documents.rs` before changing the editor document.
2. Hybrid handlers use `attempt_ipc_write` in
   `copperpour-tools-pcb/src/tools/pcb_board/write_gate.rs`. File fallback is
   allowed only when the
   transport is unreachable or the requested board is positively absent from a
   complete, trustworthy set of open PCB document identities. Ambiguous document
   identities and reached-and-rejected requests fail closed. A board observed
   live earlier in the server process also remains protected if it disappears.
3. File-only board handlers call `refuse_if_board_open_in_kicad` in
   `crates/copperpour-tools-pcb/src/tools/pcb_board/write_gate.rs` so KiCad cannot
   later overwrite an invisible file edit.

Closed-board move, rotate, and flip behavior is implemented in
`crates/copperpour-tools-pcb/src/tools/pcb_components/closed_board.rs`. These paths
preserve rigid-body footprint geometry and refuse inputs whose geometry cannot be
transformed safely.

`update_pcb_from_schematic` is a special live-only path in
`crates/copperpour-tools-design/src/tools/pcb_sync.rs`.
It exports the saved schematic hierarchy through the CLI wrapper, creates a dry
run plan, requires that plan's revision for apply, performs one IPC commit, and
reads the result back, including the footprint child types.

## Checks, Exports, And Verdicts

`crates/copperpour-tool-api/src/tools/cli.rs` is the subprocess wrapper for KiCad CLI
checks and exports. Domain-facing handlers in `verification.rs`,
`pcb_export.rs`, `sch_export.rs`, `manufacturing.rs`, and `design_review.rs`
interpret those results.

Positive review and manufacturing verdicts are evidence-gated. In particular,
the DRC model in `crates/copperpour-tool-api/src/tools/cli.rs` preserves KiCad's design-rule,
unconnected-item, and schematic-parity categories; `design_review.rs` and
`manufacturing.rs` treat unavailable evidence as incomplete rather than clean.
