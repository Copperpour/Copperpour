# KiCad Integration

Copperpour uses direct KiCad file editing, KiCad IPC, and `kicad-cli`. The correct
path depends on the operation and whether KiCad currently owns the document.

## Supported KiCad versions

Copperpour supports KiCad 10 and, from 0.22.0, KiCad 11. KiCad 11.0.0 is not released
yet. Support is tested by hand against `11.0.0-rc1` on Linux, and CI runs KiCad 10 only.

These features depend on the version:

| Feature | KiCad 10 | KiCad 11 |
|---|---|---|
| [Live schematic navigation](TROUBLESHOOTING.md#live-schematic-navigation-on-kicad-10-schematic_editor_document_identity) | Not available | Available |
| Paper size of an open board in `get_board_info` | Read from the saved file | Read from the editor |
| Layer colors in `get_board_stackup` | Not reported | Reported |
| KiCad's own Specctra export (opt-in with `native_bridge_mode`) | Through the plugin's native bridge | Over IPC, with no plugin or setting |
| Plots and renders of a child sheet | Plotted directly | Plotted from the project root |
| BOM and netlist export from a child sheet | Exported | Refused, naming the project root to use |
| Merge and split check of `rename_schematic_net_label` | KiCad 10's net joins | KiCad 11's net joins |
| `add_drc_exclusion` and `remove_drc_exclusion` | Refused | Available for a board saved by KiCad 11 |
| `live_board` of `run_drc` and `get_drc_violations`: DRC of the open board, unsaved | Refused (`unsupported_capability`) | Available |
| `live_schematic` of `run_erc`: ERC of the open schematic, unsaved | Refused (`unsupported_capability`) | Available |
| `live_schematic` of `get_net_connections`, `get_pin_connections`, `get_pin_net_name`, `get_component_nets`, and `get_net_components` (`scope: "project"`): netlist of the open schematic, unsaved | Refused (`unsupported_capability`) | Available |
| `get_gerber_info`, `compare_gerbers`, and `render_gerber_png` | Refused (`unsupported_capability`) | Available (`--strict`; `compare_gerbers` uses `--no-align` by default) |
| File comparison (`compare_kicad_files`) | Refused (`unsupported_capability`) | Available |
| `import_design` | Boards only, without a project file | Boards and schematics, as one project |
| `downgrade_design`, a copy that KiCad 10 or 9 opens | Refused | Available |

The merge and split check follows the version that the server's
[`kicad_cli`](CONFIGURATION.md#set-executable-paths) reports, not the version that saved
the schematic. When `kicad_cli` is blank or reports no version, the check uses KiCad 10's
net joins.

Schematic items are edited in the saved file on both versions.

Known KiCad 11 problems have the
[`KiCad 11` label](https://github.com/Copperpour/Copperpour/issues?q=is%3Aissue%20state%3Aopen%20label%3A%22KiCad%2011%22).

### SWIG, the IPC API and `kicad-python`

KiCad 11 removes only the first of these:

- **SWIG bindings:** KiCad's older Python module, `pcbnew`. KiCad
  [deprecated it in 9.0 and removed it in 11](https://dev-docs.kicad.org/en/apis-and-binding/pcbnew/).
  Copperpour uses it on KiCad 10 alone, for the optional native Specctra bridge.
- **IPC API:** [KiCad's interface](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/)
  for controlling it from another program, in any language. Copperpour uses it
  [directly from Rust](#kicad-ipc).
- **`kicad-python`:** KiCad's
  [official Python library](https://gitlab.com/kicad/code/kicad-python) for the IPC API.
  Copperpour doesn't need it.

## Schematic File Editing

Schematic handlers under `crates/copperpour-tools-schematic/src/tools/sch_*.rs` operate on
saved `.kicad_sch` files through `copperpour-schematic-editor` and
`copperpour-sexp`. These paths work without a running KiCad process and preserve
the embedded library definitions, UUIDs, and instance information needed by
KiCad.

Existing-file writes use the atomic/conflict-aware machinery in
`copperpour-sexp/src/writer.rs`. Multi-file changes use
`copperpour-sexp/src/transaction.rs`; a source revision change must become a
conflict rather than an overwrite.

## KiCad IPC

`crates/copperpour-ipc` sends typed protobuf requests over NNG. The socket comes
from `ipc_address`, then `KICAD_API_SOCKET`, then discovery of KiCad's default
endpoint by `copperpour-ipc/src/socket.rs`; KiCad-provided credentials such as
`KICAD_API_TOKEN` are carried in the IPC client request metadata.

Discovery is per-platform because the endpoint is: a Unix socket is a
filesystem entry whose metadata is read and whose owner must be this user,
while NNG's `ipc://` on Windows is a named pipe with no filesystem presence, so
the candidate path is looked up in the pipe namespace instead. Neither branch
opens the endpoint — a stream connect that does not complete NNG's handshake
wedges KiCad's server for every client, and on Windows opening the pipe
would also consume a server instance. Liveness stays the job of the bounded
`Ping` in `client/transport.rs`.

The three board-write gates are:

- `KiCadIpcClient::ensure_board_is_active` in
  `copperpour-ipc/src/client/documents.rs` prevents a request naming one board
  from changing another open board.
- `attempt_ipc_write` in `copperpour-tools-pcb/src/tools/pcb_board/write_gate.rs`
  permits a file
  fallback only when IPC is unreachable. A response from KiCad, including a
  rejection, fails closed.
- `refuse_if_board_open_in_kicad` in the same module protects file-only tools
  from edits KiCad would discard on its next save.

Closed-board move, rotate, and flip in
`crates/copperpour-tools-pcb/src/tools/pcb_components/closed_board.rs`
are narrowly scoped exceptions with explicit geometry checks. They are not a
general license to edit a live board file.

`flip_component` on an *open* board no longer falls into that closed-board
exception: KiCad 10.0.6 added a native `FlipItems` IPC command, so
`handle_flip_component` drives it through `attempt_ipc_write` like the other
live-preferred-with-fallback tools, using the same `FlipItems`-transform KiCad's
own **F** key applies (including the footprint's 3D-model offset/rotation).
Older or unsupported KiCad answers `AS_UNHANDLED`, which is reported as a
structured `unsupported_capability` result rather than falling back to editing
the file — the file fallback only ever fires when no live KiCad holds the named
board at all. The closed-board file-fallback path is unchanged and keeps
refusing any footprint whose 3D model has a non-zero `offset.y`/`rotate.x`/
`rotate.y`, since reproducing KiCad's own 3D-model flip math for that path
remains out of scope. It mirrors inner copper through the board's
`(layers …)` table as KiCad's `FlipLayer` does, refuses per-layer padstacks, and
returns `plan_blocked` for an inner layer the board lacks.

### Editor observation

`copperpour-ipc::KiCadIpcClient::observe_editor_state` queries the running KiCad
version and schematic/PCB `GetOpenDocuments` surfaces on the configured
endpoint. `crates/copperpour-tools-design/src/tools/editor_navigation.rs`
exposes that typed observation through the provisional `editor_navigation` toolset
while its design is under review.

The observation preserves project and `DocumentSpecifier` sheet/board identity
and labels its evidence as live IPC. KiCad 10 has no stable typed query for the
foreground frame, active document, or active schematic sheet, so those fields
remain unavailable; Copperpour does not infer active state from open-document
order. The same capability record reports stable typed activation and reveal
as unsupported rather than routing callers through arbitrary `RunAction`
strings.

`KiCadIpcClient::observe_selection` accepts one exact editor/document identity
from that observation, matches it before issuing `GetSelection`, and repeats
the open-document read afterward because KiCad's `SelectionResponse` carries
no response header. Every returned item is dispatched by its full protobuf
type URL and must contain a non-empty KIID; an unknown or malformed selected
item fails the entire observation rather than being dropped. Every KiCad 11
schematic item with a KIID is decoded: symbols, pins, lines (wires, buses and
graphic lines), labels, sheets, sheet pins, junctions, no-connects, bus entries,
text, text boxes, tables, table cells, shapes, images, rule areas and groups. A
selected symbol, sheet or label field, or a selected ERC marker, stays
unsupported, because KiCad sends it without a KIID of its own.

Navigation target resolution keeps two evidence channels in the same result
without merging them. `GetOpenDocuments` proves that the exact requested live
project/document/sheet context is still addressable; the saved `.kicad_sch` or
`.kicad_pcb` structure proves object KIID and human-reference identity. Stable
KIID lookup is primary. A reference such as `C10` is accepted only when one
object matches in the exact document and sheet instance; duplicates return
structured candidates, and stale project ownership or symbol-instance paths
fail closed before any editor mutation.

Selection mutation uses KiCad's typed `ClearSelection`, `AddToSelection`, and
`RemoveFromSelection` commands only after every non-clear KIID resolves in the
explicit saved project/document/sheet. The transport response is not treated
as success: Copperpour performs a fresh exact-context `GetSelection`, compares the
entire observed set with the expected before/after transition, and returns a
structured `readback_mismatch` if KiCad did not make precisely that change.
When KiCad's answer to the command is lost, or the selection cannot be read
back, the result is `mutation_outcome_uncertain`: the change may have been made.
A clear does not need to decode the selection it replaces, because an empty
readback proves it; its `before` is then null.
Duplicate or empty KIID requests are rejected before IPC.

`resolve_cross_probe_target` maps an exact schematic symbol to its PCB
footprint, or the footprint back to the symbol, from KiCad's saved footprint
symbol-path linkage. It requires the explicit project, both saved documents,
the schematic hierarchy instance, and the source KIID; reference agreement is
checked as an additional consistency guard. Both requested editor documents
must also be proven open through typed `GetOpenDocuments` readback. Missing,
duplicate, malformed, or instance-inconsistent links return a structured
`unresolved_cross_probe_destination` instead of guessing. The operation is
resolve-only: it does not activate an editor or mutate selection, and pin/pad/
net expansion remains unsupported until one stable destination can be proven.

## Board-State Source Contract

Every registered MCP tool accepting `board` declares an executable, test-enforced
`BoardAccess` classification (`crates/copperpour-tool-api/src/tools/mod.rs`, checked by
`reliability_contract_board_access_inventory_is_complete` in
`crates/copperpour-core/src/core_contract_tests.rs`), and read-only board source
selection runs through one shared module,
`crates/copperpour-tool-api/src/tools/board_source.rs`.

### Eligible read-only tools (`board_source`)

`get_board_info`, `get_board_extents`, `get_layer_list`, `get_netclasses`,
`list_zones`, `score_placement`, `get_placement_overview`,
`list_footprint_courtyards`, `check_clearance`, `get_component_pads`, and
`get_pad_position` accept an optional `board_source` selector:

- `"auto"` (default): uses the exact requested board open in KiCad over IPC when
  available; falls back to the saved `.kicad_pcb` file only when no live board
  was positively identified and the board was not previously observed live during
  the current server session.
- `"live"`: requires the exact requested board to be open in a reachable KiCad;
  otherwise returns a structured error (`wrong_document` / `editor_unavailable`).
- `"saved"`: intentionally inspects the last-saved file on disk without
  consulting KiCad IPC and discloses that unsaved editor changes are excluded.

Non-negotiable rules enforced by `board_source::read_board`:

- Once KiCad has positively identified the requested board as live, a failed live
  query returns a structured error (`editor_unavailable`) instead of silently
  substituting the saved file.
- If this server session previously observed the board live and IPC is later lost
  or the board is closed, `board_source: "auto"` refuses with
  `unsafe_file_fallback` instead of presenting a possibly stale saved file as
  current. Pass `board_source: "saved"` to inspect the saved snapshot
  deliberately.
- A responsive KiCad instance holding a different board is never treated as the
  live source for the requested board.

### Provenance (`sources` and `source_evidence`)

Every board-reading, analysis, render, and CLI export tool reports two canonical
provenance keys:

- `sources`: maps each domain of the answer to its observed origin (`"ipc"`,
  `"saved_board"`, `"saved_schematic"`, `"project_file"`, `"custom_rules_file"`,
  `"kicad_cli"`, `"derived"`, `"argument"`, or `"unavailable"`).
  `get_layer_list` may use `"per_layer"` for `layer_names`; the individual
  `display_name_source` values distinguish live names and canonical fallbacks.
- `source_evidence`: records `board_state`, `excludes_unsaved_editor_state`,
  `reason`, and `detail` for the board observation. On mixed board+schematic
  tools (`export_manufacturing_package`, `generate_jlcpcb_order_link`, and
  `run_design_review`), `source_evidence.schematic` additionally discloses the
  saved-schematic state (`schematic_state: "saved_schematic"`,
  `excludes_unsaved_editor_state: true`) and whether a KiCad schematic editor
  lock is present on disk (`saved_snapshot_only_with_editor_lock`), even when the
  board itself was captured from live IPC.

Saved-snapshot analysis tools (`audit_manufacturing`, `validate_for_manufacturing`,
`estimate_cost`, `check_3d_models`, `run_design_review`, `get_predefined_sizes`) and
`render_board_png` and the other `kicad-cli` render/export tools
(`export_gerber`, `export_pdf`, `export_svg`, `export_3d`, `export_netlist`,
`export_position_file`, `export_interactive_bom`, `export_dxf`, `export_gencad`,
`export_ipc2581`, `export_odb`, `get_board_2d_view`) always inspect saved files on disk
without implicit KiCad saves and disclose `saved_snapshot_only`,
`saved_snapshot_only_with_editor_lock`, or
`saved_snapshot_only_after_live_observation` in `source_evidence.reason`.
`get_design_rules` and `list_custom_rules` accept `board_source` (`auto`, `live`,
or `saved`): `saved` skips IPC and reads the saved `.kicad_pro` or `.kicad_dru` file;
`live` reads the open board over KiCad 11 IPC and never falls back (`editor_unavailable`
when unreachable, wrong-document refusal when not open, `unsupported_capability` on
KiCad 10); and `auto` reads live on KiCad 11, falls back to the saved file when
unreachable, not open, or on KiCad 10, and refuses with `unsafe_file_fallback` if the
board is lost after a live observation.
`set_design_rules` updates the live board over KiCad 11 IPC (`source: "ipc"`,
`saved: false`; the PCB Editor's save writes the rules to `.kicad_pro`, the headless
`kicad-cli api-server` 11.0.0-rc1 one does not) while preserving unrequested constraints,
optional defaults, DRC exclusions, and the DRC severities KiCad's API can name; refuses
KiCad 10 open boards with `conflict`; and writes `.kicad_pro` (`source: "file"`,
`saved: true`, `fallback_reason`) when no live KiCad holds the board. The API has no name
for `via_stitch_overlap` in 11.0.0-rc1, so a live edit sets that check back to `error`,
and `warnings` reports it when the severity was another one. `set_custom_rule`
and `delete_custom_rule` keep their revision-checked `.kicad_dru` writer
(`SetCustomDesignRules` is not exposed).
For DRC workflows that need live-board refill and save before `kicad-cli`, see
[DRC source synchronization](DRC_SYNCHRONIZATION.md).

## Schematic-To-Board Sync

`update_pcb_from_schematic` in `crates/copperpour-tools-design/src/tools/pcb_sync.rs`
is live-IPC-only.
It uses `crates/copperpour-tool-api/src/tools/cli.rs` to export a netlist from the
saved hierarchy, plans against a live snapshot, requires the current plan revision
for apply, performs one IPC commit, and reads the affected footprint shapes back.

The read-back is a correctness boundary, not merely a diagnostic convenience.
In earlier releases, protobuf `Any` values carrying footprint graphics decoded
as empty pads because unknown proto fields are skipped; KiCad accepted the
mutation. The v0.7 path discriminates the declared type and verifies the board
after commit.

## `kicad-cli`

`crates/copperpour-tool-api/src/tools/cli.rs` is the shared subprocess and result parser
for ERC, DRC, exports, and rendering. Callers should use it rather than build
ad-hoc command lines.

The DRC result model preserves design-rule violations, unconnected items, and
schematic parity. `verification.rs`, `pcb_export.rs`, `design_review.rs`, and
`manufacturing.rs` consume that complete result; unavailable categories or a
failed CLI run cannot be treated as a clean board. Parity is opt-in on the
kicad-cli side (`--schematic-parity`), so `run_drc` always requests it, except with
`live_board`, which does not use kicad-cli and leaves parity unchecked. When
the board's project has no root schematic beside the board, KiCad writes an
empty parity array and states on stderr, in KiCad's language, that it failed
to fetch the schematic netlist. `run_drc` checks for that root itself and
reports the category as unchecked, with a diagnostic naming the root it would
have read, rather than as zero. With the root present, KiCad's English
statement still marks an empty array as unchecked. A non-empty parity array is
kept as KiCad's evidence regardless.

KiCad 11's `kicad-cli api-server` serves the IPC API on a board without an editor.
`crates/copperpour-tool-api/src/tools/cli/api_server.rs` runs one for what that API can
do and no kicad-cli command does: so far, `add_drc_exclusion` has it write the exclusion.
Each run has a socket of its own and ends with the call, unless Copperpour itself is
killed or `kicad_cli` is a script that does not `exec` KiCad. The board it opens is a
private copy, so it neither saves the user's files nor leaves KiCad's project lock beside
them.

Copperpour's Freerouting bridge keeps the KiCad and routing responsibilities
separate: `export_specctra_dsn` snapshots the live board and writes a
revision-bound DSN job, `route_specctra_dsn` drives the discovered local JAR
through Freerouting's native headless MCP server, and
`plan_specctra_ses_import` / `apply_specctra_ses` validate and apply the result
through one KiCad undo transaction. Board data stays local, output files are
created without replacement, and the Freerouting child process is bounded and
owned by Copperpour.

`plan_routed_board_import` takes a board another program routed, as a whole `.kicad_pcb`.
It reads the file only to find the tracks and vias KiCad's board lacks, and refuses it
when anything else that holds copper, a zone or the outline differs. kicad-cli's DRC runs
on two temporary copies of the board KiCad holds, without and with the new copper, under
that board's saved project; a new error, or a net the copper cuts apart, refuses the plan,
and a new warning of a check copper can fail keeps `success` false, but for a dangling
end, which is only reported. `apply_copper` applies it by its `plan_revision`, in one undo
step, while the board, its net classes and the project's saved rules and text variables
are unchanged. Constraints and severities changed in Board Setup count only once saved, as
KiCad's API does not give them.

With `native_bridge_mode` set to `prefer` or `require`, `export_specctra_dsn` first
asks the connected KiCad 11 PCB Editor to run its own exporter over IPC
(`RunBoardJobExportSpecctraDsn`). The editor exports the board it holds, including
unsaved edits, into a temporary directory normally beside the board (with normal access
rights there; if none can be created there, Copperpour uses the system temporary
directory, owner-only on Unix, so a KiCad running as another user fails with KiCad's
error rather than writing a wrong DSN). Copperpour reads the DSN, sets its name line to
the requested output path, removes the temporary directory, and reports
`method: "kicad11_native_ipc"` with null `native_bridge_pid` and
`native_bridge_protocol_version`. KiCad 11 needs no plugin or setting. A headless
`kicad-cli api-server` without the PCB Editor is refused as a native source because it
exports a saved board file instead of the open board. On a KiCad without that IPC
command (KiCad 10), `export_specctra_dsn` falls through to the opt-in legacy Python SWIG
ActionPlugin bridge, which calls KiCad's `pcbnew.ExportSpecctraDSN` on the UI thread and
returns a plugin-owned temporary file over an authenticated loopback endpoint (consumed
and deleted after reading). In both paths, Rust captures the immutable IPC snapshot;
only after KiCad's export succeeds does it read the board revision again (a change then
is `conflict` in both modes), check that the native DSN matches the board's components,
pads, nets, layers, routing rules, copper zones and rule areas, and write the
revision-bound reverse manifest. If KiCad's export fails, the board is not read again
(`prefer` writes the Rust DSN from the first capture, and import refuses a session if the
board has changed since the export).

Shared import-safety checks run first in every mode: the supported copper stack,
representable SMD and all-copper through-hole pads, routing rules, locked-routing
inventory and zone representation. Non-plated holes are written as keep-out circles
in their footprint's image, grown by twice the board's minimum hole clearance as
KiCad's exporter grows them, and recorded in the manifest with their drill. A non-plated
slot is a keep-out `path` of its oval in the Rust writer's image, recorded with its length
and direction; native adoption refuses a board with one.
They retain main’s multilayer, both-side and
copper-plane support. Rule areas that forbid tracks or vias are exported as keep-outs.
Those that forbid neither are omitted from the DSN and listed in
`rule_areas_not_exported`; refill and DRC enforce them. A rule area is still refused if
it has placement enabled, a cutout, an arc edge, or a vertex off the whole-micrometre
grid. Native adoption also refuses a footprint rule area that forbids tracks or vias. A
custom `.kicad_dru` file that does not parse, nonuniform per-layer pad geometry and other
unsupported manifest features remain refused. A native exporter cannot bypass those
checks. Neither exporter writes custom rules into the DSN.

With `nets_to_route` or `nets_not_to_route`, the Rust writer leaves the other
nets in the DSN with their pins, planes and locked copper, in
`copperpour_unrouted_NNNN` classes with their rule group's rules.
`route_specctra_dsn` adds those classes to Freerouting's
`autorouter.ignore_net_classes`, and the import refuses a session that adds
copper on one of those nets (manifest `unrouted_nets`, schema 11). Freerouting
still counts their open connections in its unrouted count. Freerouting before
2.6.0 routes ignored classes in its fanout and optimizer, so such a DSN is
refused on those releases. Names of that form are reserved: native adoption
refuses a KiCad DSN with a class of exactly such a name, as routing would leave
its nets out.

No route can break a rules file whose every rule binds only pads. Each rule must
have only `annular_width`, `hole_size` or `silk_clearance` constraints, no layer
clause, and a condition made only of `A.Type == 'Pad'` and `A.Pad_Type == '…'`
tests joined by `&&`. A route adds tracks and vias and never adds, moves or
resizes a pad, its hole or silkscreen, so it cannot break such a rule. The
condition is matched as text, not evaluated. The export lists the accepted rules
in `custom_rules_not_carried` and records their names and the file's SHA-256 in
the manifest (`router_invariant_rules`, schema 7).

Any other rules file goes to the router itself. The export lists its rules in
`custom_rules_for_router` and records them with the file's SHA-256 in the
manifest (`custom_rules_for_router`, schema 10). `route_specctra_dsn` uploads
the `.kicad_dru` named like the project it reads, of either kind, unchanged,
when the Freerouting JAR lists `upload_job_kicad_file`
(freerouting/freerouting#1278), which reads it as the job's rules. A JAR
without it would route without them, so the call is refused (`plan_blocked`);
a pad-only file is not sent to such a JAR and is named in
`project_rules.not_applied`. A file that does not parse is refused before
routing. How Freerouting applies each rule is Freerouting's.

Either way, `plan_specctra_ses_import` and `apply_specctra_ses` refuse the
session once that file has changed or is gone, and the candidate DRC still
checks every rule.

| `native_bridge_mode` | Export order after shared checks |
|---|---|
| `disable` (default) | Rust writer checks, then Rust DSN. |
| `prefer` | KiCad 11 IPC export (`RunBoardJobExportSpecctraDsn`), or the authenticated KiCad 10 bridge if KiCad lacks that command, then semantic validation. If unavailable, failed (including an IPC error) or invalid, Rust writer checks and Rust DSN, with the reason in `native_bridge_diagnostics`; a refused fallback reports both reasons. |
| `require` | KiCad 11 IPC export, or the authenticated KiCad 10 bridge if KiCad lacks that command, then semantic validation; publishes no DSN or manifest and never falls back. A failed job, missing PCB Editor, unavailable or failed KiCad 10 bridge, unreadable DSN or semantic mismatch returns `plan_blocked`; an IPC failure returns `handler_error` (lost/unreadable reply), `plan_blocked` with KiCad's status (busy/not ready) or `editor_unavailable` (unreachable). |

The snapshot model builds the manifest and expected identities independently of
DSN generation. Only the Rust writer requires one outline loop of the Edge.Cuts shapes
of the board and its footprints (lines, arcs, rectangles, circles, polygons and
curves, chained as KiCad chains them, curves flattened within board `max_error`),
and writes the loops inside it as keep-outs. A KiCad-native DSN can therefore
retain what the Rust writer refuses: more than one outline, loops that cross or touch,
and an outline through one vertex twice. It is still correlated against the same
snapshot's components, pad shapes, nets, layer types, classes/vias and copper zones; the
live revision must remain unchanged after a successful export. Validation accepts both
KiCad 10 and KiCad 11 output: KiCad 11 writes copper zones as protected wiring polygons
(`(wire (polygon ...) (type protect))`) with windows where rule areas forbid fill instead
of `plane` entries (each polygon must match a board zone and each window a rule area),
adds keep-outs along board edges, draws rounded pad corners outside the arc while keeping
the pad size, and writes no keep-out for a rule area that forbids only fill
(`native_keepouts_dropped` is 0). Observed on KiCad 11.0.0-rc1, KiCad writes a window for
a fill-forbidding rule area into every copper zone, even on layers where the rule area
does not apply. Copperpour passes these windows on, so the router can see a hole in a
zone that KiCad fills, while importing the result creates only tracks, arcs and vias and
never changes or refills zones. The native manifest labels its boundary as KiCad-native,
rather than claiming it was flattened by Rust. SES parsing and apply retain their
source/hash binding; when Freerouting repeats KiCad 11 zone polygons in its session,
`plan_specctra_ses_import` and `apply_specctra_ses` accept a polygon when the board has
a zone on that net and layer (checking net and layer, not the outline, and adding no
copper) and refuse any other as `malformed_file`.
The Rust writer reads `max_error` and `min_hole_clearance` from the saved
`.kicad_pro`, not the live editor, so a Board Setup change reaches its export
only after the project is saved.

The ActionPlugin bridge is disabled in the plugin settings by default and is a
KiCad 10 compatibility path only; KiCad 11 uses IPC directly with no plugin or
setting. Strict SES planning and atomic IPC apply never pass through Python.

Pads that share a number, such as a connector's two `MP` pads, are separate
physical pads, and the DSN keeps them apart: the first, by pad UUID, is named
by its number and the others get `@1`, `@2` (`J1-MP`, `J1-MP@1`), as KiCad's
own export names them. The reverse manifest records each pin's pad UUID, and
SES planning checks every pin against the live board's pads before applying
anything (#338). KiCad's native export orders the `@` names by the pads'
order in memory, which the saved board does not record: KiCad sorts the pads
when it saves. Adopting a native DSN therefore matches each pad of a repeated
number to the native pin at its position, refuses two pads at one position, and
gives the manifest KiCad's names with `dsn_pin_names: "kicad"` (schema 8).
SES planning then checks such pins by pad UUID, number and net, and each
number's names together (#386).

KiCad lists its Default class's via in the native DSN even when no net uses it, and each
locked via's size. Freerouting repeats every listed via in its session. Adoption records
one that no net's class uses in the manifest with the `purpose` `unused_via` and no
drill (schema 12). SES planning accepts it in the session's library and refuses a
session that routes with it.

KiCad writes a via's size as it is, such as `Via[0-1]_600.4:300.2_um` with a diameter of
`600.4`. The manifest keeps each via's diameter and drill to the nanometre in `size_nm`
and `drill_nm` (schema 13), beside the rounded `size_x_um` and `drill_um`, and SES
planning places vias of that size (#1935), also when Freerouting rounded the radius and
wrote a diameter of `8006` tenths for 800.5 um. Freerouting 2.5.0 shortens such a name to
`Via[0-1]_600:300_um`, so its session is refused; Freerouting 2.6.0 keeps it.

## Multilayer Boards

This sequence takes a two-layer board to a routed four-layer board. It was run as one
continuous run on KiCad 10.0.9 (Linux) with Freerouting 2.6.0, and in two parts on
KiCad 11.0.0-rc1, as noted below. Required toolsets: `project`, `pcb_board`,
`pcb_copper`, `pcb_zones`, `pcb_rule_areas`, `autorouting`, and `verification`.

1. With the board open in KiCad, call `expand_copper_layers` with
   `copper_layer_count: 4` and `expected_copper_layer_count: 2`. It defaults to a dry
   run; call it again with `dry_run: false` to apply. Then call `save_project`, because
   KiCad 10 can close without prompting to save this change.
2. Close the board normally in KiCad (do not kill the process) and call
   `set_board_stackup`. It edits only a closed board and requires `kicad-cli`. Pass one
   entry per copper layer and one dielectric between each adjacent pair (4 copper,
   3 dielectrics); the tool sums the board thickness.
3. Reopen the board and check it with `get_board_stackup`. Its `findings` list reports
   missing fabrication values.
4. Add each inner plane with `add_zone`, such as GND on `In1.Cu` and a supply on
   `In2.Cu`. Add a keep-out across every copper layer with `add_rule_area` and
   `layers: ["*.Cu"]`. For an antenna, also set `keepout_copper_pours: true` (off by
   default). Call `refill_zones` and `save_project`.
5. `export_specctra_dsn` refuses unlocked tracks or vias and any routed arc (locked or
   not). If the board already has routing, lock the straight tracks and through vias to
   keep with `set_routing_lock` and remove the rest, including every arc, with
   `delete_routing`. Then call `export_specctra_dsn`, `route_specctra_dsn`,
   `plan_specctra_ses_import`, and `apply_specctra_ses`. Inner planes export as Specctra
   planes, and the keep-out exports as one keep-out per copper layer. The router reaches
   planes through vias.
6. Call `refill_zones`, then `save_project`, then `run_drc`. `apply_specctra_ses` does
   not refill zones, so its candidate DRC flags clearance errors where new vias meet the
   old plane fills (8 on the tested board, dropping to 0 after the refill, with no
   unconnected items).

Step 2 does not work after a headless `kicad-cli api-server` (KiCad 11) has held the
board open. Once Copperpour has seen a board open, it writes the closed file only when
KiCad's board lock file existed while the board was open and is gone after the close.
Because `kicad-cli api-server` writes no board lock file, Copperpour has no proof of a
clean close and refuses step 2 with `unsafe_file_fallback`, even after a clean stop. Run
step 2 after closing the board in the PCB Editor. See
[Troubleshooting](TROUBLESHOOTING.md#unsafe_file_fallback-after-kicad-disappears) for
recovery.

On KiCad 11.0.0-rc1 (Linux), the workflow was run in two parts rather than one
continuous run: steps 1 to 4 in the PCB Editor, then steps 5 and 6 from that saved board
via a headless `kicad-cli api-server`, with Freerouting running on a separate machine.
The resulting routes and final DRC matched KiCad 10.0.9. On KiCad 11,
`get_board_stackup` also reports layer colors; KiCad 10 does not send color names.

### Not supported

- Setting the stackup of an open board. Neither KiCad 10 nor 11.0.0-rc1 handles
  `UpdateBoardStackup`. Close the board or use Board Setup (#1240).
- Removing copper layers, or setting an odd copper count. `expand_copper_layers` only
  adds layers, up to an even total of 32 (#80).
- Fabricator stackup presets, and dielectrics made of several sub-layers.
  `set_board_stackup` refuses boards with dielectric sub-layers (#78).
- Blind, buried, and micro vias in the Freerouting round trip. Export refuses a board
  that has any (locked or not), and imported routes use through vias only.
  `apply_copper` can create them (#430, #423).
- Rule areas with placement enabled, cutouts, arc edges, or vertices off the
  whole-micrometre grid in the Freerouting export (#81).
- Custom rules that a route could break. `route_specctra_dsn` refuses them unless the
  Freerouting JAR accepts the rules file, which 2.6.0 does not. Rules that bind only
  pads are accepted (#75).

## Configuration

Copperpour selects the first existing server configuration file in the order below
and loads only that file. It does not merge settings from later locations. Call
`get_installation_info` to see which file configured the running process and
which later files were shadowed.

So a value present only in a lower-priority file has no effect while a
higher-priority file exists.

1. `copperpour.toml` in the working directory;
2. `settings.json` in the working directory;
3. `settings.json` beside the executable;
4. `settings.json` one directory above the executable;
5. the platform configuration directory.

Two consequences worth stating outright, because both have been reported as
missing functionality:

- In the standard plugin layout a `settings.json` exists beside the binary, so
  the platform configuration directory is never reached and any `config.toml`
  there is inert.
- A stray `copperpour.toml` or `settings.json` in a working directory takes over
  the entire configuration for that run.

Call **`get_installation_info`** to see which file configured the running
process: its `configuration` block reports `source`
(`explicit_path` | `search_path` | `defaults`), the absolute `selected_path`, the
`search_policy`, and `skipped_existing_paths` — the later files that exist and
were shadowed. The values are captured at startup, so a file created afterwards
is not reported. The server also logs one INFO line naming the selection at
startup, for when no tool call is possible yet.

Note that `load_user_config` is a different plane: it reads a user
design-preferences file (`config.json`), not the server startup configuration
described here, so its path does not answer "which file configured the server".

`--config <path>` loads an explicit file and bypasses the search entirely; the
list above is not consulted, and `get_installation_info` reports
`source: "explicit_path"` with no skipped candidates. Relevant fields include `kicad_cli`,
`kicad_binary`, `ipc_address`, `transport`, `http_address`, `jlcpcb_db_path`,
`log_level`, `auto_load_toolsets`, `eager_toolsets` (for `2025-06-18` clients that keep
their first tool list; see
[which clients](TROUBLESHOOTING.md#which-clients-see-a-loaded-toolset)),
`startup_tools` (shortens the fixed startup list for MCP `2026-07-28` clients from the
full catalogue to the starter kit plus the named tools or toolsets; see
[Startup tool list](CONFIGURATION.md#startup-tool-list)), `call_tool_allow_writes` (lets
the `call_tool` meta-tool run tools that are not read-only; see `docs/TOOL_SYSTEM.md`),
`kicad_cli_timeout_seconds` (timeout of long kicad-cli operations such as DRC, default
600 s, 0 read as 1 s; a timed-out kicad-cli is killed), and `dblib_sources` (maps a
database library nickname to its SQLite file or connection string; see
[Database library SQLite files](CONFIGURATION.md#database-library-sqlite-files)). The
legacy `ipc_socket_path` alias is accepted by the serde definition in `config.rs`.

A blank or whitespace-only configured `jlcpcb_db_path` means unset for all
JLCPCB database tools. They use the platform default (`%APPDATA%/copperpour/jlcpcb.db`
on Windows, `$HOME/.copperpour/jlcpcb.db` elsewhere) unless a nonblank configured
path is supplied. Nonblank configured paths are preserved without trimming;
the download tool's per-call `output_path` takes precedence. This normalization does not rewrite
your settings file or download a database at startup.

### Settings backup

Copperpour backs up the KiCad plugin's `settings.json` outside the plugin folder so a
failed Windows update cannot lose your settings. Each plugin folder gets one file
(naming it in `plugin_dir`), so KiCad versions stay apart:

- Windows: `%APPDATA%\copperpour\plugin-settings`
- macOS: `~/Library/Application Support/copperpour/plugin-settings`
- Linux: `~/.copperpour/plugin-settings`

The backup updates when the server or Settings starts and after each save. If
`settings.json` is missing when another version starts, Copperpour restores it without
asking and notes this in the log and Settings.

The backup holds everything in `settings.json`, including any `dblib_sources` password.
Only the user can read it on macOS and Linux; on Windows it has the same access list as
`settings.json`.

To reset to defaults, close Copperpour and delete `settings.json` and the backup file.
KiCad does not remove the backup on uninstall; delete the backup file or
`plugin-settings` so old settings do not return.

## Plugin, Viewer, And Packaging

### Copperpour Settings

Enable the KiCad API server and select **Copperpour Settings** on the PCB Editor
toolbar.
The IPC plugin launches the same page as `copperpour settings` from a terminal.
The button does not use KiCad's legacy SWIG Python bindings, so it also works in
KiCad 11 (checked with KiCad 11.0.0-rc1 on Linux). KiCad 11 uses `11.0` instead of
`10.0` for its PCM folder.
The page runs on a temporary loopback port even when the MCP transport is `stdio`.
Select **Close**, close the browser tab, or let it expire after 30 minutes to stop it.

The PCM executable edits `settings.json` in the installed plugin directory.
A standalone executable defaults to `settings.json` in the working directory.
Use `copperpour settings --config /path/to/settings.json` to edit a specific JSON
file, or add `--no-browser` to print the session URL for manual opening. Save
updates only edited fields. If another process changes the file, reload the page and
reapply your edits.

Under **KiCad**, Settings shows the detected `kicad-cli` path and API address. Select
**Change** (or **Set path** / **Set address** when nothing is shown) to enter your own,
or **Detect automatically** to return to automatic detection. If **Enable KiCad API** is
off in the preferences of the KiCad version that was found, Settings says so. It only
reads those preferences and never changes them.

Under **JLCPCB parts catalog**, **Download** fetches the same catalog as
`download_jlcpcb_database`: about 190 MB to download, about 1.5 GB free while preparing,
and about 420 MB kept. Nothing is downloaded until you select **Download**, and closing
Settings stops an active download. **Remove** deletes the catalog at Copperpour's
default location. For a file that you chose yourself, select **Use default location** to
stop using it; Copperpour does not delete it.

Under **AI clients**, connect supported clients, check their status, and update
installed skills. **Reconnect** replaces an entry that starts another copy, is turned
off, or was changed. **Disconnect** removes the Copperpour entry and leaves the rest of
the client's settings file and installed skills as they are. See [Step 2 of the README](../README.md#step-2-register-the-mcp-server)
for supported settings files, **Manual setup**, and `copperpour mcp-config`. Claude
Desktop omits **Manual setup** when Settings reports the Copperpour extension, because
adding an entry beside the extension would start a second copy.

Under **Updates**, Settings shows the current version. Select **Check for updates** to
compare this build with the latest GitHub release. See
[Update check](CONFIGURATION.md#update-check).

The KiCad 10 SWIG plugin starts the optional native Specctra bridge from the
saved PCM setting at startup. After changing the setting, quit KiCad and reopen
PCB Editor to apply it. MCP server settings take effect at the next server start,
provided that server selects this file. MCP clients continue to launch their own
servers. Clients connected in Settings always use standard input/output
regardless of the **Transport** setting.

#### Standalone HTTP

If you used the KiCad plugin to start an HTTP server, copy its `settings.json` to retain
the saved paths and HTTP address, set `"transport": "http"` in the copy, and pass the
copy with `--config`. Keep `"transport": "stdio"` in the plugin's own file if any client
launches the installed binary over stdio without `--stdio`: the binary reads that file
when started without `--config`, and with `"http"` it answers on stdio only when started
with `--stdio`. With `"both"`, the server shuts down when the redirected stdin reaches
EOF, so let a client start it: in that client's entry, use
`"args": ["--config", "/path/to/settings.json"]`. Use `"both"` in one client only,
because a second copy cannot use the same address and stops with an error. For a new
setup, a TOML file with `transport = "http"` also works. Copperpour Settings shows the
command for **HTTP** and the `args` list for **Standard input/output and HTTP**, using
its own settings file.

When launching from a terminal, redirect stdin so the binary enters server mode.

```sh
/path/to/copperpour --config /path/to/http-settings.json </dev/null
```

In Windows Command Prompt, use `copperpour.exe --config C:\path\to\http-settings.json < NUL`.
If running from a OneDrive-managed plugin folder fails with an access error, copy
the binary and configuration to a local folder and launch from there.

With the default `http_address`, register `http://127.0.0.1:3000/mcp` in the MCP
client. A launcher or service can also run the binary with non-terminal stdin.
Keep the server running while clients use it.

#### Browser viewer

The browser viewer launched by
`open_schematic_viewer` is embedded in the MCP server. It watches saved schematic
files and the project's saved board and renders private snapshots through `kicad-cli`;
its context-owned loopback service needs no GUI runtime in the server. The tool returns
a credential URL even when the OS browser opener fails or `open_browser: false` is
passed.
The response names the files shown and carries no board data, so it has no `sources`.
The browser frontend is embedded in `copperpour-viewer`; the standalone Tauri
application and separate viewer packaging have been retired. See the
[retirement migration](api-migrations/archive/v0.17.0.md#standalone-tauri-schematic-viewer-retired-minor-release).

The PCM assembly scripts in `packaging/build-pcm.ps1` and `build-pcm.sh` stage
only metadata, plugin files, icons, and binaries. Repository developer
documentation under `docs/` is intentionally not part of the install zip.

Releases publish one PCM zip per OS for KiCad's addon repository:
`copperpour-pcm-v<version>-linux.zip`, `copperpour-pcm-v<version>-macos.zip`,
and `copperpour-pcm-v<version>-windows.zip`. Because KiCad's PCM schema accepts
only numeric `major.minor.patch` versions and requires unique version strings
per package, each OS zip stamps `patch * 10 + os` (`1` = Linux, `2` = macOS,
`3` = Windows) in its embedded `metadata.json` and submission entry (for
example, release `0.22.0` uses `0.22.1`, `0.22.2`, and `0.22.3`, while
`copperpour --version`, tags, zip filenames, and `.mcpb` bundles keep `X.Y.Z`).

Windows places its binary at `plugins/bin/copperpour.exe` and macOS places its
universal binary at `plugins/bin/copperpour`. Because PCM has no CPU
architecture dimension, `packaging/merge-pcm.py` merges the Linux `x86_64` and
`aarch64` builds into one dual-arch `copperpour-pcm-v<version>-linux.zip` with
`plugins/bin-linux-x86_64/copperpour` and `plugins/bin-linux-aarch64/copperpour`
behind `plugins/bin/copperpour` (`packaging/pcm-launcher.sh`, dispatching by
`uname -m`). `plugins/settings_launcher.py` resolves the same layout for
**Copperpour Settings** and retains `plugins/bin-macos/copperpour` lookup
compatibility for existing installations from earlier 3-OS archives.
