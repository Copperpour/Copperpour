# Developer Overview

Copperpour is a Rust MCP server with KiCad integration and packaging support. An
MCP client talks to the `copperpour` binary, which exposes a small starter surface,
loads domain toolsets on demand, and routes each call to a file, IPC, or
`kicad-cli` backend.

## Main Components

| Component | Source | Responsibility |
|---|---|---|
| Server binary | `crates/copperpour` | CLI classification, configuration, installer/status commands, MCP transports, and the embedded server's C ABI |
| Plugin library | `crates/copperpour-plugin` | Links that C ABI as the `copperpour_plugin` shared library |
| Core tool server | `crates/copperpour-core` | Public Rust entry points, registry, meta-tools, guidance and issue reporting |
| Shared tool API | `crates/copperpour-tool-api` | MCP dispatch, routing, observability and shared tool types |
| Domain tools | `crates/copperpour-tools-*`, `crates/copperpour-routing` | [Handlers by area](ARCHITECTURE.md#static-boundaries) |
| S-expression engine | `crates/copperpour-sexp` | KiCad file parsing/writing, atomic edits, reversible commands, and transaction journals |
| Typed schematic editor | `crates/copperpour-schematic-editor` | Higher-level schematic parse, mutation, library resolution, and serialization |
| KiCad IPC client | `crates/copperpour-ipc` | Typed KiCad IPC messages, NNG transport, board targeting, and failure classification |
| Viewer engine | `crates/copperpour-viewer` | Viewer engine, root-bound loopback browser service and embedded frontend assets |
| KiCad launcher plugin | `plugin` | Python ActionPlugin and settings UI for the packaged server |
| Packaging | `packaging` | KiCad PCM metadata, package assembly, and package validation |

## Runtime Shape

The main ownership flow is:

```text
MCP client
  -> transport in crates/copperpour/src/transport
  -> McpHandler in crates/copperpour-core/src/mcp/handler.rs
  -> shared dispatcher and router in crates/copperpour-tool-api/src
  -> handler in the registered domain crate
  -> one of:
       schematic model or S-expression file edit
       KiCad IPC request
       guarded closed-board file edit
       kicad-cli check or export
       external data/integration operation
```

The backend is selected per operation, not merely by file type. The write-path
decision and its safety gates are described in
[`KICAD_INTEGRATION.md`](KICAD_INTEGRATION.md) and implemented principally in
`tools/pcb_board/` and `tools/pcb_components.rs` under `crates/copperpour-tools-pcb/src/`,
`crates/copperpour-tools-design/src/tools/pcb_sync.rs`, and
`copperpour-ipc/src/client.rs` with its `client/` submodules.

## Reading Order

1. [Architecture](ARCHITECTURE.md) covers static ownership and the dynamic
   startup, routing, mutation, and recovery flows.
2. [Tool system](TOOL_SYSTEM.md) covers definitions, toolsets, dispatch,
   argument contracts, response evidence, and structured errors.
3. [Developing tools](DEVELOPING_TOOLS.md) is the implementation checklist for
   adding or changing a tool safely.
4. [KiCad integration](KICAD_INTEGRATION.md) explains the file, IPC, and CLI
   paths and the gates between them.
5. [Testing and release](TESTING_AND_RELEASE.md) maps changes to tests, CI, live
   KiCad validation, documentation, and packaging.

The MCP browser viewer registry lives on `ToolContext` and reuses services by canonical
root schematic and board. `open_schematic_viewer` returns a private URL plus separate
OS-opener status; `open_browser: false` supports headless use. See the
[viewer README](../crates/copperpour-viewer/README.md).

Server guidance lives in `copperpour-core::guidance`: short `initialize` rules and
one shared embedded catalog for resources, `get_guidance`, and the native skill
installer. See [server guidance](ARCHITECTURE.md#server-guidance). Native skill
installation stays optional; the running server’s guidance is independent of
local file drift.
