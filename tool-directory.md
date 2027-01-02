# Copperpour — Tool Directory

Canonical reference for every MCP tool exposed by Copperpour. Generated from the Rust source (not from hand-maintained prose), so it reflects what the binary actually serves.

**Source of truth**
- Toolset metadata + declared counts: `crates/copperpour-core/src/router/registry.rs` (`ALL_TOOLSETS`)
- Meta-tool definitions: `crates/copperpour-core/src/router/meta_tools.rs` (`meta_tool_descriptions()`)
- Per-tool names + descriptions: `crates/copperpour-<area>/src/tools/<toolset>.rs` in the owning area crate (each `tool!(…)` in the `tools()` vec)

Compatibility notes for removed or narrowed arguments are recorded in
[`docs/API_MIGRATIONS.md`](docs/API_MIGRATIONS.md), and in
[`docs/api-migrations/`](docs/api-migrations/) until they are released.

For saved-file reads, `file_not_found` can mean missing **or unreadable**.
Check the message before creating a file. For a denied read, check permissions
or close the program blocking read sharing on Windows and retry.

When `kicad-cli` refuses a child sheet (KiCad 11), `export_schematic_svg`,
`export_schematic_pdf`, `render_schematic_png`, `get_schematic_view`,
`set_visual_baseline`, `compare_visual_baseline` and `snapshot_project` plot its first
placement from the project root using the project's title block and references, adding
`plotted_from_root` (`root`, `page`, `other_pages`). `export_bom`, `generate_netlist`
and `export_netlist` return `invalid_argument` naming the root and write nothing.

A live PCB edit keeps data that only a newer KiCad has, such as KiCad 11's custom
properties and copper thieving settings. One that would erase such data, such as an
`fp_ellipse` in a footprint being moved, is refused before `UpdateItems` is sent, by most
tools with `plan_blocked`
([migration note](docs/API_MIGRATIONS.md#live-pcb-edits-keep-data-only-a-newer-kicad-has-or-refuse-patch-release)).

On KiCad before 10.0.7, a live PCB edit that rewrites a via turns off its `free` setting
and one that rewrites a placed footprint resets its pads' teardrop settings, fabrication
property, and zone connections. The call goes through and reports affected via UUIDs and
pads (or that those settings could not be checked) in `not_carried`, in dry runs too,
naming at most 50 per entry with the count of the rest and the total.
`update_footprints_from_library`, `repair_corrupted_footprints`, and
`update_pcb_from_schematic` when it replaces a footprint with another library footprint
also reset pad teardrops and clear pad zone connections on KiCad 10.0.7 and newer and
report them in `not_carried` in both dry run and apply (they take the fabrication property
from the library, so it is not named as lost there); footprints that
`update_pcb_from_schematic` only updates keep them there
([migration note](docs/api-migrations/settings-reset-before-kicad-10-0-7.md)).

Schematic tools that keep clear of labels and pin text when they place or route measure it
at the owning project's text offset and label size ratios. They return `text_ratios` only
when they had to assume KiCad's defaults
([the tools](docs/api-migrations/schematic-placement-project-text-ratios.md)).

An empty footprint reference names no footprint, even on a board whose logos or
mounting holes have none. `move_component`, `rotate_component`, `flip_component` (without
`kiid`), `align_components`, `duplicate_component`, `delete_component`, `plan_bga_fanout`,
`place_decoupling_caps` and `refine_placement_force_directed` refuse one as
`invalid_argument` naming the field, before anything is read or written.

`check_schematic_page_fit`, `check_schematic_overlaps`, `check_placement`,
`compare_schematic_layout`, `autoplace_schematic_fields` and `preview_block_order` measure
KiCad 10 stacked pin numbers such as `[1-3]` and `[1,3,5-7]`, including lists that wrap
into lines with braces. Malformed ones stay `unsupported_stacked_pin_number`. Page fit and
`preview_block_order` use the project's line thickness for all pin text, including
stacked numbers; the other four assume 6 mil, whatever the project sets
([migration note](docs/API_MIGRATIONS.md#schematic-page-fit-and-overlap-tools-measure-stacked-pin-numbers-minor-release),
[text pen and overbar note](docs/api-migrations/schematic-page-fit-text-pen-and-overbar.md)).

Several projects in one folder can place the same child sheet. Schematic tools that edit
within that sheet apply to every project the saved files prove places it. A new symbol
gets a record for each, a reference another part holds in any of them is refused, and the
write is refused while KiCad has any of their root schematics open. A new sheet inside it
gets a page in each, a label rename is checked in each, and moves and splits between
shared sheets update each. `renumber_sheet_pages` and other tools that work on one
project's hierarchy return `conflict`. Sharing between projects in different folders is
still refused when a tool is called on that sheet, except that a label rename started
from one project's root checks the other projects too
([migration note](docs/api-migrations/shared-sheet-writes.md)).

## Overview

- **33 toolsets** organized into 10 categories
- **333 registered tools** + **12 always-visible meta-tools** = **345 total**
- **Discovery pattern**: on MCP `2025-06-18`, the server pre-loads only the **starter kit** (`project`, `config`) so baseline `tools/list` costs ~4,600 tokens (~18 KB) instead of ~134,000 (~534 KB). The LLM reads `list_toolboxes` → calls `load_toolset(name)` to expose additional tools on demand; `unload_toolset(name)` prunes them. `tools/list_changed` is notified on every mutation. If the LLM calls a tool whose toolset isn't loaded, the error names the owning toolset so recovery is a single `load_toolset` hop. `load_toolset` also accepts an array of names to load several toolsets with a single `tools/list` refresh. On MCP `2026-07-28`, `tools/list` is fixed at startup with the full catalogue (no `load_toolset`) unless narrowed with [`startup_tools`](docs/CONFIGURATION.md#startup-tool-list), and unlisted tools are reached via `find_tools` and `call_tool`.
- **Observability**: every `tools/call` is recorded — ring buffer of the last 100 calls + per-tool counters + JSONL at `<copperpour dir>/logs/calls.jsonl`. The LLM self-diagnoses via `get_recent_calls` and `server_stats`.

## Meta-tools (always visible)

Twelve cross-platform tools, grouped into *guidance*, *discovery/routing*, *observability*,
*runtime diagnostics* and *issue reporting*. The standalone Unix executable running exclusively
over stdio also advertises `reload_server`; embedded, HTTP, mixed-transport,
and Windows servers do not.

### Guidance

#### `get_guidance`
Read this build’s bundled skills and references without installing files.
Omit `path` to list all exact bundle paths; pass a listed path such as `copperpour/SKILL.md` to return MCP-shaped `contents`.
Read-only, always visible, no filesystem or network fallback.

### Discovery / routing

#### `list_toolboxes`
List all 33 toolsets with category, tool count, and whether each is currently loaded (on MCP `2026-07-28`, reports `listed_count` per toolset and `total_listed` instead of `loaded` and `loaded_count`).
The LLM's starting point.

#### `find_tools`
Search registered KiCad tools by name or capability across loaded and unloaded toolsets.
Returns ranked tool names, descriptions, owning toolsets, and load state, plus each match's input schema with `include_schema`, without changing the listing.
On MCP `2026-07-28`, matches carry `listed` and `call_tool` instead of `loaded`, with `input_schema` included by default for matches only `call_tool` can run (`include_schema: true` for all, `false` for none).

#### `load_toolset`
Load a toolset by name to expose its tools in `tools/list`.
Returns the list of tools added.
MCP `2025-06-18` only (not listed on `2026-07-28`; refused through `call_tool` with `legacy_protocol_only`).

#### `call_tool`
Call a tool by name, whether or not its toolset is loaded or listed.
`tools/list` does not change.
For clients that never see tools added after their first listing and MCP `2026-07-28` clients with `startup_tools` set.
Runs only the reviewed read-only tools unless the operator sets `call_tool_allow_writes = true` in the server configuration; anything else is refused with `tool_not_permitted` before it runs.
Never runs itself or `reload_server`; on `2026-07-28`, also refuses `load_toolset`, `unload_toolset`, and `get_active_toolsets` with `legacy_protocol_only` even with `call_tool_allow_writes = true`.

#### `unload_toolset`
Unload a toolset to prune its tools from `tools/list`.
Use when switching tasks to keep context small.
MCP `2025-06-18` only (not listed on `2026-07-28`; refused through `call_tool` with `legacy_protocol_only`).

#### `get_active_toolsets`
Return the currently loaded toolsets and how many tools each provides.
MCP `2025-06-18` only (not listed on `2026-07-28`; refused through `call_tool` with `legacy_protocol_only`).

### Observability

#### `get_recent_calls`
Last N tool calls (newest first) — `call_id`, tool, toolset, duration, status (ok/error/not_found), `error_kind`.
The LLM's debug log.
Default limit 20, max 100.

#### `server_stats`
Uptime, total/error call counts, per-tool totals + errors, and the JSONL log path.

### Runtime diagnostics

#### `get_installation_info`
Report the serving build version and commit, executable path, verified install source, on-disk binary version, cached KiCad CLI and IPC prerequisite health with an explicit refresh option, redacted IPC endpoint provenance, proven stale-process evidence, platform-specific restart guidance, and whether installed skills, agents, and hooks match this build's bundle, inspected on each call.

### Issue reporting

#### `report_issue`
Send a structured Copperpour bug report or feature request to Sentry (or send locally captured pending reports by ID) and return the Sentry event ID(s).
Scrubs paths, usernames, hostnames, and IPs; never includes design files or tool arguments/results.
Requires the `issue-reporting` feature (on by default; omitted from `--no-default-features` offline builds).

#### `discard_pending_reports`
Discard locally stored pending crash/error reports without sending them, optionally setting `issue_reporting.capture = false` (`never_ask: true`).
Requires the `issue-reporting` feature.

### Unix stdio maintenance

#### `reload_server`
After explicit confirmation, open and validate the on-disk Copperpour binary, preserve the original argv (including `--config`), flush the reply, stop accepting requests, release process bookkeeping, recheck the candidate identity at the final handoff, and replace the current standalone Unix stdio process image.
Linux executes the open file directly.
Version comparisons ignore development Git commit suffixes.
Same-version development rebuilds require `allow_same_version=true`; downgrades are refused.

---

## Project

### `project` · 7 tools
**Purpose:** Create, import, open, save, rename, snapshot KiCAD projects, copy a design for an older KiCad, and launch the live viewer of its schematic and board.
**Source:** [`crates/copperpour-tools-design/src/tools/project.rs`](crates/copperpour-tools-design/src/tools/project.rs)

#### `create_project`
Create a new KiCAD project at the given path.
Creates the directory, a blank `.kicad_pro`, empty `.kicad_sch`, and blank `.kicad_pcb`; refuses to replace any existing project file.

#### `import_design`
Import a board (`board_file`), a schematic (`schematic_file`) or both from another EDA program as a new KiCad project, with the importers of the configured `kicad-cli`, which detects the format.
Writes only to `output_dir`, which must not exist yet and names the project; an existing one is a `conflict`, and a failed import leaves nothing there.
Returns `project`, `schematic`, `boards`, all `files`, `notes`, and KiCad's import `reports` with warnings, counts and `layer_mapping`.
KiCad 11 leaves out text and graphics on a source layer whose `kicad_layer` is `UNDEFINED` or empty.
A schematic needs KiCad 11 (`unsupported_capability` on KiCad 10); KiCad 10 imports a board without a project file, its report names no skipped items, and items on unmapped source layers stay on a layer named `UNDEFINED` (which `kicad-cli` refuses to load until resolved in KiCad's PCB Editor and saved, and `notes` counts them).
A file that KiCad cannot import is `malformed_file`.
Review the result, starting with `run_erc` and `run_drc`.

#### `open_project`
List PCB documents open in the running KiCad UI and optionally check a specific `.kicad_pro` or `.kicad_pcb` path over IPC; when KiCad does not answer, `ipc_failure` names why.

#### `save_project`
Save the currently open PCB board file via KiCAD IPC, then check the saved file against the open board.
Requires KiCAD to be running with IPC enabled and the board open in the PCB Editor; saves only the board, not schematics.
An unresolved commit can block the save before it is sent (`ipc_outcome_unknown`), even if the file matches the board.

#### `get_project_info`
Read project metadata from a `.kicad_pro` file.
Returns name, schematic/PCB paths, last-modified time, project-file format version, and the generator versions recorded by the sibling design files.

#### `rename_project`
Rename the `.kicad_pro`/`.kicad_sch`/`.kicad_pcb`/`.kicad_prl` files, the `.kicad_dru` custom rules *and* the internal references that carry the old name.
KiCad loads the rules by the board's name, so they are moved with it, unchanged.
When the board moves, a `.kicad_dru` already at the new name is a `conflict`, even if the project has no rules of its own.
Renaming the files alone makes KiCad treat the design as unannotated, losing every reference designator, because each symbol instance stores `(project "name")`.
Supports `dry_run` and reports destination collisions detected during preflight, for the files, the `-backups` folder and the folder renamed by `rename_directory`, as `conflict`.

#### `snapshot_project`
Export the schematic and PCB to PDF as a timestamped snapshot/checkpoint.
Useful before major edits.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `downgrade_design`
Write a copy of a saved project, root schematic, board, symbol library or footprint library that KiCad 10.0 (default) or 9.0 opens, with KiCad 11's `kicad-cli`; the source is never changed.
A project copy holds the design files, libraries, library tables and design rules, not 3D models or datasheets.
The dry run (default) makes the whole conversion, keeps no copy, and lists in `changes` each feature KiCad approximates or drops; applying with `dry_run: false` is refused as `plan_blocked` when there are any, unless `allow_data_loss` is true.
`output` must not exist yet (`conflict`), but its parent folder must.
Returns `unsupported_capability` on KiCad 10 and `plan_blocked` for a design KiCad cannot convert.

#### `open_schematic_viewer`
Open a context-owned browser viewer for saved schematics and the project's board; returns a private loopback URL.
The board, on a PCB tab with layer toggles, is the `.kicad_pcb` beside the schematic with its name, or `board`.
Set `open_browser: false` for headless use.
Startup failures return `plan_blocked`.

### `editor_navigation` · 8 tools
**Purpose:** Check or launch the KiCad UI and open a board in the PCB editor; observe and semantically navigate exact KiCad editor, document, sheet, selection, and cross-probe context.
**Source:** [`crates/copperpour-tools-design/src/tools/editor_navigation.rs`](crates/copperpour-tools-design/src/tools/editor_navigation.rs)

#### `get_editor_state`
Observe the configured KiCad IPC endpoint's running version, addressable schematic/PCB editors, exact open document identities, capability availability, and explicit active-context limitations.

#### `get_editor_selection`
Read the selection from one exact editor, project, document, and hierarchical sheet instance with stable KIID/UUID identities and document-readback freshness checks.

#### `resolve_navigation_target`
Resolve an exact open project/document/sheet object by stable KIID, or by a human reference only when saved KiCad structure yields one unambiguous candidate.

#### `mutate_editor_selection`
Clear, add to, or remove from one exact editor selection after saved-object validation; report success only when a fresh typed selection readback proves the complete requested set transition, and `mutation_outcome_uncertain` when that readback fails.
`clear` also empties a selection holding an item Copperpour cannot decode.
A pending PCB commit can block the selection change with `ipc_outcome_unknown`.

#### `resolve_cross_probe_target`
Resolve an exact schematic-symbol/PCB-footprint destination in either direction from saved KiCad symbol-path linkage, while proving both explicit live document contexts and performing no activation or selection.

#### `check_kicad_ui`
Check whether the KiCad GUI is running and whether IPC responds within the requested bounded timeout; when it does not, `ipc_failure` names why.

#### `launch_kicad_ui`
Launch the KiCAD GUI application and optionally open a project file, on the X display `display` if given.

#### `open_board`
Open a `.kicad_pcb` in KiCad's PCB editor (`pcbnew`) and wait until an IPC endpoint reports that exact board; when several endpoints answer, the calls that follow use that one.
An endpoint already holding the board is used without starting an editor; one started beside a running KiCad serves its own `api-<pid>.sock`, found by the board it reports.
An unanswered probe stops delaying launch when a fresh NNG connection confirms the listener is gone.

---

## Schematic

### `sch_components` · 19 tools
**Purpose:** Add, edit, move, rotate, mirror, and delete schematic symbols.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_components.rs`](crates/copperpour-tools-schematic/src/tools/sch_components.rs)

#### `add_schematic_component`
Add a symbol from a KiCAD library to the schematic.
Snaps to the 1.27mm grid, accepts only exact multiples of 90° for `rotation`, copies the library Value and Footprint unless explicitly overridden, preserves every saved hierarchy instance, and reports committed-file readback.
On a sheet several projects in one folder share, records the symbol for each and lists the others in `shared_with`.
Reports `joined_pins`, each pin that landed on a wire, label, sheet pin or another symbol's pin with the net it joined, and `merged_nets` when the placed symbol joins differently named nets.
Set `autoplace_fields` to try clearer positions for the new Reference and Value.
Refuses stale instance metadata or an already held numbered reference before writing.
Also refuses `Reference`, `Value`, `Footprint` or `DNP` in any case, a non-string value, or a new name wrapped in double quotes, in `fields` before writing; another case of `Datasheet` or `Description` overrides that field.
If the numbered reference check cannot read the in-memory candidate's designators, returns `plan_blocked`.
Returns `plan_blocked` if the library symbol cannot be resolved or prepared.
The install fallback requires a single normal path component without `/`, `\`, `:` or NUL.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.
Also accepts SQLite database-library (`.kicad_dbl`) `lib_id` values, embedding the flattened row symbol with mapped field visibility (`visible_on_add`, `show_name`, `inherit_properties`) and refusing unusable database libraries or missing keys before writing (`file_not_found`, `malformed_file`, or `plan_blocked`).
When the sheet already embeds that `lib_id`, the embedded copy is reused without reading the database (unless the library is disabled); use `update_symbols_from_library` to re-read the row.
Placed symbols from any library also preserve `(show_name yes)` on fields.

#### `delete_schematic_component`
Remove a component and all of its placed units by reference designator.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `edit_schematic_component`
Update or remove shared fields, and set KiCad's native `dnp`, `in_bom`, `on_board`, `exclude_from_sim` and `in_pos_files` flags, consistently across every placed unit of a component, and move, hide or restyle any field's text (`field_placements`: size, justification, bold, italic).
`style_from` copies matching fields' relative positions and text style from one placed symbol on the saved sheet.
Values and visibility stay with the target; explicit placement settings win.
`hide: true` also works when `(at …)` shares the property's line.
A numbered `new_reference` held by another part on this sheet or any other sheet of an owning project is refused as `invalid_argument` before writing, unless the renamed symbol is another unit of that multi-unit part with its value; to swap two designators, move one to a free designator first.
When a sheet's owning project cannot be determined (including an unreadable sheet in a candidate project when renaming on a child sheet), a numbered rename returns `conflict`; on a project's top-level sheet, unreadable peer sheets are listed in `other_sheets_unreadable`, and if the check cannot read the designators of this sheet's own symbols, the call returns `plan_blocked`.
A new field name wrapped in double quotes refuses the whole call as `invalid_argument`; an existing field of that name can still be edited or removed.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `get_schematic_component`
Get shared properties, the `dnp` state and every placed unit's position for a component.
`verbose: true` adds each unit's `field_placements`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`.

#### `list_schematic_components`
List all symbol instances with UUIDs, positions, values, footprints, `dnp` state, and properties.
`include_power: false` leaves out power symbols and flags, and `references` lists only the symbols named; `count` is the number listed.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`.

#### `move_schematic_component`
Move the lowest-numbered unit to a new position and translate every other unit by the same delta, or, with `unit`, move that placed unit alone.
Does NOT adjust connected wires.
Junction dots are re-judged, and a no-connect flag travels with the pin it protects.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `rotate_schematic_component`
Set the lowest-numbered unit's absolute rotation and rotate every other unit by the same delta.
The requested and selected saved angles must be exact multiples of 90°.
Does NOT adjust connected wires; junction dots are re-judged where the pins turned, and a no-connect flag travels with the pin it protects.
Set `autoplace_fields` to preview; apply with the preview's `revision`, `turn`, and field `approvals`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `mirror_schematic_component`
Set or clear a placed component's mirror (`x`, `y` or `none`), on every placed unit or, with `unit`, on one unit alone.
Refuses a selected unit with a saved angle that is not an exact multiple of 90°.
Field text reflects with the body.
The orientation is stored in the rotation and mirror pair eeschema writes, so the stored rotation can change (180° with `x` is stored as 0° with `y`), and a later `rotate_schematic_component` works from that stored angle; `mirrored_units` reports each selected unit as written, and a call that changes nothing does not rewrite the file.
Does NOT adjust connected wires; junction dots are re-judged where the pins moved, and a no-connect flag travels with the pin it protects.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `move_connected`
Move a symbol with what is connected to its pins.
A wire between two of its pins travels with it, and so does a wire island on its pins that reaches nothing that stays, with its labels, junctions, directive labels and no-connects; a horizontal or vertical wire that goes on to something that stays keeps its line, and its end on a moved pin slides along it; any other contact stays, and a new wire joins the pin to what it left.
A no-connect flag travels with its pin, and junction dots are added or removed where the wires now need them.
A symbol already at the target moves nothing, and the file is not rewritten.
Refuses with `plan_blocked`, before writing, when a pin's net or a named net would change, a pin, label, junction, directive label or no-connect would be left off its wire or come under a wire of other pins, a pin's position cannot be resolved, a sliding wire would be left with no length, a moved wire would lie along another, or a new wire cannot be routed; and as `move_schematic_component` does when a no-connect's pin cannot be followed.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `move_region`
Move all symbols within a bounding box by a given offset.
With `include: "all"`, move everything in the box as one rigid block (wires, buses, junctions, labels, no-connects, sheets), refusing when a wire, bus, symbol or sheet crosses the edge or a pin's net or a named net would change.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `annotate_schematic`
Number `?` designators the way eeschema's Tools → Annotate does (first free number in the project, ascending X per sheet instance, numbers reserved across every instance in the file, both places written).
An empty or bare `?` designator takes the prefix of the Reference property, the symbol's other records or its library symbol, else it is reported as `unresolved`.
The units of one multi-unit part share one designator.
Unnumbered units are reported as `unresolved` when a numbered part of the same library item and value, on any of the project's sheets, lacks one of them, since nothing in the file says whether they belong to it.
Separate parts sharing a designator are reported as `unresolved` with a `partial` outcome, or renumbered with `resolve_duplicates`; a shared designator that could be a package is never renumbered.
Annotates one project's instance records (`project`, default the schematic's owner; required on a sheet several projects share).
With `schematic_scope: "hierarchy"` on the project's root it annotates every sheet instance at once, in eeschema's page order, finding duplicates across sheets, in one transaction.
Copperpour's own implementation; kicad-cli has no annotate command.

#### `get_schematic_pin_locations`
Get exact (X,Y) coordinates of every pin on every placed unit, accounting for rotation/mirroring, plus each pin's `orientation_degrees` and `length_mm` and each placement's `mirror_x`/`mirror_y`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`.

#### `batch_get_schematic_pin_locations`
Get pin locations for multiple components in a single file read, with the same fields.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`.

#### `add_component_annotation`
Add or update a custom property supplied as `key` and `value` across every placed unit of a component.
A key named `DNP` is refused: set the native attribute with `edit_schematic_component`'s `dnp`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `group_components`
Add or update a group property across every placed unit of multiple components.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `replace_component`
Replace every placed unit's `lib_id`, clear its sheet-local alias, and preserve and validate its unit number.
Refuse repeated IDs on a selected placement before writing.
Write new definitions in KiCad layout and report the old embedded definition as `removed_lib_symbol` when its last use is replaced.
`update_fields` lists fields that take the new symbol's text, as KiCad's Change Symbol "Update field text": a missing custom field is added from the library, an empty or missing library field and a power symbol's Value stay; reported in `updated_fields`, `added_fields`, `kept_fields`.
Returns `plan_blocked` if the replacement symbol cannot be resolved or prepared.
The install fallback uses the same nickname rule as `add_schematic_component`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.
Also accepts SQLite database-library (`.kicad_dbl`) `lib_id` values, embedding the flattened row symbol and refusing an unusable database library or missing key before writing (`file_not_found`, `malformed_file`, or `plan_blocked`).
When the sheet already embeds that `lib_id`, the embedded copy is reused without reading the database; use `update_symbols_from_library` to re-read the row.

#### `update_symbols_from_library`
Re-embed placed symbols' definitions from their libraries, like KiCad's "Update Symbols from Library", and embed one the sheet lacks (reported in `added`).
Write new and refreshed definitions in KiCad layout.
The install fallback uses the same nickname rule as `add_schematic_component`.
An unresolved entry is listed under `errors` and its embedded definition, if any, is kept.
Refuses a symbol whose pins moved or disappeared (wires attach at pin coordinates) unless `allow_pin_moves` is set.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.
For SQLite database-library (`.kicad_dbl`) symbols, re-reads the row to refresh the embedded definition without changing placed symbols' own field text; an unusable database library or missing key is listed in `errors` and the existing embedded definition is kept.

#### `reset_schematic_field_positions`
Move each symbol's Reference and Value text back to its library anchor, through the symbol's rotation — KiCad's "Reset field text positions".
Repairs sheets whose fields sit at a uniform offset.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `get_schematic_view`
Render a sheet with kicad-cli and return the path to the SVG it wrote, with no image; `render_schematic_png` with `inline` returns the sheet as an image.
The file lands in a temp directory; use `export_schematic_svg` to choose the location.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

### `sch_wiring` · 20 tools
**Purpose:** Wires, net labels, power symbols, junctions, no-connects, pin-to-pin connections.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_wiring.rs`](crates/copperpour-tools-schematic/src/tools/sch_wiring.rs)

#### `add_wire`
Add a wire segment (H or V) between two points.
Refuses coincident endpoints after grid snapping.
Dots the T-junctions this wire forms, and no others.
Returns the wire's `uuid` and the dots it wrote (`junctions_added`).

#### `batch_add_wire`
Add multiple wire segments in a single file read/write cycle.
Writes nothing if any segment has coincident endpoints after grid snapping.
Returns each wire's `uuid` and endpoints (`wires`, input order) and the dots it wrote (`junctions_added`).

#### `delete_schematic_wire`
Delete a wire segment by UUID or by matching start/end coordinates, pruning the junction dots it leaves unjustified.

#### `batch_delete_schematic_wire`
Delete multiple wire segments in a single file read/write cycle, pruning the junction dots they leave unjustified.

#### `split_wire_at_point`
Split a wire at a given point, creating two segments and a junction.

#### `add_schematic_net_label`
Add a net label (`net_label`, `global_label`, or `hierarchical_label`).
Reports `merged_nets` when the added label joins differently named nets.

#### `delete_schematic_net_label`
Delete a net label by `net` name and `x`/`y` position.

#### `rotate_schematic_label`
Rotate one net label, by uuid or by net and position, to a new angle and update its justify direction.
If several labels match by net and position, retry by uuid.

#### `move_labels_by_offset`
Move all labels matching a net name by a given X/Y offset.
Accepts both displayed '/' and stored '{slash}' in net names.

#### `batch_rotate_labels`
Rotate multiple labels, each by uuid or by net and position, in a single file read/write cycle.
A missing or ambiguous label, or a label named twice, refuses the whole batch without writing.

#### `add_power_symbol`
`power_net`, which must not be empty, is written as the symbol's Value, which names the rail.
When a symbol is placed, it is `lib_id` when given, else the one a power symbol on the sheet with that Value and pin role uses (power output for `PWR_FLAG`, power input for rails), else `power:<power_net>`; `lib_id_source` reports which (`argument`, `existing_symbol`, `default`).
The install fallback uses the same nickname rule as `add_schematic_component`.
When a symbol is placed, a `lib_id` without KiCad's power flag is refused as `invalid_argument` before writing.
Named-pin placement also refuses a symbol with the wrong number of pins on `lib_id` if supplied, else `power_net`.
For a custom global rail name, give `lib_id: power:VCC` with the rail name as `power_net`.
Give `reference` + `pin_number` to place a power symbol on a straight outward stub, or `x` + `y` for coordinate placement on the 1.27 mm grid.
`stub_length` defaults to 2.54 mm and must be a multiple of 1.27 mm.
Zero preserves the old on-tip placement and facing-away default rotation.
An explicit `rotation` must be an exact multiple of 90° and wins over automatic orientation; otherwise prefer the library direction where clear.
Obstacles or unresolved pins on the sheet block new stubs with `plan_blocked` and no write; the message points to `x` + `y` at a free point on the net's existing wire.
Both forms report the overlaps the symbol adds in `text_overlaps`, and unmeasured drawing bounds in `bounds_unresolved`.
Reports `merged_nets` when the placed symbol joins differently named nets.
Allocates `#PWR` or `#FLG` across the saved hierarchy of each project that places the sheet, refuses stale sheet instance metadata, and lists unreadable peer sheets in `other_sheets_unreadable`.
Returns `plan_blocked` if the power symbol cannot be resolved or prepared.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `add_no_connect`
Add a no-connect flag (X marker) to an unconnected pin endpoint.

#### `delete_no_connect`
Remove a no-connect flag at a given position.

#### `batch_delete_no_connect`
Delete multiple no-connect flags in a single file read/write cycle.

#### `batch_add_no_connect`
Add multiple no-connect flags in one write.
Marking one MCU's unused pins is routinely 15–20 flags.
Give `positions`, `pins`, or both.
A `pins` entry with a `pin_number` flags that pin; one without flags every pin of the part that nothing is attached to, leaving out `no_connect`-type pins (neither flagged nor listed in `skipped`, since KiCad needs no flag on them), and putting power inputs, power outputs, and pins on a wire with no junction dot in `skipped` with the reason.
A connected pin named in `pins` is listed in `errors`.
If a call with `pins` has errors and nothing was flagged, already flagged, or skipped, it is refused as `plan_blocked` and writes nothing.
Calls with `pins` also refuse (`plan_blocked`) a sheet with an unreadable symbol angle or repeated position records on any placed symbol before writing.
Only `pins` are checked: a position is flagged as given.

#### `add_junction`
Add a junction dot at a point where wires cross or T-intersect; a point that already has one is reported as `already_present` and not rewritten.

#### `batch_add_junction`
Add multiple junction dots in a single file read/write cycle, skipping points that already have one; `added` counts the dots written.

#### `connect_to_net`
Connect a pin to a named net with a short stub and label.
Name the pin (`reference` + `pin_number`) or give its coordinates.
For clearance, `direction: "auto"` tries outward before turning across, and omitting `stub_length` lets the tool try 2.54, 5.08 and 7.62 mm in each direction.
Fixed arguments stay fixed; `stub_length: 0` adds only the label.
Returns the length used, new `text_overlaps` and `bounds_unresolved` for unchecked symbol bounds.
If none clear, writes the first electrically safe stub or refuses with `plan_blocked` if none is safe.
Also refuses a named pin if KiCad would read the wire or label anchor away from its tip.
A missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.

#### `connect_pins`
Connect two pins by reference and pin number.
Prefers routes with fewer crossed symbols, then label and field text runs, then wires, then shorter new wire, and stops at wires already drawn to either pin.
With `detour: true`, three-leg routes whose middle leg lies within 10.16 mm of either pin are ranked alongside the elbows, clearest first; without it the refusal names the option and tries none.
Reports the drawn `path` with the new `wires`, `junctions_added`, and `symbols_crossed`, or `already_connected` with `x` and `y` for verified pin-tip contact, including hidden pins.
Checks saved pin geometry, including legacy angles KiCad can load.
Refuses (`plan_blocked`) unverified contact, repeated position records on any placed symbol, unreadable symbol angles, zero-length or diagonal straight routes, missed pin tips, and joins to other nets (including undotted contacts that only KiCad 11 joins).
It also refuses routes it cannot check on a sheet with a near-axis diagonal wire, without trying detours or naming the option.
Conflict diagnostics use the net's primary name.
A missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.
Its `outcome` distinguishes verified completion, refusal before writing, and an uncertain result that requires inspecting the saved sheet.

#### `add_schematic_connection`
Connect two points by coordinates.
Uses the same routing (without `detour`), `symbols_crossed` reporting, and primary net names in diagnostics as `connect_pins`.
A straight route must be horizontal or vertical in saved coordinates.
Refuses zero-length routes, joins to another net (including undotted contacts that only KiCad 11 joins), and routes it cannot check on a sheet with a near-axis diagonal wire.
A missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.

### `sch_bus` · 4 tools
**Purpose:** Buses, bus entries, and fanning a group of pins out onto a bus.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_bus.rs`](crates/copperpour-tools-schematic/src/tools/sch_bus.rs)

#### `add_bus`
Add a bus segment.
Geometrically a wire; KiCad treats it as a bus, carrying the members named by the bus label (`NAME[1..6]` or `{A B C}`).
Wires join it only through a bus entry.
A diagonal segment (both X and Y deltas > 0.01 mm) returns `invalid_argument` on `x2` (naming `x1`/`y1`/`x2`/`y2`); after argument validation, a schematic read that fails with not-found or invalid UTF-8 returns `file_not_found` or `malformed_file`.

#### `batch_add_bus`
Add multiple bus segments in one file read/write cycle.
After argument validation, a schematic read that fails with not-found or invalid UTF-8 returns `file_not_found` or `malformed_file`.

#### `add_bus_entry`
Add the 45° tick that connects a wire to a bus.
Required — a wire and bus that merely touch are *not* connected.
`x`/`y` are the wire-side end; `direction` picks which corner the tick runs to (`down_right` default, `down_left`, `up_right`, `up_left`).
After argument validation, a missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.

#### `connect_pins_to_bus`
Fan a set of pins onto a bus: wire stub + bus entry + member label per pin.
Bus membership is by name, so the label is part of the connection, not decoration.
Supply exactly one of `bus_y` or `bus_x` (after schema validation, both or neither returns `invalid_argument` on `bus_y`).
After argument validation, a missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.

### `sch_analysis` · 18 tools
**Purpose:** Net connectivity, pin queries, trace paths, orphan detection, layout summary, and wire and component connection checks.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_analysis.rs`](crates/copperpour-tools-schematic/src/tools/sch_analysis.rs)

#### `list_schematic_wires`
List all wire segments with start/end coordinates and UUIDs.

#### `list_schematic_junctions`
List all junction dots with positions and UUIDs.

#### `list_schematic_nets`
List all distinct net names from net labels, global labels, and power symbols.

#### `list_schematic_labels`
List all net, global, and hierarchical labels with positions, net names, types, and UUIDs.
Includes saved shapes for global and hierarchical labels.

#### `get_net_connections`
Get all pins and labels on a named net.
Drawn label attachment uses saved schematic coordinates and KiCad's one-unit allowance.
Returns `malformed_file` if the pin geometry of a placed symbol cannot be resolved.
With `scope: "project"`, pass the saved root to get KiCad's exported pins and sheet instance paths, without labels; a pin on a KiCad 11 pin map adds its `pad`.
In that scope, `through_prefixes` (such as `["R", "FB"]`) goes on through the fitted two-pin parts with those reference prefixes and adds two lists of up to `limit` rows, nearest first, with full counts.
`far_ends` lists the pins reached on other nets, each with the ordered parts on its path; the pins of a part that is not passed are far ends too.
`stopped_at` lists the parts that lead to a net with a power symbol or a power pin, to a net already reached, or to an open end, each with its `reason`; a supply with neither mark is walked like a signal, and so can be one whose symbol is joined to none of its parts on the sheet that draws it.
With `live_schematic: true`, reads KiCad 11's netlist of the open schematic for the whole project, unsaved changes included, without `kicad-cli`; requires `scope: "project"` and rejects `through_prefixes` with `invalid_argument`.
Sets `source` to `ipc` with `sources` (`schematic` and `netlist` as `ipc`) and `source_evidence`; net names are plain (such as `/VPP/MCLR`), a pin shared by several units is listed once, and a non-null `pad` still means a KiCad 11 pin map placed the pin on that pad.
A symbol pin gets `pad: null` when its footprint is found in the project or global library table, no pin map names the pin, and the footprint has pads but none with that pin number (KiCad's export omits it); if the footprint is not found or cannot be read, `pad` is omitted like a normal pin, so a missing `pad` key does not prove the pad exists.
Returns nets with no component pin as empty instead of `stale_target`, and omits changes inside another client's open commit until it ends.
Never falls back to the saved file: returns `unsupported_capability` on KiCad 10, `wrong_document` if the project is not open, `plan_blocked` if KiCad is busy or loading, and `conflict` if a listed sheet or pin is gone before the sheets are read. Other edits between the netlist and sheet reads are not detected.

#### `get_net_connectivity`
Return wires, labels, and T-junction locations for a named net.
A nearby label that KiCad leaves detached does not put the wire on that net.

#### `get_pin_connections`
Get the primary net name at a specific pin using saved-coordinate label attachment.
Global power takes precedence over local power.
With `scope: "project"`, pass the saved root to get KiCad's exported net and all its pins with sheet instance paths, and the `pad` of a pin on a KiCad 11 pin map.
With `live_schematic: true` and `scope: "project"`, reads the live net and its pins from KiCad 11's open schematic, with the same source fields, differences, and refusals as `get_net_connections`.

#### `get_pin_net_name`
Return the primary net name at a specific pin using saved-coordinate label attachment.
Global power takes precedence over local power.
With `scope: "project"`, pass the saved root to get KiCad's exported net and all its pins with sheet instance paths, and the `pad` of a pin on a KiCad 11 pin map.
With `live_schematic: true` and `scope: "project"`, reads the pin's live net name from KiCad 11's open schematic, with the same source fields, differences, and refusals as `get_net_connections`.

#### `get_component_nets`
Get the primary net name for each pin using saved-coordinate label attachment.
Global power takes precedence over local power.
A reference absent from the requested sheet returns `stale_target`.
With `scope: "project"`, pass the saved root to list the component's exported pins, nets and sheet instance paths across units, with each mapped pin's KiCad 11 `pad`.
With `live_schematic: true` and `scope: "project"`, lists the component's live pins and nets from KiCad 11's open schematic, with the same source fields, differences, and refusals as `get_net_connections`.

#### `get_net_components`
Get all components and pins on a named net, using saved-coordinate label attachment.
With `scope: "project"`, pass the saved root to group KiCad's exported pins and sheet instance paths by reference, with each mapped pin's KiCad 11 `pad`.
With `live_schematic: true` and `scope: "project"`, groups the net's live pins by component from KiCad 11's open schematic, with the same source fields, differences, and refusals as `get_net_connections`.

#### `trace_from_point`
Return nearby wires, labels, component pins and junction dots, and the primary net name at the saved coordinate.
An item in `labels_here` need not belong to that net.
Hierarchical sheet pins and no-connect flags are not reported, so an empty `pins_here` does not prove a wire dangles.

#### `find_orphan_items`
Find dangling wire ends, floating labels, junction dots on no wire or bus, and unconnected pin endpoints.
Pins, sheet pins, junctions, and no-connect flags all count as connections.
A nonpositive `tolerance` returns `invalid_argument`.

#### `find_shorted_nets`
Detect accidentally merged nets — distinct net names that KiCad nets together, through a wire path they share or through a name that joins their segments.

#### `find_single_pin_nets`
Find nets that reach at most one pin — often a missing counterpart, an orphan label, or a stub left by a deleted component.
Component pins and hierarchical sheet pins count; a power symbol's own pin names the rail rather than consuming it and does not.
Reports the pin and label counts, and every label kind that named the net.
Read per sheet: a net a global, hierarchical or power label can carry off this one is flagged cross_sheet_unverified.
With `scope: "project"`, pass the saved root to find nets with exactly one exported component pad across all instances, excluding no-connects.

#### `get_connected_items`
Get wires, attached labels, and other components on the given component's nets.
Reports the primary names separately from the attached labels.
A nearby label that KiCad leaves detached is not attached by proximity.
A reference absent from the requested sheet returns `stale_target`.

#### `get_schematic_layout`
Return symbol positions and their drawing/pin bounds.
Optionally include wires, labels, and free-text note bounds.
The overall bounding box still covers symbols only.
Notes that cannot be measured are reported separately from blank notes.

#### `validate_wire_connections`
Check all wire endpoints for floating ends not connected to a pin, label, or another wire.

#### `validate_component_connections`
Check that every non-passive pin has at least one wire or label connected.
Reports unconnected pins.

### `sch_readability` · 13 tools
**Purpose:** Drawing and layout checks and preview-first edits of saved schematic sheets.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_readability.rs`](crates/copperpour-tools-schematic/src/tools/sch_readability.rs)

#### `autoplace_schematic_fields`
Preview clearer Reference and Value positions on a saved sheet, off wires, other text, symbol bodies, pins, pin numbers and no-connect marks.
Hand-placed text is offered only when it collides.
Apply only the individual placements approved against the preview revision.

#### `check_connector_pin_signals`
Report which connector pins show their signal on one saved schematic sheet.
Lists connected pins with no signal evidence as findings.

#### `check_placement`
Report the overlaps `check_schematic_overlaps` finds, placed symbol pin tips off KiCad's nominal 1.27 mm grid, and caller-specified pin pairs that do not share the expected row or column on one saved sheet.
Name symbols whose pin text could not be measured (`pin_text_unresolved`).
Refuses unresolved pin geometry or selectors.
Read-only.

#### `check_schematic_overlaps`
Find collisions using transformed symbol drawings, pins, and label, field and free-text note text.
Report wires drawn through a symbol body, label text, a note, visible power symbol Value text, visible Reference or Value text on ordinary symbols, or a drawn pin name or number, and wires touching a visible pin's lead but not its tip, which KiCad does not connect.
A wire passing over a pin's tip mid-run without a junction dot is not reported as `wire_pin_overlap` (KiCad 10 requires a junction there to connect).
Report label or field text over a drawn pin number or a pin name outside the body, and visible Reference/Value text overlapping its own body or pin stroke.
Name symbols checked using the origin fallback, symbols whose pin text could not be measured (`pin_text_unresolved`), incomplete own-field checks (`field_own_overlap_unresolved`), and notes and text boxes that could not be measured (`notes_unresolved`).
Places labels and pin text at the owning project's text offset and label size ratios, given in `text_ratios`, which says when defaults were assumed.

#### `check_schematic_page_fit`
Check a saved schematic against its inner frame and title block, including labels at the project's text offset and label size ratios, labels, fields, notes, unwrapped text boxes, directive labels and single-line quarter-turn library-symbol graphic text at the project's line thickness and overbar offset ratio, pin text and stacked pin numbers at the project's line thickness, multi-unit reference suffixes from project settings and symbol unit names, pin graphic styles, visible no-connect pins and selected pin alternates at the default pin symbol size and line width, the X over a do-not-populate symbol whose visible pins are plain lines and whose body has no text, rule areas, and PNG images by their whole rectangle.
A symbol on a reused sheet is checked with its Reference and unit in every placement.
Report per-item overflow, intrusion and missing coverage without editing the schematic or changing paper size.

#### `check_schematic_wire_runs`
Report long or indirect branch-free orthogonal wire runs on a saved sheet.
Includes lengths in mm, bends, endpoint status, and electrical net names where known.
Run geometry uses drawn contacts.
Opt in to labels-versus-wires advice for a region or one selected run.
Makes no edits.

#### `compare_schematic_layout`
Score a saved schematic sheet, including undotted wire crossings, wire-to-symbol clearance violations below 0.381 mm, and wires crossing visible Reference or Value text on ordinary symbols or drawn pin names and numbers.
List up to 50 crossings (position and wires) and 50 clearance violations (wire and symbol, or `null` when `bounds_unresolved` is not empty) in `wire_hazard_locations`.
Compare pin connectivity, which bus sheet pins and bus labels the drawn buses join (an edit KiCad joins again only by bus member name may be blocked), primary names, scoped aliases, symbol identity, saved PCB/BOM properties, effective rule-area flags, Component Classes, exported text dependencies, embedded library identity, jumpers, fields (including Description, `ki_keywords`, and `ki_fp_filters`), units, and pins, and selected pin functions and electrical types.
Accepts proven export-neutral edits to unplaced pins or unused secondary-alias unit names.
Refuses different schematic format versions for retained symbols and edits that could affect unresolved exports or Netclass assignments.
Unchanged literal `${KIPRJMOD}/` paths can compare when both revisions prove the same saved project and text-variable context.
Places labels and pin text of both sheets at the text ratios of the project that owns `schematic`, given in `text_ratios`.
Does not write or run KiCad.

#### `exchange_schematic_wires_and_labels`
Preview one wire/label exchange on a standalone saved sheet.
Applying requires the preview revision and acknowledgement of any exact netlist rename.
No batch or hierarchy edits.

#### `find_pin_contacts`
Report visible pins touching on distinct symbols and branch-free pin-to-pin runs shorter than `min_wire_mm` (default 2.54 mm).
Read-only drawing check on one saved sheet.

#### `plan_schematic_cleanup`
Preview net-preserving reroutes and permitted symbol moves on one saved schematic.
Skips edits that introduce undotted wire crossings or wire-to-symbol clearance violations.
Returns a revision, which also covers text ratios the project changes, ordered steps and skip reasons without writing.

#### `plan_schematic_split`
Report which nets an explicit block of placed symbol UUIDs and units would hide or expose on one saved sheet.
Suggest a sheet interface and flag supporting parts left behind.
Read-only advice, not a transfer plan.

#### `preview_block_order`
Preview translations and compact boundary routes for explicit blocks and signal connectors on one saved sheet.
Symbol bounds include multi-unit reference suffixes from project settings and symbol unit names.
Does not write or run KiCad.

#### `preview_block_placement`
Preview placement and wiring for explicitly selected supporting parts around a fixed IC on one saved sheet.
Label-named bypass rails require an explicit supply-pin assignment and saved connections to anchor power-input pins.
Does not write or run KiCad.

### `sch_batch` · 17 tools
**Purpose:** Bulk add, edit, delete, and move schematic elements in one call; add, list, edit and delete free text items; add and list graphic shapes.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_batch.rs`](crates/copperpour-tools-schematic/src/tools/sch_batch.rs)

#### `apply_schematic_cleanup`
Apply `plan_schematic_cleanup` with the same arguments and its `revision`.
Replans one saved sheet with the same crossing and clearance checks, checks pin nets and route joins, then writes once and verifies the result.
An empty plan returns `unchanged: true` without writing.

#### `batch_add_power_symbol`
Tie several pins to one power net.
`lib_id` chooses the power symbol, with the same default, install fallback nickname rule, `lib_id_source` and refusals as `add_power_symbol` when a symbol is placed; each placed symbol reports its saved `lib_id`.
Pins that face the same way, sit on one row and lie within `max_gap` of a neighbour share a bar and one power symbol.
Stacked pins share one symbol; pins already on the rail are skipped.
Unjoined pins get their own stubs and follow `add_power_symbol` orientation and clearance reporting (`text_overlaps` and `bounds_unresolved`).
Reports `merged_nets` when the placed symbols join differently named nets.
A per-pin `rotation` used for unjoined placement must be an exact multiple of 90° or the call refuses before writing; joined bars report ignored overrides in `ignored_rotations`.
`stub_length` must be a positive multiple of 1.27 mm.
Stale or ambiguous selectors refuse the call.
Obstacles and unresolved pin geometry are reported per pin in `errors`, with a `message` that points to `add_power_symbol` at a free point on the net's existing wire.
If all stubs are blocked, nothing is written.
Allocates `#PWR` or `#FLG` across the saved hierarchy of each project that places the sheet, reports `other_sheets_unreadable`, and verifies one file write by readback.
Returns `plan_blocked` if the power symbol cannot be resolved or prepared.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.

#### `batch_connect_to_net`
Connect many pins to a named net by adding labels at each endpoint, oriented away from the symbol body.
`stub_length`, `direction` and `label_type` give `connect_to_net`'s stub and label for every pin in the call.
Skips pins whose stub would join another net or whose wire or label anchor KiCad would read away from the tip, and reports them in `errors`.
If every pin fails, the call is refused as `plan_blocked` with one reason per pin and writes nothing; a missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`.
Labels and wires are deduplicated at their saved positions.
Single read → all edits → single write.

#### `batch_add_schematic_net_label`
Add multiple net labels of any type in a single file read/write cycle, each as `add_schematic_net_label` takes it, such as a sheet's hierarchical labels; a malformed label adds none, `added` is read back with each label's uuid, and `merged_nets` is reported when the added labels join differently named nets.

#### `batch_delete`
Delete multiple schematic items (wires, labels, junctions, components) by UUID (`uuids`) or component reference designator (`references`) in a single file write.
Prunes redundant junctions touched by removed wires.

#### `bulk_move_schematic_components`
Move multiple components by a uniform dx/dy offset in a single atomic write.
Junction dots are re-judged, and a no-connect flag travels with the pin it protects.

#### `batch_edit_schematic_components`
Update fields and the native `dnp` attribute on multiple schematic components in one atomic write.
Set `create_missing: true` to create missing custom fields on every placed unit; built-in fields remain update-only.
A new name wrapped in double quotes then refuses the whole batch as `invalid_argument`; an existing field of that name can still be edited.
Per-field `updated_units` and `created_units` report what happened.
Each edit also accepts `style_from`, `field_placements` and `unit`, as in `edit_schematic_component`, including `hide: true` for fields with inline positions; successful placement entries include saved-file `units` readback.
`style_from` reads the original sheet and a missing or ambiguous source refuses the whole batch.
Absolute positions and `style_from` require a unit selector on a multi-unit target; inspect partial `errors`.

#### `batch_delete_schematic_components`
Delete multiple components by reference designator in a single atomic write.

#### `connect_passthrough`
Add a wire stub and matching net label at a point to route a signal through a region without drawing a full path.
Direction defaults to `auto`.
A missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`, before writing.

#### `add_schematic_text`
Add a text annotation (non-net label) to the schematic at a given position.
Aligns the text against that position with `justify`, per axis and defaulting to `left bottom` as KiCad does; an omitted axis is centred, and `center` centres both.
Takes `bold`, `italic`, `thickness` and `color` for the font.
Style validation returns `invalid_argument` with the affected field.

#### `list_schematic_texts`
List a sheet's free text items, as `add_schematic_text` writes them: uuid, text, position, rotation and font size, with the sheet's revision for `edit_schematic_text` and `delete_schematic_text`.

#### `edit_schematic_text`
Change one free text item's text, position or font size by uuid and revision; only those tokens change.
Refused on a stale revision, or while KiCad holds the sheet or an owning project's root open.

#### `delete_schematic_text`
Delete one free text item by uuid and revision.
Refused on a stale revision, for a member of a group, or while KiCad holds the sheet or an owning project's root open.

#### `add_schematic_shapes`
Add graphic lines, polylines, rectangles and circles in one write, with `set_footprint_graphics`'s shape types and geometry keys, plus stroke style, colour and a sheet's fills.
One bad shape writes none; refused on a stale `revision`, if given, or while KiCad holds the sheet or an owning project's root open.

#### `list_schematic_shapes`
List a sheet's graphic lines, polylines, rectangles, circles, arcs and Bezier curves with uuid, geometry, stroke and fill, and the sheet's revision.
Wires, text and library-symbol shapes are not listed.

#### `batch_place_components`
Place multiple symbols from KiCAD libraries in one write with committed-file readback.
Copies each library Value and Footprint unless that entry explicitly overrides it, preserves every saved hierarchy instance, and preflights stale metadata before any placement.
Reports `joined_pins` per placed part and `merged_nets`, as `add_schematic_component` does.
Set `autoplace_fields` per entry to try clearer Reference and Value positions.
Pass explicit references -- there is no auto-numbering; an omitted reference becomes '?' like an eeschema-unannotated symbol, same as `add_schematic_component`.
With `anchor_pin`, an entry's x/y are where that pin's tip goes instead of the symbol origin, so entries with one y or x line those pins up in a row or column, and the reply reports the saved tip.
With `repeat` (`count`, `dx`, `dy`), an entry places evenly spaced copies and counts a numbered reference up; if one copy is refused, none of that entry's copies is placed.
An `anchor_pin` the unit does not have, one it has at several positions (`ambiguous_target`), or a `repeat` step that snaps to 0 refuses its entry.
An invalid angle (not an exact multiple of 90°), an already held numbered reference, a reserved name or a new name wrapped in double quotes (as for `add_schematic_component`), or a non-string value inside a `fields` object refuses its entry.
Valid entries can still be placed.
If every entry is refused as an invalid argument, the call returns `invalid_argument`.
If the numbered reference check cannot read the in-memory candidate's designators, the entry reports `plan_blocked`.
A symbol that cannot be resolved or prepared reports `plan_blocked` for its entry.
The install fallback uses the same nickname rule as `add_schematic_component`.
A missing schematic returns `file_not_found`, a directory `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing.
When every entry is refused and at least one refusal is not an invalid argument, the call returns `plan_blocked` with the per-entry reasons.
Entries also accept SQLite database-library (`.kicad_dbl`) `lib_id` values, embedding the flattened row symbol (with mapped field visibility and `(show_name yes)` preserved for any library) and reporting an unusable database library or missing key on that entry (`file_not_found`, `malformed_file`, or `plan_blocked`).
When the sheet already embeds an entry's `lib_id`, that embedded copy is reused without reading the database (unless the library is disabled).

#### `batch_connect_pins`
Connect multiple pin pairs by reference and pin number in a single file read/write cycle.
Routes and names net conflicts as `connect_pins` does.
Repeated position records on any placed symbol block routes.
Reports verified pin-tip contacts, including hidden pins, in `already_connected`, new routes in `connected_count` and, with their wires, in `routes`, and refused pairs in `errors`.
Each entry in `routes` also includes `symbols_crossed` naming any symbol bodies the drawn route runs through.
`detour` applies to every pair; `hint` names it when a pair was blocked without it, unless a near-axis diagonal wire on the sheet kept routes from being checked.
If every pair fails, the call is refused as `plan_blocked` with one reason per pair and writes nothing; a missing schematic is `file_not_found`, a directory given as the schematic is `invalid_argument`, and a non-UTF-8, unparseable or non-`kicad_sch` file is `malformed_file`.

### `sch_tables` · 3 tools
**Purpose:** Add, list and edit schematic tables, with symbol cross-references stored as KiCad stores them.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_tables.rs`](crates/copperpour-tools-schematic/src/tools/sch_tables.rs)

#### `add_schematic_table`
Add a table as KiCad's Place > Add Table draws one: `x`, `y`, `column_widths`, `rows` of cell texts and an optional `row_height`, with the border, header line and row and column separators on unless turned off.
A cross-reference such as `${TP4:VALUE}` to a symbol of the design is stored in KiCad's KIID form.
One to a unit whose `(unit_name ...)` cannot be read stays as typed.
On a sheet several projects in one folder share, that needs every project to resolve it to the same symbol; otherwise it stays as typed.
Refused on a stale `revision`, if given, or while KiCad holds the sheet or an owning project's root open; reports the table read back.

#### `list_schematic_tables`
List a sheet's tables with uuid, position, size, column widths, row heights and cell texts, as written (`rows`) and with KIID cross-references shown as references (`display_rows`), and the sheet's revision.

#### `edit_schematic_table`
Replace a table's rows by uuid and revision.
The table keeps its uuid, position, column widths and lines; a kept row keeps its height and cells, and a new row takes the last row's.
Refused for merged or rotated cells, on a stale revision, or while KiCad holds the sheet or an owning project's root open.

### `sch_export` · 11 tools
**Purpose:** Export schematic to SVG/PDF/PNG/netlist, run ERC and set its checks' severities, and synchronize a live PCB.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_export.rs`](crates/copperpour-tools-schematic/src/tools/sch_export.rs) and [`crates/copperpour-tools-design/src/tools/pcb_sync.rs`](crates/copperpour-tools-design/src/tools/pcb_sync.rs)

#### `export_schematic_svg`
Export a schematic to SVG using kicad-cli, with optional monochrome rendering and colour theme.
`output` names the root file; a hierarchy writes one file per sheet beside it and reports every path.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `render_schematic_png`
Render a sheet to PNG: kicad-cli SVG rasterized in-process with deterministic stroke-font rendering.
Returns the path and actual pixel dimensions; `inline` adds base64 content so the caller can inspect its own output.
`region` draws one rectangle of the sheet, in mm, at that width, so its small text can be read; it grows to hold whole any text at least half inside it, cuts other text at its edge, and is returned as drawn.
Rasterization failures return `plan_blocked` before writing the output.
Invalid or inaccessible input and output paths, and reported input-load or missing CLI failures, have typed diagnostics and write no PNG.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `set_visual_baseline`
Capture the current render of a sheet as its visual baseline under the project's `.copperpour/baselines/`, recording the source hash and renderer identity.
If the exported SVG cannot be rasterized, return `plan_blocked` without replacing the baseline.
A missing kicad-cli or a schematic it cannot load has a typed diagnostic.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `compare_visual_baseline`
Re-render at the baseline's width and report pixel drift vs a 2% threshold, with the changed region's bounding box.
"No baseline stored" is an explicit result.
Invalid JSON metadata, a `width_px` that is missing or is not an integer in `1..=4096`, and an undecodable stored PNG return `malformed_file`.
A current SVG rasterization failure returns `plan_blocked`, and a missing kicad-cli or a schematic it cannot load has a typed diagnostic.
A stale-renderer baseline is flagged.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `export_schematic_pdf`
Export a saved schematic to PDF using kicad-cli, optionally monochrome or limited to the root sheet.
Invalid paths, inaccessible input, unavailable output directories, and reported input-load or missing CLI failures have typed diagnostics.
These refusals leave any existing PDF in place.
A child sheet that KiCad 11 refuses is plotted from the project root and reported as `plotted_from_root`.

#### `generate_netlist`
Generate a KiCAD netlist file from the schematic using kicad-cli.
For `format: "spice"` and `"spicemodel"`, `unmodeled_references` lists the parts KiCad wrote without a simulation model, and is empty when every part has one.
Copperpour exports the SPICE netlist; running a simulator is left to the caller.
A child sheet that KiCad 11 refuses is refused naming the project root.

#### `export_netlist_summary`
Return a JSON netlist summary (components, nets, pin counts).
Lists authored names under `nets` and the primary name at each pin.
`include_power: false` leaves out power symbols and flags, and `references` lists only the components named; `component_count` is the number listed, while `nets` stays the whole sheet's.
Does not require `kicad-cli`.

#### `run_erc`
Run the Electrical Rules Check via kicad-cli and return violations at or above `error`, `warning` (default), or `info`.
`output` must name a file in an existing directory.
A schematic load refusal (exit 3) returns `malformed_file` with the CLI diagnostic.
A report that is not in kicad-cli's ERC shape is an error, never zero violations.
Optional `live_schematic` runs KiCad 11's own ERC on the schematic open in the Schematic Editor, every sheet and unsaved changes included, without saving; it replaces the editor's ERC markers, words finding items from the open sheets, returns `wrong_document` if that project is not open there, and is `unsupported_capability` on KiCad 10. Right after a save in the same KiCad session, a `kicad-cli` ERC of the saved file can report more `lib_symbol_mismatch` findings than the live check until the schematic is reopened in KiCad.

#### `set_erc_severity`
Set ERC checks' severities (`error`, `warning`, `ignore`) under `erc.rule_severities` in the `.kicad_pro`, by the check keys KiCad 10.0.6 has or the file already names; only the named keys change, and the reply gives each one's previous and current severity.
Refused while KiCad holds the project.

#### `fix_connectivity`
Scan for near-miss wire endpoints within `snap_tolerance` of a pin/label and snap them into place.
Supports `dry_run`.

#### `update_pcb_from_schematic`
Plan saved schematic hierarchy changes or apply them to the live PCB in one KiCad undo commit.
Defaults to a non-mutating dry run; apply requires its exact plan revision.
Preserves placement, routing, board-only footprints, and footprint artwork.
Carries each linked symbol's DNP, exclude from BOM and exclude from position files (`exclude_from_pos_files`, from the netlist or the saved `in_pos_files`) to its footprint, planning an update when only one of them differs; a multi-unit symbol whose units disagree on one of them is refused as `plan_blocked`.
A footprint linked to any unit of a multi-unit symbol is that symbol's, as KiCad matches it.
A symbol with no footprint assigned is reported under `unassigned_footprints` and the sync proceeds for every other component.
A pin KiCad left unconnected needs no pad, so a keyed header's footprint is synced.
A part whose footprint cannot be placed or rebuilt, lacks a connected pad, or would lose what KiCad's API drops, a zone's lock included, is skipped and listed under `skipped_footprints` in the dry run and the apply, and every other part is still synced; with nothing else to apply, the dry run is a conflict.
A footprint whose update would erase data a newer KiCad added that Copperpour cannot read ("holds data from a newer KiCad") instead refuses the whole apply with `plan_blocked` before `UpdateItems` is sent; the dry run does not detect it.
A footprint the schematic names differently is replaced in place, as KiCad's Update PCB replaces it; a locked one keeps its footprint with a note.
Added and replaced library footprints carry `custom` pad stacks with supported per-layer geometry, custom-shaped layers included.
A pad net change on a net routed copper uses is a `routed_pad_net_change` conflict until `acknowledged_net_changes` names it; the plan moves each via and copper zone whose net leaves the schematic as KiCad's Update PCB does (`copper_net_changes`) and notes those it leaves while a pad keeps the net (no note for a zone on a net whose name starts with a schematic net's name); where no pad keeps it, KiCad removes the net, and the plan moves those vias and zones, and each track and arc on it, to no net (`to` empty; `kind` `track` or `arc` for a track or arc), even when nothing else changes, leaving to KiCad's commit the copper KiCad lists as connected to a reassigned pad, through a zone too, unless it is routed only to pads that take two nets or none; the apply of that plan then reports each named net's routed copper and a DRC of the board under the project's rules.
KiCad moves the copper connected to a pad only when it reaches no pad keeping another net; the apply names the copper still connected to a reassigned pad on its old net (`connected_copper_on_old_net`; when KiCad's pre-commit list joins the pad to a filled zone, only copper chained to the pad's centre by track and arc ends and via centres that meet exactly, layer by layer, is named, and the rest of that list still on the old net is counted per pad in `connected_copper_through_zone` for inspection) and the other tracks left on such an old net when it left the schematic (`track_net_not_in_schematic`); it does not list all copper on an old net, and tracks left on other nets that left the schematic are not named.
When that check cannot run, for example on KiCad before 10.0.1, a `connected_copper_unchecked` note says so; then inspect the board.
When KiCad cannot list a reassigned pad's connected copper, the note is in the dry run too when a track is on a net the schematic does not have, and no track on a net such a pad leaves for another is moved, and the apply is partial when the plan left such a track on a net KiCad removes, whether or not KiCad's commit moved it; KiCad busy for that read refuses the plan.
A footprint no symbol matched, or whose symbol is marked Exclude from board, is kept, and named under `footprints_without_symbols` with its `reason` unless it has the board-only attribute; `delete_footprints_without_symbols` deletes those in the same commit, as KiCad's "Delete footprints with no symbols", and keeps a locked one with a note.
The shared `outcome` distinguishes refused plans from applied work that needs inspection.
If KiCad refuses a command as busy or not ready and confirms the commit was dropped, the sync returns `plan_blocked`.
Added footprints are staged in bounded columns beside the board; a plan that would stage one past KiCad's coordinate limit is refused as `plan_blocked` with a `staging_out_of_range` diagnostic, and no PCB change is sent.
An unresolved commit can block apply with `ipc_outcome_unknown`, including a plan that looks complete only because of staged changes.
Added footprints keep the solder mask of copper whose mask is open; KiCad before 10.0.7 adds that copper without it and lists that in `not_carried` (a later sync does not restore it; Update Footprints from Library on 10.0.7+ does), and skips a replacement with such copper as `unsupported_library_footprint`.
Before KiCad 10.0.7, a planned via net change on a via whose teardrop settings differ from KiCad's defaults refuses the plan with `plan_blocked`, since KiCad's API would reset them.
An `output` folder that cannot be created or written to (permission, read-only file system, or a file in its place) returns `invalid_argument` before planning or applying the sync.

### `sch_hierarchy` · 20 tools
**Purpose:** Sheet files and hierarchical sheets: create a schematic file and set its page
size and title block, add/edit/move/delete/duplicate a sheet, hierarchy and page-numbering
queries, stale symbol instance record repair, moving circuit objects between sheets,
import/add/edit/delete sheet pins, net label renames and moves, pin/label sync validation.
**Source:** [`crates/copperpour-tools-schematic/src/tools/sch_hierarchy.rs`](crates/copperpour-tools-schematic/src/tools/sch_hierarchy.rs)

#### `create_schematic`
Create a new blank `.kicad_sch` schematic file, on A4 unless another paper size is given.
Use `set_schematic_page` to change it later.
Never replaces a file: an existing `path` returns `conflict`.
A `path` that is a folder, names no file or cannot be created, for example in a missing or read-only folder, returns `invalid_argument`.

#### `set_schematic_page`
Set the sheet's paper size (A0–A5, A–E, US Letter/Legal/Ledger) and orientation.
Returns the size in mm — content outside the frame still exports and still nets up, so a too-small page is a silent defect.

#### `set_schematic_title_block`
Set any of a sheet's title-block fields (`title`, `date`, `revision`, `company`, `comment_1`..`comment_9`), which that sheet's `${REVISION}`, `${COMMENT1}` and the like resolve from.
`scope: "hierarchy"` also sets every sheet file below it, each shared file once, in one journaled transaction.
An omitted field is kept and an empty string clears it.
Refused while KiCad holds a target or an owning project's root schematic.
Returns each sheet's block read back and `changed`.

#### `add_hierarchical_sheet`
Insert a hierarchical sheet into a parent schematic, linking it to a child `.kicad_sch` file.
Creates the child file if it doesn't exist, or links to an existing one (multi-instance reuse).
Patches existing symbols' instance paths if the linked file already has components.
In a parent that several projects place, the sheet and those symbols are recorded for each; `sheet.shared_with` lists the other projects' pages.

#### `edit_sheet`
Rename, resize, reposition, or repoint (`Sheetfile`) an existing sheet.
A resize carries the pins on the right and bottom edges and the `Sheetfile` caption with those edges, and pulls a pin past the end of a shrunken edge back to its corner.
`hide_name` and `hide_file` hide (`true`) or show (`false`) the sheet's name and file text, as KiCad's Sheet Properties dialog does; a field left out stays as it is.
When `new_file` repoints a sheet, any symlink, file outside the parent schematic's folder, or unreadable file left behind in the old file's tree stays unchanged and keeps its records.

#### `move_sheet`
Reposition a sheet on the parent canvas without touching any other field.

#### `delete_sheet`
Remove a sheet reference from the parent schematic.
Does not delete the child file.
When no placement of the child file remains after the delete, the call also removes the `(project ...)` symbol-instance record of each project that placed the deleted sheet from that file.
A child file outside the deleted sheet's parent folder is not changed, so its record stays in place.
A symlinked child file is not changed either, and neither is a child whose same-named project record holds a path from a root the project does not list; those records stay in place.
When no placement remains, a child that loads but cannot be read again or patched returns `malformed_file` with its path, and the sheet stays.

#### `duplicate_sheet`
Copy an existing sheet and its child file under a new name/file, offset from the source, with an independent internal UUID.
The symbols in the files below the copy record its paths too. A symlink, a file outside the folder of the parent schematic, or one that cannot be read is left unchanged.

#### `get_sheet_hierarchy`
Recursively walk the sheet tree, returning nested JSON with each sheet's name/file/uuid/position/size/page/pins and its own children.

#### `renumber_sheet_pages`
Walk the whole sheet tree and reassign sequential page numbers in depth-first order, fixing gaps left by delete/duplicate.

#### `repair_instance_metadata`
Repair the placed-symbol instance records that refuse a sheet's writes as `stale_target`: drop the owning project's paths its sheet tree no longer gives the file and other projects' records proven dead, and add the owning project's missing paths.
Projects in one folder that share the sheet are repaired together, with the others listed in `shared_with`.
A record that may belong to another project, such as one in another folder that places the sheet through `../`, is kept and named, and the repair refused unless `drop_projects` names its project.
Each `drop` entry lists the `lost_references` the sheet would no longer hold, and each `keep` entry the `references` at stake.
A dry run by default; apply takes its `plan_revision`.

#### `move_schematic_objects_between_sheets`
Move circuit objects selected by UUID between two single-instance sheets in a saved project.
Keep symbol and pin UUIDs, references, units, and relative geometry.
The same transaction updates matching footprint paths, sheet names and filenames, and renamed nets on the same-named PCB.
When several projects in one folder place both sheets once, every one is checked and updated together, with the others listed in `shared_with`.
Dry run is the default.
Apply requires the dry run's `plan_revision` as `expected_plan_revision` and `kicad-cli` netlist and ERC checks.
See [cross-sheet transfer](docs/CROSS_SHEET_TRANSFER.md).

#### `apply_schematic_split`
Preview or apply a designer-specified split into an existing direct child sheet.
Stage the selected objects, crossing wire cuts, and matching hierarchical ports together.
Requires `kicad-cli` to check the uncut project against the finished split.
Dry run is the default; apply requires its exact `plan_revision`.
Updates the linked project PCB in the same journaled transaction or refuses without writing.
When several projects in one folder place both sheets once, every one is checked and updated together, with the others listed in `shared_with`.

#### `import_sheet_pins`
Scan the child sheet's hierarchical_labels and auto-generate matching pins on the parent sheet block, skipping names that already have a pin — the primary way pins get created.
Optional `side` (`right`, `left`, `top`, `bottom`, default `right`) picks the edge and sets each pin's rotation, which is what KiCad reads the edge from; a `right`/`left` stack runs down the edge, a `top`/`bottom` one across it.
Pins stack after the pin that reaches furthest along that edge, so an existing gap is left alone rather than filled — one pin on the last slot therefore fills the edge, and the refusal says so rather than suggesting a resize.
An occupied slot is never written over, including one held by a pin whose rotation names no edge or one the sheet shrank away from.
The whole import is planned and validated before anything is written, and refused entire — nothing written — if it would run past a corner, because KiCad clamps such a pin back onto the box.

#### `add_sheet_pin`
Manually add a single pin to an existing sheet block.
Optional `side` (`right`, `left`, `top`, `bottom`) selects the edge by writing the rotation KiCad reads it from, and makes the call validate `x`/`y` against that edge on both axes, corners included — an off-edge position is refused rather than written and then relocated by KiCad on load.
Omitting `side` keeps the previous behavior: rotation `0` and no position check.
`x`, `y`, and `side` in the response are read back off the saved pin.

#### `edit_sheet_pin`
Rename a pin, change its electrical type, reposition it along the sheet border, or move it to another edge with the optional `side` (`right`, `left`, `top`, `bottom`).
`side` is judged against the position the pin ends up with, so `side` and `x`+`y` in one call are checked together.
Without `side`, `x`+`y` on another edge turns the pin to that edge (`changed_fields` includes `side`); on its own edge or a corner of it the pin keeps its side; on a corner of two other edges it takes the first of `right`, `left`, `top`, `bottom`.
`changed_fields` names only what actually differs — restating the side a pin already has is an honest no-op that writes nothing — alongside `requested_fields` and the `pin` read back off the file.

#### `rename_schematic_net_label`
Rename a net label in place, by uuid or position, or every label of a net on a sheet or down the hierarchy with its sheet pins; refuses a rename that joins or splits nets unless allowed.
Every project in a renamed sheet's folder or above it that places the sheet is checked, and `shared_with` lists the root schematics of the others.

#### `move_schematic_label`
Move one saved KiCad label by UUID to an absolute position in mm, carrying its fields without moving wires or changing the label's settings.

#### `delete_sheet_pin`
Remove a single pin without touching the rest of the sheet.

#### `validate_sheet_pins`
Read-only.
Walk the sheet tree and report unmatched hierarchical labels/pins and stored pin positions inconsistent with their rotation-selected edge or its span.
Geometry findings identify the pin, stored position, expected edge and recovery action; no pins are repaired.

---

## PCB

After an unresolved live commit, reads remain available but writes on that
endpoint can return `ipc_outcome_unknown`. Inspect the live board before
repeating any change. See [IPC recovery](docs/TROUBLESHOOTING.md#ipc-operation-returned-ipc_outcome_unknown).

### `pcb_board` · 16 tools
**Purpose:** Board outline, page, title block, layers and their names, physical stackup, mounting holes, SVG logo import.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_board.rs`](crates/copperpour-tools-pcb/src/tools/pcb_board.rs)

#### `set_board_size`
Set a rectangular board outline of the given dimensions on the Edge.Cuts layer.
Replaces every board-level line segment on Edge.Cuts, line-drawn cut-outs and notches included, and reports `replaced_segments`; refuses, before writing, when Edge.Cuts holds any other shape, or on a saved file text or a text box (change the outline with `replace_board_outline`, or clear it with `delete_graphics` first).
With no pending commit, a busy or not-ready live editor before the write gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `get_board_info`
Return metadata about the PCB: title, revision, company, paper size (with `paper_size_mm` dimensions on a custom User size) and orientation (`portrait`), `layer_count`, `copper_layer_count`, and `net_count`.
`board_source` selects auto/live/saved; once KiCad identifies the exact board, live query failures are returned.
`source`, per-domain `sources`, and `source_evidence` disclose the observation.
On an open board the page settings come from KiCad 11 (`sources.paper` is `ipc`); KiCad 10 has no command for them, so they come from the saved file (`saved_board`), or are null when it cannot be read (`unavailable`).

#### `set_board_title_block`
Set any of the board's title-block fields — `title`, `date`, `revision`, `company`, `comment_1`..`comment_9`, which `${TITLE}`, `${REVISION}`, `${COMMENT1}` and the like resolve from.
An omitted field is kept and an empty string clears it.
Writes the open board over IPC (KiCad 10.0.1+, else `unsupported_capability`, never a file fallback), unsaved and without an undo step, or the saved file when KiCad does not hold it.
Returns the block read back, `changed` and `source`.
A busy or not-ready live editor before the write gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `set_board_page`
Set the paper size (A0–A5, A–E, USLetter, USLegal, USLedger, as `set_schematic_page` offers) and orientation of a board KiCad does not hold open, in its saved file; nothing on the board moves.
The `(paper …)` token is replaced, or inserted after `(general …)` on a board without one, as KiCad writes it.
KiCad 10 has no page-settings command, so a board KiCad holds open is refused with `unsupported_capability` (use File > Page Settings, or close the board).
Returns `paper` and `paper_size_mm` read back from the file, as `get_board_info` reports them, with `portrait` and `changed`.
A busy or not-ready live board lookup gives `plan_blocked` without a file fallback.

#### `get_board_extents`
Return the box enclosing the board's items, footprint text excluded.
Reads the live board where it can (`board_source`); a saved-file answer names what it could not measure, and a live answer names each item class KiCad would not list (generators on KiCad 10, plus tables before 10.0.7).

#### `get_layer_list`
Return enabled layers with `name`, `display_name`, `display_name_source`, and a `copper` flag.
The ordinal `id`, `type`, and optional `user_name` come from the saved board.
IPC-first so unsaved stackup changes are visible; `board_source` (`auto`/`live`/`saved`) selects the board state and `sources` identifies each part's origin.
If a live name lookup fails without losing IPC, the canonical name is marked `derived`.

#### `get_board_stackup`
Read the physical stackup of the board KiCad holds open: each layer's type, thickness and material, dielectric εr and loss tangent, the copper finish, impedance control, edge settings, and the board thickness KiCad computes from the stack.
On KiCad 11, a layer with a specified color also has `color`: its name, or `#RRGGBBAA` for a custom one.
`findings` lists unspecified fabrication values and, given `expected`, every value that differs from it.
Live only and read-only; changes are made in Board Setup, or by `set_board_stackup` on a closed board.

#### `set_board_stackup`
Replace the physical stackup of a board KiCad does not hold open: copper thicknesses (or ounces, read as KiCad reads `oz`), each dielectric's type, thickness, material, εr and loss tangent, solder mask color, thickness, material, εr and loss tangent, silkscreen color and material, finish and impedance control.
Mask and silkscreen settings apply to both enabled sides.
Omitted values keep each side's settings, else KiCad's defaults.
Mask εr and loss tangent require a material on each enabled mask layer.
The board thickness written is the stack's sum.
Accepts KiCad 10's empty new-project stub by synthesizing its default `(layers)`, `(general)`, and `(setup)` blocks.
kicad-cli loads and saves a copy first, and the write is refused unless KiCad reads back every value, or with no kicad-cli.
Does not change the copper-layer count.

#### `add_layer`
Add a new inner copper or technical layer to the board stack, under the id KiCad gives its name; `layer_type` defaults to `signal` on copper and `user` elsewhere.
When a valid KiCad board omits `(layers)`, synthesizes KiCad 10's default 2-layer table before inserting.
Rejects a layer the board already has, a type KiCad does not give the layer, `Rescue`, which KiCad drops at its next save, and a non-canonical layer name — KiCad refuses to open a board containing one.
Use the canonical name and pass your own label as its user name.
Inner copper comes in pairs: `layer_names` adds several layers in one write (e.g. `In1.Cu` and `In2.Cu`) and answers with `added_layers`, and a call that would leave an odd copper count, which KiCad saves into a file it cannot open again, or inner copper other than `In1.Cu`..`In<N-2>.Cu`, is refused.
New copper goes into the leading copper run before `B.Cu`, where KiCad writes it.

#### `set_active_layer`
Return `unsupported_capability` without writing: active layer is editor-session state and the bundled stable KiCad IPC protocol exposes no supported mutation/readback.

#### `add_board_outline`
Add a rectangular Edge.Cuts outline with sharp or circular rounded corners, identically over IPC and file fallback.
Over IPC the outline is one KiCad commit that Copperpour asks KiCad to drop if it rejects a primitive.
Appends — clear the old edges with `delete_graphics` first.
With no pending commit, a busy or not-ready live editor before the write gives `plan_blocked` without a file fallback.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `replace_board_outline`
Replace the board's own Edge.Cuts shapes with contours of lines and arcs (`start`, `mid`, `end` in mm), outlines and cut-outs alike, each closed by itself or by footprints' Edge.Cuts lines and arcs its end meets, as a card edge's; each contour lists the references of the footprints that close it.
The default dry run lists what would go and returns a `plan_revision`; apply takes it as `expected_plan_revision`.
Refuses, before writing, a joint whose points differ, a line or arc of 0.001 mm or less, primitives that cross or touch other than at their shared joint, and any plan while a footprint's Edge.Cuts cannot be placed.
One KiCad commit on a live board, else the saved file; read back either way.
Arcs are written the way KiCad stores them, so `start` and `end` may read back swapped and `mid` may be the arc's halfway point.
With no pending commit, a busy or not-ready live editor blocks the plan or write as `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `delete_graphics`
Delete board graphics (lines, rects, arcs, circles, polys, curves, text, textboxes, dimensions) matching a UUID/layer/type filter (`shape` is a KiCad 11 ellipse); `dry_run` lists them instead.
A busy or not-ready live editor before deletion gives `plan_blocked`.
So does a live deletion (not `dry_run`) whose filter matches a graphic KiCad lists without an identifier, and then nothing is deleted.
On the saved board, a missing file is `file_not_found`, a directory or empty path is `invalid_argument` on `board`, and a non-UTF-8 file is `malformed_file`.
An unresolved commit can block live deletion with `ipc_outcome_unknown`, even when the filter finds no matches while a commit is unresolved.

#### `add_mounting_hole`
Add an NPTH mounting hole footprint at the specified position, under the MountingHole library name stock KiCad 10 ships for that drill; a drill with no shipped footprint is refused.
A busy or not-ready live editor before placement gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.
Copper whose solder mask is open keeps its mask and own margin; KiCad before 10.0.7 places it without the mask and lists that in `not_carried`.

#### `import_svg_logo`
Import an SVG file as filled silkscreen/copper artwork (curves flattened to polygons).
`width_mm` sets the width in mm of the SVG's viewport, whatever its units, and `x`/`y` its top-left corner; paths keep their SVG transforms and viewBox mapping.
Each path paints by its `fill-rule`, holes cut into their outline.
A path is refused if a contour crosses itself or has touching lobes that do not form an outline and an opposite-winding hole, or if its contours cross, overlap or coincide and it is not `nonzero` with one winding.
An SVG file that cannot be read returns `file_not_found`, and one that is not UTF-8 text or does not parse as SVG returns `invalid_argument` on `svg`; both leave the board untouched.
When it edits the saved board file, a missing board returns `file_not_found`, a directory `invalid_argument` on `board`, and a non-UTF-8 board `malformed_file`, and nothing is written.
With no pending commit, a busy or not-ready live editor before the write gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `set_board_layer_name`
Set the user name of a layer the board has, as Board Setup > Board Editor Layers does, on a board KiCad does not hold open: `(39 "User.1" user "Fab Drawing")`.
A layer given its own name, such as `User.1`, gets no user name, as KiCad writes it.
kicad-cli loads and saves a copy first, and the write is refused unless KiCad's save gives the layer the name and no other layer shows it, or with no kicad-cli.
KiCad shows a technical layer without a user name under its standard name, `Eco1.User` as `User.Eco1`, so `Eco1.User` named `Eco1.User` is refused, or changes nothing if it has no user name.
Also refuses a layer the board does not have and an empty name.
The written board is read back.
KiCad 10's IPC API cannot name a layer, so a board KiCad holds open is refused, or one its lock file marks open.
Returns `user_name`, `previous_user_name` and `changed`.

### `pcb_text` · 8 tools
**Purpose:** Add, list and edit board text, footprint reference/value fields and custom fields, and place KiCad's board stackup table.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_text.rs`](crates/copperpour-tools-pcb/src/tools/pcb_text.rs), [`crates/copperpour-tools-pcb/src/tools/board_stackup_table.rs`](crates/copperpour-tools-pcb/src/tools/board_stackup_table.rs)

#### `list_board_texts`
List board-level text items with their UUID, raw text (including any `${VARIABLE}`), board-absolute position, angle, glyph size, thickness, font face, layer, alignment, and KiCad's bounding box.
Live only.
A busy or starting editor gives `editor_unavailable` on board lookup and `plan_blocked` on subsequent reads.
After board lookup, a KiCad build without the command gives `unsupported_capability`.

#### `edit_board_text`
Move, rotate, resize, re-layer, re-word or restyle (`mirrored`, `horizontal_alignment`, `vertical_alignment`, `bold`, `italic`, `keep_upright`, `knockout`, `locked`, `font`) one board-level text item in place by UUID, preserving every property not named (font face, non-square size, raw variable text).
`mirror: "auto"` sets `mirrored` from the side of the layer the text ends on.
Refuses when the live text has lost a text variable the saved board holds.
`locked: false` gives `plan_blocked` for a text in a locked group; unlock the group in KiCad first.
One undo step; fresh readback, and a property KiCad did not take is an error.
Live only.
Busy or not ready before a change stands gives `plan_blocked`.
An unreadable text gives `stale_target`, and after board lookup a KiCad build without the command gives `unsupported_capability`.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

#### `list_footprint_fields`
List the reference, value and other fields of one or every placed footprint with board-absolute position, absolute angle, glyph size, thickness, layer, visibility, alignment, and KiCad's bounding box.
Live only.
A busy or starting editor gives `editor_unavailable` on board lookup and `plan_blocked` on subsequent reads.
When the named footprint's inventory cannot be read the result is `plan_blocked`, and after board lookup a KiCad build without the command gives `unsupported_capability`.

#### `edit_footprint_field`
Move, rotate, resize, hide/show, re-layer or restyle (`mirrored`, `horizontal_alignment`, `vertical_alignment`, `bold`, `italic`, `keep_upright`, `knockout`, `locked`, `font`) a placed footprint's reference or value field in place, preserving every property not named.
`mirror: "auto"` sets `mirrored` from the side of the layer the field ends on.
One undo step; fresh readback, and a mismatch is an error.
Live only.
Busy or not ready before a change stands gives `plan_blocked`.
A check that could not complete gives `plan_blocked`, an unreadable field `stale_target`, and after board lookup a KiCad build without the command gives `unsupported_capability`.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

#### `set_footprint_field_style`
Set the glyph size, stroke thickness, layer, visibility or mirror flag of the reference or value field on the named footprints, or on every footprint: the repair for fields below a minimum text thickness, or every Reference onto its side's Fab layer at once.
`layer` is named as on a front-side footprint; a back-side footprint gets the flipped layer.
Live in one undo step when KiCad holds the board, otherwise (size and thickness only) a revision-checked edit of the saved file (`source` says which).
Lists each field's values before and after from a fresh readback.
Busy or not ready before a live change stands gives `plan_blocked` without falling back to the file.
An unreadable named field gives `stale_target`, and after board lookup a KiCad build without the command gives `unsupported_capability`.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

#### `add_stackup_table`
Place KiCad's 7-column physical stackup table (`Layer Name`, `Type`, `Material`, `Thickness`, `Color`, `Epsilon R`, `Loss Tangent`) on an enabled board layer with English headers and values matching `Build_Board_Stackup_Table`.
Static snapshot (does not auto-update when the stackup changes later).
Accepts `board`, `layer` (refuses `Rescue`), `x`, `y` (mm), and optional `units` (`mm` or `mils`, default `mm`).
Places live over IPC on KiCad 10.0.7+ (older releases return `unsupported_capability` without modifying the file), edits the saved board only when KiCad does not hold it open, and reads the table back before reporting success.

#### `add_board_text`
Add a silkscreen or fabrication text string to the board.
A busy or starting editor before the write gives `plan_blocked`; Copperpour does not fall back to the file.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `set_footprint_field`
Add or update a custom field (LCSC, MPN, …) on a placed footprint via KiCAD IPC.
Refuses the mandatory fields; a new field is hidden by default and sits on the footprint's Fab layer.
One undo step; the response is a fresh read-back.
A `reference` no footprint carries, an empty `reference`, or a `reference` several footprints share returns `invalid_argument` on `reference`.
It also returns `plan_blocked` when KiCad's list of footprints or a field of the footprint cannot be read, when the footprint owns groups, has no KIID or definition, or has two fields with the requested name, or when the edit would erase data from a newer KiCad that Copperpour cannot read.
Busy or not ready before a live change stands gives `plan_blocked`.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

### `pcb_rule_areas` · 2 tools
**Purpose:** Create and manage KiCad rule areas (keep-out zones), and keep-outs round fastener holes.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_board_rule_area.rs`](crates/copperpour-tools-pcb/src/tools/pcb_board_rule_area.rs)

#### `add_rule_area`
Add a KiCad rule area (keep-out zone) on one or more enabled copper layers (`F.Cu`, `B.Cu`, `In1.Cu`..`In30.Cu`, or `*.Cu`) from `points` or `rect`, with keepout flags (`keepout_tracks`, `keepout_vias`, `keepout_pads`, `keepout_copper_pours`, `keepout_footprints`).
Live only: creates a typed `ZT_RULE_AREA` in one KiCad commit, verifies readback by KIID, and refills copper zones afterward.
Explains the Freerouting subset: straight, netless rule areas on copper layers with whole-micrometre vertices; pour/pad/footprint-only areas are left out of the DSN and enforced by refill and DRC; enabled placement, cutouts and arc edges remain unsupported.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `add_fastener_keepouts`
Add keep-out rule areas round fastener holes or points: one regular polygon per centre in `centers`, round a circle of `diameter_mm` or of a named `fastener` (ISO 7045 pan head, ISO 4762 socket head or ISO 7089 washer, M2 to M4, at the standard's maximum) plus `clearance_mm`.
Vertices and edges never fall inside the circle; the vertex count is the smallest within `max_error_mm` (default 0.005 mm), on whole micrometres.
Caller-chosen `layers` and `keepout_*` flags (default: tracks, vias and pours disallowed).
The default dry run returns the polygons and a `plan_revision`; apply takes it as `expected_plan_revision`.
One KiCad commit on a live board, read back by KIID and refilled; else one write of a saved KiCad 10 board, read back.
Refuses names already on the board.
With no pending commit, a busy or not-ready live editor before the write gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

### `pcb_components` · 20 tools
**Purpose:** Place, refresh, move, rotate, flip, align, duplicate and repair PCB footprints; inspect pads; inspect and edit a placed footprint's graphics and 3D models.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_components.rs`](crates/copperpour-tools-pcb/src/tools/pcb_components.rs)

Live `move_component`, `rotate_component`, `set_component_placements`, `align_components`, and `repeat_layout` can [drop footprint unit metadata before KiCad 10.0.8](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit).

After a flip, KiCad can return old pad outlines. If an outline misses a centred
pad's live position, the copper check returns `plan_blocked` even on a dry run
or with `allow_copper_conflicts`. Save and reopen the board in KiCad before
retrying. This test misses stale outlines for off-centre pads and outlines
that still cover the pad's position.

#### `place_component`
Place a footprint on F.Cu or B.Cu through live KiCAD IPC when reachable, or use a revision-aware file fallback when no KiCAD process can hold the board open.
The live path carries the library's 3D models, attributes, description and `custom` pad stacks with supported per-layer geometry, custom-shaped layers included.
B.Cu placement uses KiCad's native flip (10.0.6+); for a custom stack it reads the enabled copper-layer count and keeps only those layers before the flip.
If that read fails, placement stops before creating a footprint.
A pre-6.0 `(module …)` footprint is upgraded in a private copy with `kicad-cli fp upgrade`.
The fallback preserves complete footprint content and rejects duplicate references.
A busy or not-ready live editor before placement gives `plan_blocked` without a file fallback.
An unresolved commit can block the live write with `ipc_outcome_unknown`.
When only the 3D models of a confirmed live placement cannot be read back, the call succeeds with `models: null` and a `warning`.
A live placement returns the footprint's `kiid`.
When it is not confirmed what the board holds of the new footprint, such as after a B.Cu flip that does not read back or a failed flip whose footprint could not be removed again, the answer is `mutation_outcome_uncertain`.
A new footprint renamed or gone before the B.Cu flip gives `stale_target`; a renamed one is removed again.
Copper whose solder mask is open keeps its mask and own margin; KiCad before 10.0.7 places it without the mask and lists that in `not_carried`.
The fallback writes it with its mask, and on B.Cu flips it with its mask.

#### `move_component`
Move a placed footprint through live KiCad IPC when reachable, or use a revision-aware closed-board file fallback.
A locked footprint returns `plan_blocked`, including in `dry_run`.
Pass `include_locked: true` to proceed while preserving the lock.
On a live board it first refuses (`plan_blocked`) a move that would put a pad on a via, track or arc of another net; `allow_copper_conflicts` overrides conflicts but not missing or unreadable inventories or stale outlines detected above, `dry_run` only reports, and the file fallback reports the check as `not_run`.
A busy or not-ready live editor before the move gives `plan_blocked` without a file fallback, and so does KiCad refusing the move, with nothing applied.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `rotate_component`
Set a placed footprint's absolute rotation through live KiCad IPC when reachable, or use a revision-aware closed-board file fallback that updates child angles.
A locked footprint returns `plan_blocked`, including in `dry_run`.
Pass `include_locked: true` to proceed while preserving the lock.
On a live board it first refuses (`plan_blocked`) a rotation that would put a pad on a via, track or arc of another net; `allow_copper_conflicts` overrides conflicts but not missing or unreadable inventories or stale outlines detected above, `dry_run` only reports, and the file fallback reports the check as `not_run`.
A busy or not-ready live editor before rotation gives `plan_blocked` without a file fallback, and so does KiCad refusing the rotation, with nothing applied.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `set_component_placements`
Set X/Y positions and absolute rotations for multiple existing footprints atomically, using one live KiCad update and one undo step or one revision-aware closed-board write.
If any target is locked, the whole batch returns `plan_blocked`, including in `dry_run`.
Pass `include_locked: true` to proceed while preserving the lock.
On a live board it first refuses (`plan_blocked`) the whole batch if a moved pad would land on a via, track or arc of another net; `allow_copper_conflicts` overrides conflicts but not missing or unreadable inventories or stale outlines detected above, `dry_run` only reports, and the file fallback reports the check as `not_run`.
With no pending commit, a busy or not-ready editor before the live batch is applied gives `plan_blocked`, and so does KiCad refusing the batch, with nothing applied.
`ipc_outcome_unknown` means the result could not be established (a lost reply, an unconfirmed rollback, a failed readback after publish or an unresolved earlier commit): inspect the live board first.

#### `flip_component`
Set a placed footprint to F.Cu or B.Cu.
On a board open in KiCad 10.0.6+, uses KiCad's native FlipItems IPC command, including the 3D-model transform.
Falls back to a revision-aware file edit only when no live KiCad holds the board; an older reachable KiCad returns `unsupported_capability`.
The file path refuses unsupported 3D-model geometry.
Optional `kiid` chooses one of several footprints sharing a reference, or one whose reference is empty.
A locked footprint returns `plan_blocked`, including in `dry_run`.
Pass `include_locked: true` to proceed while preserving the lock.
On a live board it first refuses (`plan_blocked`) a flip that would put a pad, mirrored onto the other side, on a via, track or arc of another net; `allow_copper_conflicts` overrides conflicts but not missing or unreadable inventories, `dry_run` only reports, and the file fallback reports the check as `not_run`.
When KiCad still answers a pad as before an earlier flip (its padstack presence contradicts its layers, or its outline misses a centred pad; until the board is reopened), the flip cannot be checked and gives `plan_blocked`.
A busy or not-ready live editor before the flip gives `plan_blocked` without a file fallback.
A side read during an unresolved commit cannot confirm an already-completed flip (`ipc_outcome_unknown`).
The file path flips copper whose solder mask is open with its mask and margin, as KiCad does; a graphic layer list KiCad does not write is refused as `malformed_file`, and an item it cannot mirror (an ellipse, a Bézier curve, a text box, a rule area, a custom pad, a 3D model it would have to move) as `plan_blocked`.

#### `delete_component`
Remove a footprint from the board via KiCad IPC.
Refuses a locked footprint (`plan_blocked`) without deleting it unless `include_locked: true` is passed.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when busy or not ready before deletion, when the board's footprints cannot be read in full, or when KiCad refuses the delete.
A `reference` that no footprint or several footprints carry is `invalid_argument`, and a footprint KiCad no longer holds is `stale_target`; nothing is deleted in any of these cases.
`ipc_outcome_unknown` means KiCad took the delete but its reply or the readback does not prove the result.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `edit_component`
Change a placed footprint's value, lock, DNP, BOM and position-file exclusions, or rename a board-owned footprint in place (`new_reference`, optional `kiid`), in one KiCad undo step, read back.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when KiCad is busy or not ready before a live change stands.
An empty `reference` without `kiid`, a `reference` no footprint carries, or a shared `reference` whose footprints have no distinct KIIDs to choose by returns `invalid_argument` on `reference`; a shared `reference` with distinct KIIDs returns `ambiguous_target`.
It also returns `plan_blocked` when KiCad's list of footprints cannot be read in full, the footprint has no KIID or no editable reference or value field, the edit would erase data from a newer KiCad that Copperpour cannot read, or KiCad refuses a request with a status that explains it (for the update itself, only after a fresh read shows the footprint unchanged).
`locked: false` also gives `plan_blocked` for a footprint in a locked group; unlock the group in KiCad first.
Nothing is applied in any of these cases, and a lookup with no property to edit gives the same refusals.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

#### `repair_corrupted_footprints`
Dry-run and atomically repair anonymous layerless pads that replaced footprint drawing shapes.
Restores the affected shapes from the registered library while preserving live placement, identity, pad nets and non-shape children; back-side footprints mirror library pads and drawing shapes onto back layers using the board's copper layer stack inside the same checked commit.
Apply requires the dry-run revision and is one KiCAD undo commit.
A busy or not-ready live editor before the repair gives `plan_blocked`.
Apply can return `ipc_outcome_unknown` if an unresolved commit makes the live footprint inventory uncertain, even for an empty plan.
Restored copper whose solder mask is open keeps its mask and margin; KiCad before 10.0.7 drops the mask, listed in `not_carried`.
Footprints that share a reference are each rebuilt from their own placement and library entry; a footprint whose KIID is missing, nil or shared with another board item gives `ambiguous_footprint_kiid` before anything is written.

#### `find_component`
Find a footprint by reference designator and return its position and KIID; optional `kiid` chooses one of several footprints sharing a reference.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when KiCad is busy or not ready.
A `reference` no footprint carries (including `""` when no footprint has an empty reference) or a shared `reference` whose footprints have no distinct KIIDs to choose by returns `invalid_argument` on `reference`; a shared `reference` with distinct KIIDs returns `ambiguous_target`, and a `kiid` that is not on the board or belongs to another reference returns `stale_target`.
It also returns `plan_blocked` when KiCad lists several footprints with the requested `kiid`.
An empty `reference` finds the one footprint that has an empty reference.

#### `update_footprints_from_library`
Plan or atomically apply KiCad's Update Footprints from Library operation to placed footprints on the live board.
Defaults to a non-mutating dry run; apply requires its exact plan revision.
Preserves supported placed-instance state and pad nets, except [unit metadata before KiCad 10.0.8](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit).
Field text, fabrication attributes and clearance overrides (solder mask/paste margins, zone connection and copper clearance) are kept unless reset_text_content, reset_fabrication_attributes or reset_clearance_overrides is set.
Skips a footprint whose library entry can't be resolved, read or carried (unsupported library clauses included: footprint groups, copper zones, duplicate properties, font faces, hatch fills, `fp_text_box`, dimensions, arc-bearing polygons/custom primitives and unsupported padstack clauses), or that owns a group, listing each in `skipped_footprints` and counting it in `coverage.skipped_footprint`, and refreshes the rest; refuses the run if a footprint's groups can't be read from the live board.
A footprint whose update would erase data a newer KiCad added that Copperpour cannot read refuses the whole run as a `conflict` before `UpdateItems` is sent, instead of being skipped.
Carries supported pad drill offsets, pad clearance, chamfers, trapezoids, unconnected annular-ring modes, footprint private layers and graphic stroke line styles (`default`, `solid`, `dash`, `dot`, `dash_dot`, `dash_dot_dot`).
For `custom` pad stacks, compares and verifies supported geometry, custom-shaped layers included, on each board copper layer, remapping layers for back-side footprints, where custom pad primitives are mirrored as KiCad's flip mirrors them.
Reports the shared `outcome`; after an uncertain apply, inspect the listed footprints before retrying.
When the board gate refuses before planning, the error carries `error.kind`; a busy or not-ready KiCad that refuses a planning read, `BeginCommit`, or `UpdateItems` or the publishing `EndCommit` when it then acknowledges the drop gives `plan_blocked`.
Recognizes rotated line, circle, arc and polygon coordinates as KiCad represents them after a save and reopen.
Compares a rectangle whichever way its corners are given, and takes a text or custom field within 3 nm of its place as being there, because KiCad 11 sorts the corners and rounds text positions.
Plans and verifies pads after KiCad's own nanometre rounding; plans rule areas on KiCad 11 after it too, but verifies them exactly.
Apply can return `ipc_outcome_unknown` if an unresolved commit makes the live footprint inventory uncertain, even for an empty plan.
Carries copper whose solder mask is open with its mask and margin, and plans a changed mask or margin as a `graphics` change; on KiCad before 10.0.7 such a footprint is skipped as `unsupported_library_footprint`.
Ignores the inherited child lock flag on pads when comparing library definitions and verifying readback, while still preserving and verifying the footprint's own lock; the plan revision is `footprint-refresh-plan-v9`, so older revisions return `stale_plan_revision`.

#### `list_board_footprint_graphics`
List the graphic items inside a footprint placed on the board — silkscreen, fabrication, and courtyard artwork — with the UUID needed to edit one.
Points are footprint-local millimetres; `coordinates` `board` gives board-absolute ones.
Reports `editable`, plus `outlines` and `holes` for polygons.
Copper on F.Cu or B.Cu whose solder mask is open reports `solder_mask` true, and `solder_mask_margin_mm` when it sets its own margin; KiCad reports the mask from 10.0.7.
Requires KiCAD running with the board open; returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), `plan_blocked` when KiCad is busy or not ready, and `invalid_argument` when no footprint has `reference`.

#### `edit_board_footprint_graphic`
Replace the vertices of a single-outline polygon inside a placed footprint, selected by UUID, without re-placing the part.
Anything with multiple outlines or holes is refused by name rather than flattened.
Keeps a last point that repeats the first.
Reports the number of points KiCad holds after the edit, or `mutation_outcome_uncertain` if that readback fails.
Requires KiCAD running with the board open; returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), `plan_blocked` when KiCad is busy or not ready before the edit or the graphic cannot be edited as asked, and `invalid_argument` when no footprint has `reference`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `set_placed_footprint_models`
Inspect, append, replace, or remove one exact indexed 3D-model entry on a placed footprint through live KiCad IPC.
Mutations require the latest inspection revision, update the complete parent footprint in one undo step, preserve unrelated entries, and return fresh readback.
`rotation_degrees` uses the file/API sign (opposite of KiCad's 3D model dialog).
There is no open-board file fallback.
A busy or starting editor returns `editor_unavailable` for a refused read after board identification or when an edit rejection is followed by unchanged readback and no unresolved commit.
An out-of-range `model_index` returns `invalid_argument` after the revision check.
An unresolved commit can block an edit with `ipc_outcome_unknown`; a staged model list cannot prove success.

#### `get_component_pads`
Return live board-space pad positions, layers, and net assignments for a named footprint.
Skip empty references and report `preflight_refusal` for incomplete live footprint inventory.
Fall back to the saved board only when KiCad IPC is unreachable.
A present but unreadable saved pad net reports `null`.
`pad_numbers` and `nets` list only those pads, and `fields` only those keys of each pad.

#### `get_pad_position`
Return the live board-space position, layers, and net assignment of a specific pad number.
Live lookup skips empty references and reports `preflight_refusal` for incomplete footprint inventory.

#### `get_component_list`
List the footprints on the board with positions, layers, values, and the sheet each one's symbol is on (`sheet_name`).
`references` and `sheet_name` narrow the list.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when KiCad is busy or not ready.

#### `place_component_array`
Place multiple copies of a footprint in a grid or line array via KiCAD IPC.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`).
With no pending commit, a busy or not-ready editor gives `plan_blocked` before the write.
An unresolved commit can block the live write with `ipc_outcome_unknown`.
Copper whose solder mask is open keeps its mask and own margin in each copy; KiCad before 10.0.7 places it without the mask and lists that in `not_carried`.

#### `align_components`
Align multiple footprints along a common X or Y axis via KiCad IPC.
If any target is locked, the whole batch returns `plan_blocked`, including in `dry_run`.
Pass `include_locked: true` to proceed while preserving the lock.
It first refuses (`plan_blocked`) an alignment that would put a pad on a via, track or arc of another net; `allow_copper_conflicts` overrides conflicts but not missing or unreadable inventories or stale outlines detected above and `dry_run` only reports.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`).
With no pending commit, a busy or not-ready editor gives `plan_blocked` before the write, and so does KiCad refusing the alignment once it confirms dropping the commit, with nothing applied; an unconfirmed drop gives `ipc_outcome_unknown`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `duplicate_component`
Duplicate an existing footprint at a new position via KiCAD IPC.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), `plan_blocked` when busy or not ready before placement, and `invalid_argument` when no footprint has `reference` or one already has `new_reference`.
Returns `ipc_outcome_unknown` without creating a copy if an unresolved commit blocks placement or the source was read while a commit is unresolved.
Copper whose solder mask is open keeps its mask and own margin in the copy; KiCad before 10.0.7 places it without the mask and lists that in `not_carried`.

#### `get_board_2d_view`
Render the saved board with kicad-cli and return a JSON report with its provenance, then the PNG.
This is the 3-D render viewed from the top, not a layer plot, and takes no layer selection — use `render_board_png` for layer-aware output.

### `pcb_routing` · 14 tools
**Purpose:** Traces, vias, pad nets, differential pairs, and copying a routing pattern.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_routing.rs`](crates/copperpour-tools-pcb/src/tools/pcb_routing.rs)

#### `add_net`
Idempotently add a net to a pre-KiCad-10 board's top-level net table (S-expression insert, no IPC required).
Existing names return their observed ID without writing.
KiCad 10 has no top-level net table, so this fails closed there and points at `route_trace` / `add_via` / `add_copper_pour`, which create a net by naming it on copper.

#### `route_trace`
Route a trace segment between two points on a copper layer via KiCad IPC.
Before writing, tests the track against the live board's copper as `route_pad_to_pad` does: one that would touch a pad, via, track or arc of another net, or a pad with no net (unless the track has none either), is refused as `plan_blocked` with each conflict and its `copper_check`; a via, track or arc with no net is not refused, and can take the track's net.
If KiCad still stores the track, or any track, arc or via, on another net, the track is removed, the rest is put back in a second commit and the call fails with `plan_blocked` naming each; an undoing it cannot confirm gives `ipc_outcome_unknown`.
Reports `zone_refill` guidance after success.
Busy or not ready before the create, with no pending commit, gives `plan_blocked`.
An unresolved commit blocks the route with `ipc_outcome_unknown`.

#### `route_pad_to_pad`
Route a direct trace between two pads of named components via IPC: one straight track when the pads line up, else an L drawn horizontal first.
Both end pads must be on `net_name`; a pad on another net or with no net is refused (`plan_blocked`).
Before writing, tests the track against the live board's copper as `apply_copper` does: if it would touch a pad, via, track or arc of another net, or a pad with no net, the L drawn vertical first is tried; if every path would, nothing is written and the call is refused as `plan_blocked`, with each conflict of the first path and its `copper_check`.
Contact only: not clearance, holes, zones, copper graphic shapes or text, or rule areas.
The answer names the `path` drawn and carries `copper_check`.
If KiCad still stores the track, or any track, arc or via, on another net, it is undone as `route_trace` does.
A check that cannot complete is `plan_blocked`.
Reports `zone_refill` guidance after success.
Reports `invalid_argument` for an endpoint whose footprint or pad is absent.
Reports `preflight_refusal` for incomplete pad inventory before writing copper.
Busy or not ready before the route is accepted gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `add_via`
Add a through-hole via at a position and assign it to a net via IPC.
Before writing, tests the via against the live board's copper as `route_trace` does: contact with a pad, via, track or arc of another net, or with a pad with no net (unless the via has none either), is refused as `plan_blocked` with each conflict and its `copper_check`; a via, track or arc with no net is not refused, and can take the via's net.
Reads the via back and reports the net KiCad stored.
If KiCad stores the via, or any track, arc or via it joins, on another net, the via is removed, the rest is put back in a second commit and the call fails with `plan_blocked` naming each; an undoing it cannot confirm gives `ipc_outcome_unknown`.
Reports `zone_refill` guidance after success.
Busy or not ready before placement gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `delete_trace`
Delete one observed trace segment by UUID via KiCad IPC.
Refuses non-trace or stale UUIDs before deletion, targets the requested board, and reports the observed preimage only after readback proves the segment is absent.
Reports `zone_refill` guidance after success.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when busy or not ready before deletion.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `query_traces`
List trace segments on the board, optionally filtered by net and/or layer.

#### `query_vias`
List vias on the live board, optionally filtered by net, with the UUID `delete_via` and `move_via` take, position, net, drill, size, type and layer span.

#### `delete_via`
Delete one observed via by UUID via KiCad IPC.
Refuses non-via or stale UUIDs before deletion and reports the observed preimage only after readback proves the via is absent.
Busy or not ready before deletion gives `plan_blocked`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `move_via`
Move one via by UUID via KiCad IPC, keeping its net, drill, size and layers.
Refuses contact with copper of another net or a pad with no net at the new position before the move, as `add_via` does.
Busy or not ready before the move gives `plan_blocked`.
If readback cannot verify an acknowledged move, `ipc_outcome_unknown` names the via and is captured when issue reporting is enabled.
If KiCad stores the via, or any track, arc or via it joins, on another net, all of it is put back in a second commit and the call fails with `plan_blocked` naming each; a put-back it cannot confirm gives `ipc_outcome_unknown`.
Before KiCad 10.0.7, a via whose teardrop settings differ from KiCad's defaults refuses the call with `plan_blocked`, since KiCad's API would reset them.
An unresolved commit can block the move before transmission (`ipc_outcome_unknown`, no new report).

#### `set_pad_net`
Assign a net to a placed footprint's pad, or clear it, via KiCAD IPC: how the netlist is edited on a schematic-less KiCad 10 board.
KiCad creates a net it does not have.
Every pad sharing the number is set; one undo step; the response is a fresh read-back.
A `reference` no footprint carries, an empty `reference`, or a `reference` several footprints share returns `invalid_argument` on `reference`.
It also returns `plan_blocked` when KiCad's list of footprints or a pad of the footprint cannot be read, when the footprint owns groups or has no KIID or definition, or when the edit would erase data from a newer KiCad that Copperpour cannot read.
Busy or not ready before a live change stands gives `plan_blocked`.
Live edits can return `ipc_outcome_unknown` if an unresolved commit could undo the requested state.

#### `get_nets_list`
Return all nets defined on the PCB via KiCAD IPC.

#### `modify_trace`
Change a trace segment in place, keeping its UUID, in one KiCad undo step.
Refuses, leaving the board unchanged, when the UUID is not a trace segment or the board has no such net or copper layer.
When KiCad stores the segment, or any track, arc or via, on another net (it gives connected copper the net of the pads it reaches), all of it is put back in a second commit and the call fails with `plan_blocked` naming each; copper that changed again before the put-back, or a put-back it cannot confirm, gives `ipc_outcome_unknown`.
Before KiCad 10.0.7, a confirmed undo of a net change names the vias whose teardrop settings it reset.
Reports `zone_refill` guidance after success.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`).
With no pending commit, a busy or not-ready editor gives `plan_blocked` before the write.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `route_differential_pair`
Route a differential pair (two parallel traces with a specified gap).
Refuses contact with copper of another net or a pad with no net, and undoes a net change by KiCad, as `route_trace` does.
Reports `zone_refill` guidance after success.
Returns `editor_unavailable` if the IPC endpoint cannot serve open PCB documents.
An unresolved commit blocks the route with `ipc_outcome_unknown`.

#### `copy_routing_pattern`
Copy segments, arcs and vias inside a source region of a board, shifted by `(dest_x - src_x1, dest_y - src_y1)`.
An item is copied when all of its points (segment start/end, arc start/mid/end, via position) are inside the region, edges included.
Items crossing the edge are listed in `excluded_crossing` and not copied.
Vias generated by KiCad 11 stitching or guard areas are listed in `excluded_generated` and not copied, on both open and closed boards.
Copies get fresh UUIDs and can be remapped to existing destination nets with `net_map`.
When KiCad has the board open, copies go into it over IPC as one unsaved undo step ("Copy routing pattern") and are read back, seeing unsaved edits.
If any copy would touch a pad, track, arc or via of another net or with no net, the whole call is refused with `plan_blocked`, nothing is written, and `copper_check` lists every conflict (zones and clearance are not checked).
If KiCad still stores a copy on another net or changes the net of other existing copper, a second commit removes all copies and puts the other items back on their nets, and the call returns `plan_blocked`.
If KiCad does not confirm a commit, the call returns `ipc_outcome_unknown`.
In that case, inspect the board in KiCad before copying again, because the copies may already be there.
Failures on an open board, or an error from a running KiCad that does not say whether the board is open (for example while starting), refuse the call and never fall back to editing the file.
Replies that copy items on an open board add `source: "ipc_readback"`, `undo`, and `copper_check`.
On KiCad before 10.0.7, `not_carried` names source items whose track or arc solder mask opening, via free flag, or teardrop settings the API does not carry.
When KiCad is not running, has no PCB editor open, or does not have this board open, copies are written directly to the file without the copper check, unless this server session saw the board open in KiCad with no evidence of a clean close or KiCad cannot be reached while its lock file is beside the board.
In those cases, the file is not written, and the call is refused with `editor_unavailable` when KiCad runs with no PCB editor open or `unsafe_file_fallback` when KiCad is not running, cannot be reached, or does not have the board open.
Reopen the board in KiCad, save it, and retry.

### `pcb_copper` · 10 tools
**Purpose:** Copper edits on the board open in KiCad: create tracks, arcs and vias, add inner copper layers, batch-move existing vias, list the footprints, vias, tracks, arcs, zones, texts, text boxes and graphics in a region, move or turn board items and groups as one rigid block, and read or set native pad and via teardrops.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_copper.rs`](crates/copperpour-tools-pcb/src/tools/pcb_copper.rs)

#### `set_via_positions`
Move existing vias by `placements: [{uuid, x, y}]` or `uuids` plus `offset: {x, y}` (mm).
Live only, dry run by default; apply requires `expected_plan_revision`.
Refuses locked, missing, duplicate and non-via targets.
Before KiCad 10.0.7, a via whose teardrop settings differ from KiCad's defaults refuses the call with `plan_blocked`, since KiCad's API would reset them.
One commit plus full via readback, preserving identity and native properties; a net-only mismatch restores the whole batch in a second verified commit.
Unconfirmed outcomes name UUIDs to inspect.
No save, refill or DRC; connected tracks stay put.
An unresolved commit can make even an unchanged apply uncertain (`ipc_outcome_unknown`).

#### `set_routing_lock`
Lock or unlock existing tracks, arcs and vias, selected by `uuids`, by `nets` or with `all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`).
Live only, dry run by default; apply requires `expected_plan_revision`.
Items already in the requested state are counted, not sent; requested nets with no routing of any kind are named.
`changed_uuids` lists up to `limit` changed items (default 50), with `changed_count` and `changed_shown`/`changed_truncated`.
UUIDs match in either case.
Refuses UUIDs that are not routing of the requested kinds.
Also refuses (`plan_blocked`, dry run included) to unlock an item in a locked group, directly or through a group inside it; unlock the group in KiCad first.
Before KiCad 10.0.7, a via whose teardrop settings differ from KiCad's defaults refuses the call with `plan_blocked`, since KiCad's API would reset them.
One commit plus readback of every changed item; a refused commit is `plan_blocked` once the originals read back, an unconfirmed one `mutation_outcome_uncertain` naming the UUIDs.
No save.
`export_specctra_dsn` keeps locked straight tracks and through vias as fixed routing and refuses unlocked ones; it refuses routed arcs and blind, buried or micro vias whether locked or not.
An unresolved commit can make even an unchanged apply uncertain (`ipc_outcome_unknown`).

#### `delete_routing`
Delete existing tracks, arcs and vias selected by `uuids`, by `nets` or with `all: true`, optionally narrowed by `item_types`.
Locked items refuse with `plan_blocked` unless `include_locked: true` deletes them too or, with `nets` or `all`, `unlocked_only: true` keeps them (listed in `kept_locked`).
With `unlocked_only: true`, a locked item named in `uuids` still refuses with `plan_blocked`, and combining `unlocked_only: true` with `include_locked: true` is `invalid_argument`.
With `unlocked_only: true`, an all-locked selection applies as `unchanged: true` with no commit, and lock changes after the dry run (with `nets` or `all`) or applying the plan with `include_locked: true` make the apply `stale_target`.
A via a KiCad 11 stitching or guard area generated refuses the call with `plan_blocked` when `uuids` names it; a selection by `nets` or `all` leaves it out and counts it in `generated_vias_left_out`.
Live only, dry run by default; apply requires `expected_plan_revision`.
Reports the deleted copper per net (track, arc and via counts, length per layer) and `restore_plan`, the deleted tracks, arcs and vias in `apply_copper`'s argument shape (no lock state); copper on no net, arcs whose three points lie in line, and vias without a padstack, of unknown type or whose copper differs by layer are listed in `not_restorable`.
`output` writes `restore_plan` to that file instead, before anything is deleted, and the answer gives its path and counts; a file that holds anything but this same plan is refused.
`deleted_uuids`, `not_restorable` and (with `unlocked_only: true`) `kept_locked` list up to `limit` items each (default 50), with `changed_count`, `changed_shown`/`changed_truncated` and `not_restorable_count`, `not_restorable_shown`/`not_restorable_truncated`.
`kept_locked`, `kept_locked_count`, `kept_locked_shown`/`kept_locked_truncated` appear only with `unlocked_only: true`.
One commit plus readback proving every UUID absent; a refused commit is `plan_blocked` once every item reads back present, an unconfirmed one `mutation_outcome_uncertain` naming the UUIDs.
No save or refill.
An unresolved commit can make even an unchanged apply uncertain (`ipc_outcome_unknown`).

#### `set_routing_net`
Assign an existing non-empty board net (`net`, never net 0) to existing tracks, arcs and vias selected by `uuids`, by `nets` or with `all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`).
Live only, dry run by default; apply requires `expected_plan_revision`.
Unknown target nets refuse with `invalid_argument`.
Items already on `net` are counted in `already_on_net_count` and not sent; requested nets with no routing of any kind are named in `nets_without_routing`.
Locked items whose net would change need `include_locked: true`; UUIDs match in either case and non-routing or wrong-type UUIDs refuse with `plan_blocked`.
A via a KiCad 11 stitching or guard area generated refuses the call with `plan_blocked` when `uuids` names it; a selection by `nets` or `all` leaves it out and counts it in `generated_vias_left_out`.
Before KiCad 10.0.7, a via whose teardrop settings differ from KiCad's defaults refuses the call with `plan_blocked`, since KiCad's API would reset them.
Reports `previous_nets`, `locked_changed_count`, `changed` counts by kind and `changed_uuids`, up to `limit` changed items (default 50), with `changed_count` and `changed_shown`/`changed_truncated`.
One commit plus readback of every selected item; a KiCad net-only override restores the batch in a second verified commit and returns `plan_blocked` naming each overridden item, while non-net mismatches, unchanged-item changes or unconfirmed commit or restoration outcomes return `mutation_outcome_uncertain` naming the UUIDs.
No save or refill; reports `refill_required_before_drc: true` when copper changes.
An unresolved commit can make even an unchanged apply uncertain (`ipc_outcome_unknown`).

#### `transform_pcb_items`
Move or turn footprints, vias, straight and arc tracks, board texts, text boxes, graphics, zones and rule areas as one rigid block in one live commit.
A group's UUID moves the whole group on supported KiCad versions (10.0.7 minimum), and one KiCad undo restores every group with its members.
`references` and/or `uuids`; `offset: {x, y}` (mm), or `rotation` (degrees) about `origin: {x, y}`.
Text boxes and rounded rectangles turn by multiples of 90° only.
Nothing is rerouted: `boundary_connections` lists copper left behind, and `copper_check` refuses a pad on another net's copper.
A missing or unreadable inventory or an outline missing a centred pad blocks even a preview; the outline test cannot detect stale outlines for off-centre pads.
Refuses other types, a group moved in part, teardrops, tuning patterns, hatches KiCad's API would drop, a graphic Copperpour cannot read (a KiCad 11 ellipse), and locked, missing or duplicate targets.
Before KiCad 10.0.7, a via whose teardrop settings differ from KiCad's defaults refuses the call with `plan_blocked`, since KiCad's API would reset them.
Dry run by default; apply needs `expected_plan_revision`.
Read back, board text compared (but for the copper zone settings a rule area does not use, which KiCad resets, and before KiCad 10.0.7 on moved items only, a via's `free` setting and pads' teardrop settings, fabrication property, and zone connections, which KiCad resets and the reply names in `not_carried`), a net change undone; else `mutation_outcome_uncertain`, as is a dropped commit that sent a group, since KiCad's rollback can leave group members outside their groups.
Before KiCad 10.0.7, a confirmed undo of a net change names the vias whose teardrop settings it reset.
No save or refill; fills stay stale.
A transform prepared from staged items can return `ipc_outcome_unknown` before any update.

#### `query_pcb_items`
List the footprints, vias, tracks, arcs, zones, texts, text boxes and graphics in `region: {x_min, y_min, x_max, y_max}` (mm, edges included) of the board open in KiCad, by UUID, for `transform_pcb_items`.
`match`: `contained` (default) or `intersecting`, each row then with its `relation`.
A footprint is KiCad's box of it without its text, a via the disc of its largest pad, a track or an arc its copper with its width; an arc whose stored `mid` lies halfway along its sweep is taken to reach up to about 200 nm past its copper; a zone (`kind` `copper`, `graphical` or `rule_area`) its outline less its cutouts, never the cached fill (teardrop zones go with their copper, unlisted); a graphic its shape widened by half its stroke, a hatch counting as filled; a text, a text box or a graphic with a null `shape` (one Copperpour cannot read, as a KiCad 11 ellipse, which `transform_pcb_items` refuses) KiCad's box of it.
Under `intersecting`, a footprint matches when KiCad's box of it (without text) meets the region, so it can be listed even though none of its copper or graphics lies inside; KiCad's own crossing selection tests each child.
An oblique text or text box can be listed for a region in the corner of its box.
A region inside a zone's area or a filled graphic meets it, where KiCad's crossing selection can miss it.
Filters intersect: `kinds`, `nets` (a graphical zone, a rule area, a graphic off copper, a text and a text box are left out), `layers` (any layer the board has; a via by its drill span, a zone by any of its layers), `references`; a footprint's pads and graphics are never listed apart from it.
`crossing_count` counts what meets the region without lying inside it, a zone around it among them.
Each row has its `group`; `groups` lists each, with its `missing` members by `class` and `reason`; `expand_groups` also lists the rest of each top-level group as `expanded` rows after the matches.
Without `kinds`, `not_covered` counts the other items by their KiCad box, inside the region under `contained`, meeting it under `intersecting`.
`complete` only with no filter, nothing counted or `unavailable`, no cut by `limit` and every group whole.
A board that changes while it is read is a `conflict`.
`geometry` adds each shape.
Reads only.

#### `apply_copper`
Create a batch of straight tracks, `arcs` (each through `start`, `mid` and `end`) and vias (through, blind, buried or micro, with `start_layer` and `end_layer`) on the live board, and take the unlocked tracks, arcs and vias named in `remove`, by UUID or by place, off it, in one KiCad commit (one undo step), without saving.
A place is `{net, layer, start, end}` for a track or arc, either end first, or `{net, position}` for a via; exactly one item of the board must fit, each point within 0.001 mm: none is `invalid_argument`, several are `ambiguous_target` with their UUIDs, and the apply looks it up again.
The plan is in the call, or in `file`: a JSON object of `tracks`, `arcs`, `vias` and `remove` in the board's directory or below, at most 8 MiB, not beside those arguments, read again at the apply (a fault in a file it names is refused as in a dry run; any other change since the dry run is `stale_target`).
The answers of a dry run and an apply count every item and list at most `limit` (default 50) of each of `tracks`, `arcs`, `vias` and `removed`; the plan, its revision and the commit take all.
Dry run by default: checks every item (nets and copper layers the board has, sizes above zero, drill smaller than size, a via span that is its type's, no zero-length track, no arc whose three points lie in line, no item in `remove` that is repeated, locked or no track, arc or via of the board) and returns the plan rounded to the nanometre, with `removed` as KiCad holds each item, and a `plan_revision`; apply needs it as `expected_plan_revision`, and KiCad's message of each item to remove is part of it.
The dry run and the apply test every item against the copper that stays on the board: one that would touch a pad, via, track or arc of another net is listed in `copper_check`, and the apply refuses it (`plan_blocked`) before writing; `allow_copper_conflicts` overrides conflicts but not a check that cannot complete (`plan_blocked`).
Contact only: not clearance, holes, zones, copper graphic shapes or text, or rule areas, nor the batch's items against each other.
With `drc: true` the dry run also runs kicad-cli's DRC on a copy of the board KiCad holds with the plan carried out, under the rules in the project's saved files with the zones refilled and no schematic parity (`skip_creepage` as in `run_drc`), and lists in `drc` each finding that names a planned item, at most 50, the item by its label (`planned`) for its copy-only UUID, and `rules_at_kicad_limit`; `drc.open_nets` counts the connections each net of the plan, those of the removed items included, would still be missing, and an unlisted net is finished only when `open_nets_complete` is true (`open_nets_diagnostic` says why not); KiCad can move an item touching another net's copper onto that net and check it there, so that contact is `copper_check`'s.
`drc.nets_opened` lists each net outside the plan that would miss more connections than the board does as it is, as when new copper cuts its pour, by a second DRC of that board: `{net, unconnected_count_before, unconnected_count_after}`, whole only when `nets_opened_complete` is true (`nets_opened_diagnostic` says why not).
A DRC that cannot run fails the call; `drc` on an apply, or `skip_creepage` without it, is `invalid_argument`.
An apply that omits `tracks`, `arcs`, `vias`, `remove` and `file` takes that dry run's plan from the server process, which keeps its last 8 dry runs, and checks it against the board again; a plan of `plan_routed_board_import` is applied the same way, but is `stale_target` after any change of the board, its net classes or the project's saved rules or text variables, and its answer counts the items without listing them.
Before contacting KiCad, a kept plan for a different board path is `stale_target`, and a revision the server does not hold is `invalid_argument`.
One commit plus a read-back by UUID, not an atomic transaction: a batch KiCad stores partly on other nets is removed again in a second commit, which puts the removed items back, outside any group they were in, and refused with `plan_blocked`; a partial create is dropped.
An item put back must also read in KiCad's board text as before, since KiCad's message of it lacks some settings (before 10.0.7: a track's or arc's solder mask, a via's free flag and teardrops).
An unconfirmed removal or restore, or an unconfirmed commit that was to remove items, is `mutation_outcome_uncertain` with the UUIDs.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `expand_copper_layers`
Add inner copper layers to the board open in KiCad via `SetBoardEnabledLayers`, up to an even total of 32, keeping every enabled layer (KiCad deletes items on omitted layers).
Live only, no file fallback (`add_layer` in `pcb_board` edits saved boards).
Dry run by default; `copper_layer_count` must exceed `expected_copper_layer_count`.
Refuses invalid counts (`invalid_argument`), stale count (`stale_target`), wrong board (`wrong_document`), or unsupported KiCad (`unsupported_capability`), changing nothing.
Reads back the layer set; failed or different readback is `mutation_outcome_uncertain`, lost reply `ipc_outcome_unknown` (inspect with `get_layer_list` first).
No undo step; KiCad 10 does not mark the board modified, so save it.
Does not save or add new inner layers to the physical stackup (set it with `set_board_stackup` on the closed board, or in Board Setup, before fabrication).

#### `get_teardrop_settings`
Read KiCad's native teardrop settings of the pads and vias on the board open in KiCad 10.0.7 or newer, with each item's UUID, reference, pad number, net and position, the board's teardrop zones by net, and whether it uses legacy teardrops.
Filters: `references` (pads only), `nets`, `kinds`; `limit` bounds the list, with `total` and `truncated`.
Older or unknown KiCad versions are `unsupported_capability`; a busy or not-ready editor before any read completes is `plan_blocked`.

#### `set_teardrop_settings`
Enable, adjust or disable native teardrops on selected pads and vias in one KiCad undo step, without saving.
`targets` is the union of `pads` (`{reference, pad_number}` or `{uuid}`), `vias` (UUIDs), `references` (their pads), `nets` (pads and vias), `all_pads` and `all_vias`; a selector that matches nothing refuses the call.
Omitted `settings` fields keep their value; both length limits take `null` for no limit.
KiCad rebuilds the edited items' teardrops in that step.
`refill_zones` (default `false`) requests a board-wide refill afterwards; the copper read after the request does not prove the queued fill finished.
Pad edits send the whole footprint back, as `set_pad_net` does.
Item readback lists the teardrop fields changed in `verified_changes`.
An additional comparison of the full board text, but for the copper zone settings a rule area does not use, can detect changes missing from item readback, including [lost footprint unit metadata](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit) on KiCad 10.0.7.
Unexpected changes return `mutation_outcome_uncertain` after the commit.
Reports commit copper and copper observed after the refill request separately; `dry_run` writes nothing.
Refuses KiCad before 10.0.7 or of unknown version (`unsupported_capability`), legacy-teardrop boards and pads of footprints that own groups (`plan_blocked`), and busy or not-ready replies before any change stands (`plan_blocked`), with nothing written.
An unresolved commit can block settings or the initial refill with `ipc_outcome_unknown`.

### `pcb_zones` · 7 tools
**Purpose:** Copper zones and pours: add, list, delete and refill them, and plan stitching for cut-off pour islands and along the board edge.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_zones.rs`](crates/copperpour-tools-pcb/src/tools/pcb_zones.rs)

#### `add_zone`
Add a copper fill zone polygon on a specified copper layer and net, with optional `name`, `priority`, `pad_connection` (`solid`/`thermal`/`thermal_pth`/`none`), thermal relief (`thermal_gap`, `thermal_spoke_width`, refused narrower than `min_width`) and island removal (`island_removal` `always`/`never`/`area`, `min_island_area_mm2`).
Tries KiCad IPC first — a live board gets the zone through the API and a refill, so it appears immediately and is undoable — and falls back to an S-expression file insert only when no live KiCad answers, reporting `source` and a `warning` when it does.
Refuses non-copper layers, invalid zone arguments or zero-signed-area polygons (collinear, coincident or self-cancelling), a net the board does not declare rather than binding copper to net 0, and a copper layer the open board has not enabled as `invalid_argument`; classifies missing or malformed saved boards as `file_not_found` / `malformed_file`; answers a KiCad that is busy or not ready before the zone is created with `plan_blocked`, reports a zone KiCad created but would not yet refill with `zones_refilled: false`, and refuses outright if KiCad answers but rejects the request.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `list_zones`
List copper fill zones and rule areas on an exact live or saved board with UUID, name, kind, layers, net, source and a complete-board revision token; each copper zone also gives its settings under `add_zone`'s argument names, and with `include_outline` each zone its outline.
Optional exact-name filtering changes returned rows, not revision coverage; unsupported zone kinds are counted and cannot be deleted.

#### `delete_zone`
Delete exactly one zone UUID returned by `list_zones` using its matching source and revision.
Live deletion uses one KiCad commit; it then requests refill, waits for readiness and verifies full readback.
With no pending commit, a busy or not-ready editor before the live deletion gives `plan_blocked`.
Saved-file deletion checks the same revision under the atomic document lock and verifies absence and preserved zone metadata.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `add_copper_pour`
Alias of `add_zone`, kept for compatibility: same arguments, same defaults, same IPC-first behaviour, including `plan_blocked` when KiCad refuses the lookup as not ready.
(Its `min_width` default was 0.25 and is now 0.2, matching `add_zone` and KiCad.)
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `refill_zones`
Refill every copper pour zone over KiCad IPC.
Per-zone selection is not available; requires a running KiCad with the board open.
Busy or not ready before the refill, with no pending commit, gives `plan_blocked`.
An unresolved commit blocks the refill with `ipc_outcome_unknown`.

#### `plan_zone_stitching`
Read-only: find the pieces of a net's pours (`net`, default `GND`) that are electrically cut off and propose stitching, live or saved (`board_source`).
Joins zone fill pieces through the net's pads, vias and tracks across layers (a via only on layers KiCad gives it copper) and counts connected groups, not polygons; the main group has the largest fill area.
Each island reports layers, area, bounding box, pieces, its pads and vias and why it is cut off, plus a proposal: a via inside it and inside main fill on another layer, clear of other nets (their copper graphic shapes included), pads, holes, vias and via keep-outs (footprints' rule areas included) by the project's clearances and hole clearance (each existing via by its diameter on each layer) and `min_copper_edge_clearance` from the board edge; else a via within 3 mm of one of its pads and a straight track from the pad's land, at least `min_track_width` wide and `min_copper_edge_clearance` from the board edge; else `unresolved` with the reason.
Via size defaults to the net class (`via_diameter_mm`, `via_drill_mm` override).
`plan` is `apply_copper`'s `tracks`/`vias` shape; replan live if the layout changed or the saved file lacks unsaved edits, dry-run it with `apply_copper` and apply with `dry_run: false` and that dry run's `plan_revision` as `expected_plan_revision`, then `refill_zones` (`pcb_zones`) and `run_drc` with `sync_live_board: true` (`verification`) verify (without it DRC reads the saved file).
An empty plan (a connected net, or every island `unresolved`) has nothing to apply; `apply_copper` refuses it.
Other nets' fills and `.kicad_dru` rules are not evaluated.
`coverage` is `partial`, with its `gaps`, when unfilled zones, unreadable items or approximated pads limit the answer, or when the plan adds copper on a board with copper text (`copper_text`, its extent left to DRC and counted in `not_checked`).
Refuses a missing board or denied board or `.kicad_pro` read (`file_not_found`), a malformed board or `.kicad_pro` (`malformed_file`), a via size whose drill is not smaller than it or that is below the board's minimum drill, via diameter or annular width (`invalid_argument` when given, `plan_blocked` from the net class).

#### `list_via_stitching_areas`
List the via stitching and guard areas in which KiCad 11 generates the vias itself, live or saved (`board_source`); KiCad 10 has none.
Gives each area's `uuid`, `name`, `locked`, `net`, `mode` (`stitch` or `guard`, with `guarded_net`), `layout` (`grid`, `staggered` or `poisson`), grid `origin` and `seed` in stitch mode, `pitch`, `via` (`size`, `drill`, `start_layer`, `end_layer`), `excluded_cells`, `excluded_positions`, its outline as `points` or `polygons` like `list_zones`, and `via_count`; `include_vias` adds `via_uuids`.
`move_via`, `delete_via`, `set_via_positions`, `set_routing_net`, `delete_routing`, `transform_pcb_items` and `apply_copper`'s `remove` refuse a generated via with `plan_blocked`; `set_routing_net` and `delete_routing` leave it out of a selection by `nets` or `all` and count it in `generated_vias_left_out`.

#### `plan_edge_stitching`
Read-only: propose a fence of stitching vias of `net` (default `GND`) along the board edge, live or saved (`board_source`).
The path is the board outline (Edge.Cuts lines, arcs, circles, rectangles, polygons and ellipses, the board's and footprints') moved inside by `inset_mm` (default: `min_copper_edge_clearance` plus the via radius plus 0.001 mm for arcs drawn as chords, rounded up to 0.01 mm; a smaller one is `invalid_argument`); a neck narrower than twice the inset splits it into loops, and cut-outs get no fence.
When an Edge.Cuts chain does not close or a ring crosses itself, KiCad builds no board outline and nothing is planned (`no_outline`); nor when KiCad builds one this tool cannot model, from an Edge.Cuts Bézier curve or with a cut-out across or touching the outline (`unsupported_outline`).
Each loop gets round(length / `spacing_mm`) evenly spaced positions, at least one.
With `skip_existing` (default true) a through via of the net within `spacing_mm` / 2 of the path covers the position nearest to where it projects onto the path (`existing`).
A site for any other position keeps `spacing_mm` / 2 from the planned vias (and, with `skip_existing`, from the through vias of the net), is checked as `plan_zone_stitching` checks a proposed via, and must lie on the board; a blocked position moves along the path up to `max_shift_mm` (default 2) and less than half the step (each loop's `shift_limit_mm`) (`shifted`, with `blocked_by`), else it is `dropped` with the item in the way; so planning again with `skip_existing` on a board with the plan applied adds nothing.
`gaps` lists stretches between kept vias longer than `max_gap_mm` (default 2 x `spacing_mm`).
`status` is `planned`, `already_stitched`, `nothing_placed`, `no_path`, `no_outline` or `unsupported_outline`.
Via size defaults to the net class (`via_diameter_mm`, `via_drill_mm` override).
`plan` is `apply_copper`'s `vias` shape: dry-run it, apply with `dry_run: false` and that dry run's `plan_revision` as `expected_plan_revision`, then `refill_zones` and `run_drc` with `sync_live_board: true`.
Other nets' fills and `.kicad_dru` rules are not evaluated.
`coverage` is `partial`, with its `gaps`, for an open outline (`open_outline`), crossing rings (`crossing_outline`), an inset path that does not close (`open_path`), unreadable items, approximated pads, or copper text on a board the plan adds vias to.
Refusals are those of `plan_zone_stitching`, plus `invalid_argument` for `spacing_mm` below the least distance planned vias keep apart (via diameter plus clearance, or drill plus hole to hole) or giving more than 20000 positions, a `via_drill_mm` that rounds to 0 nm, or a length out of range; `plan_blocked` for a net-class drill that rounds to 0 nm, over 50 m or 20000 pieces of Edge.Cuts or pieces too dense to check for crossings, a path of more than 200000 pieces or too much work to split, or a copper to edge clearance that puts the inset beyond 100 mm; `malformed_file` for an Edge.Cuts point outside KiCad's coordinate range.

---

### `pcb_rules` · 14 tools
**Purpose:** Board design rules, custom rules, layer constraints, solder mask settings, predefined track and via sizes, netclasses and tuning profiles.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_rules.rs`](crates/copperpour-tools-pcb/src/tools/pcb_rules.rs)

#### `set_design_rules`
Set board-level design rules (clearance, trace width, minimum drill size, via size, via annular width, hole clearance, copper-to-edge clearance, silkscreen text height and thickness).
When the exact board is open in KiCad 11, updates the live board over IPC (`source: "ipc"`, `saved: false`, `note`) while preserving unrequested constraints, predefined sizes, solder mask/paste defaults, teardrops, via protection, DRC exclusions, and DRC severities; a no-op skips `SetBoardDesignRules`, and `min_text_thickness` is reported in `changed` as `min_silk_line_width`.
A check KiCad's API has no name for (`via_stitch_overlap` in 11.0.0-rc1) goes back to `error` on the live board; when its severity was not `error`, `warnings` says so.
The PCB Editor writes the live rules to `.kicad_pro` when it saves the board, but `kicad-cli api-server` 11.0.0-rc1 does not: after saving, check with `get_design_rules(board_source='saved')` before closing the board.
While KiCad 10 holds the board open, refuses with `conflict` (never writing `.kicad_pro`, which KiCad would overwrite on save).
When no live KiCad holds the board (and it was not previously observed live, or KiCad closed it cleanly since), writes the sibling `.kicad_pro` project file (`source: "file"`, `saved: true`, `fallback_reason`), refusing if a KiCad project lock (`~<project>.kicad_pro.lck`) is present or if a board lock is present while IPC is unreachable.
`min_via_drill` and `min_through_hole_diameter` (KiCad's name) both set Board Setup's "Minimum drill size" ("Minimum through hole" in KiCad 9); giving both with different values is refused with `invalid_argument`.
On the file path, `min_text_thickness` is written to `min_silk_line_width` in a project KiCad 11 saved, and setting `min_text_thickness` in a section without `meta` records `meta.version` 2 (`changed` lists `meta.version = 2`) even when the value is already there.
The board file is not modified.

#### `get_design_rules`
Return the board-level design rule constraints.
When `board_source` is `auto` (default) or `live` and the exact board is open in KiCad 11, reads the live rules over IPC, including unsaved changes.
`board_source: "saved"` skips IPC and reads the saved sibling `.kicad_pro` project file even when the board is open.
`board_source: "live"` never falls back: it refuses with `editor_unavailable` when KiCad is unreachable, a wrong-document refusal when the board is not open, or `unsupported_capability` on KiCad 10.
Under `auto`, falls back to the sibling `.kicad_pro` project file (`min_text_thickness` is read from `min_silk_line_width` in a project KiCad 11 saved) when KiCad is unreachable, the board is not open, or KiCad predates KiCad 11, but refuses with `unsafe_file_fallback` if the board is lost after a live observation.
Reports `sources` and `source_evidence`.

#### `get_solder_mask_settings`
Read the board's solder mask settings (Board Setup > Solder Mask/Paste) from the saved `.kicad_pcb`: expansion (`pad_to_mask_clearance`), minimum web width, whether bridges are allowed inside footprints, whether vias are filled and capped by the board's default (true only if both are; `via_capping` and `via_filling` are added when they differ), the stackup's mask colours, and how many pads and footprints override the expansion with their own margin; and from the sibling `.kicad_pro` the solder mask to copper clearance (`mask_to_copper_clearance_mm`, 0 where it holds none).

#### `set_solder_mask_settings`
Set `expansion_mm`, `min_web_width_mm`, `allow_bridges_in_footprints` and `vias_filled_and_capped` in the board file's `(setup …)`, as KiCad writes them; a value left out is kept, and pad or footprint margins are not touched.
The default dry run returns the old and new values and a `plan_revision`; apply takes it as `expected_plan_revision`.
kicad-cli first loads and saves a copy and nothing is written unless KiCad reads back every value; the board is read back after the write.
Refuses a board open in KiCad (KiCad 10's IPC API cannot set these) and a board saved in a format older than KiCad 7's 20220815.
`vias_filled_and_capped` sets both `capping` and `filling` (IPC-4761 type VII) and needs format 20250228 or later.
It is the board's default: KiCad 10's drill, IPC-2581, ODB++ and STEP exports read only each via's own setting.
`mask_to_copper_clearance_mm` is written to the sibling `.kicad_pro` instead, so it is set in a call of its own, without the kicad-cli and board format checks, and a project that is missing or that KiCad holds is refused.

#### `set_predefined_sizes`
Write the PCB editor Pre-defined Sizes list (track widths and via pad/drill pairs) into the sibling `.kicad_pro`.
These fill the Track/Via dropdowns; they are not DRC limits.

#### `get_predefined_sizes`
Return the Pre-defined Sizes list from the sibling `.kicad_pro`, including the 0 / 0,0 netclass sentinel.

#### `set_layer_constraints`
Set per-layer design constraints (min trace width, clearance) as named rules in the sibling `.kicad_dru` custom-rules file.
When updating constraints (`min_clearance` or `min_trace_width` provided), a missing, empty, or whitespace-only rules file starts with `(version 1)`, and the tool refuses without writing if the existing file has an unclosed string or unbalanced parentheses (`malformed_file`), if the built-in KiCad 10 rule check reports any fault in the resulting file (`plan_blocked`; `kicad-cli` is not run, so text variables are refused and runtime property names are not checked; a `line_width` constraint, which KiCad 11 reads and KiCad 10 does not, is no fault; net chain constraints, `microvia_stack_depth` and `hole_aspect_ratio` are faults if the board exists and KiCad 11 did not save it), or if an existing `.kicad_pcb` cannot be read or parsed for layer names.

#### `set_custom_rule`
Add or replace one named rule in the sibling `.kicad_dru`: constraints with min/opt/max values, none for `bridged_mask` and `via_dangling`, the item types `disallow` names, or the reference layer and net of `return_path`, and an optional condition, layer and severity, the rest of the file left as written.
`line_width`, KiCad 11's name for `text_thickness`, is written as `text_thickness`, which KiCad 10 and 11 both read.
`net_chain_length`, `stub_length` and `return_path` check KiCad 11 net chains. They are refused unless KiCad 11 saved the board, because KiCad 10 drops a rules file that has one.
The two lengths need `min` or `max`. `return_path` needs `reference_layer`, a copper layer of the board, and takes an optional `reference_net`.
`microvia_stack_depth` and `hole_aspect_ratio` are KiCad 11 constraints too, and are refused while the board is saved in a KiCad 10 or older format. Both are unitless and take only `max`: `microvia_stack_depth` takes a whole number of 0 or more hops, and `hole_aspect_ratio` takes a positive ratio that rounds to at least `0.001` at three decimals (KiCad keeps three decimals and skips zero or negative limits).
A new rule goes last, where KiCad gives it precedence over earlier rules.
Refuses, writing nothing, when KiCad 10's rule parser would fault any rule in the resulting file (except `line_width`, which KiCad 11 reads and KiCad 10 does not, and KiCad 11 net chain, `microvia_stack_depth` and `hole_aspect_ratio` constraints when KiCad 11 saved the board), or when `kicad-cli` does not load it on a copy of the board (so KiCad 10's `kicad-cli` still refuses `line_width` on a board with items); on a board with no item yet, the first check alone decides.

#### `delete_custom_rule`
Delete one named rule from the sibling `.kicad_dru` with the blank space before it, the rest of the file left as written.
Refuses, writing nothing, when no rule or more than one has the name, when KiCad 10's rule parser would fault a rule left in the file (except `line_width`, which KiCad 11 reads and KiCad 10 does not, and KiCad 11 net chain, `microvia_stack_depth` and `hole_aspect_ratio` constraints when KiCad 11 saved the board), or when `kicad-cli` does not load what is left on a copy of the board (so KiCad 10's `kicad-cli` still refuses `line_width` on a board with items); on a board with no item yet, the first check alone decides.

#### `list_custom_rules`
List the rules in the sibling `.kicad_dru`.
When `board_source` is `auto` (default) or `live` and the exact board is open in KiCad 11, reads them through KiCad 11's `GetCustomDesignRules` IPC command, mapping KiCad's parse status to `exists`, `rules`, and `faults` (no raw status field is returned): no file sets `exists: false`, invalid sets `exists: true` with KiCad's error text in `faults`, and valid returns structured rules with `severity`, `condition`, `layer`, `layer_reported`, optional `layer_note`, `comments`, and `constraints` (`line` and raw `text` are `null`; KiCad 11.0.0-rc1 parses the `.kicad_dru` on disk and omits `layer_condition` for `outer`, `inner`, and wildcard/user-defined layer names, so unreported layers set `layer: null`, `layer_reported: false`, and `layer_note`).
`board_source: "saved"` skips IPC and reads the saved `.kicad_dru` even when the board is open.
`board_source: "live"` never falls back: it refuses with `editor_unavailable` when KiCad is unreachable, a wrong-document refusal when the board is not open, or `unsupported_capability` on KiCad 10.
Under `auto`, falls back to the saved `.kicad_dru` in file order (each rule with its name, line and text as written, and `faults`, what `set_custom_rule`'s check of the file finds) when KiCad is unreachable, the board is not open, or KiCad predates KiCad 11, but refuses with `unsafe_file_fallback` if the board is lost after a live observation.
On the saved path, a fault the check cannot read past hides the rules after it; a string left open, or a text variable, which KiCad expands and the check does not, hides them all; a rule with no name is not listed; and `kicad-cli` is not run, so property names come back in `unchecked_properties`.
A `line_width` constraint, which KiCad 11 reads and KiCad 10 does not, is no fault; net chain constraints, `microvia_stack_depth` and `hole_aspect_ratio` are faults unless KiCad 11 saved the board.
A board with no rules file gives `exists: false` and no rules.
Reports `sources` and `source_evidence`.

#### `create_netclass`
Create or update a netclass in the project's `net_settings` (the sibling `.kicad_pro`, where KiCad keeps netclasses since v7).
While KiCad holds the board, sets it in KiCad's project over IPC, unsaved, until KiCad saves the board or closes the PCB Editor (`source` `ipc`); the `Default` is refused there (`conflict`).
Never touches the board file.
An update changes only the settings named; `tuning_profile` names one of the project's tuning profiles (`""` clears it), and a name with no profile is `stale_target`.
Use `get_netclasses` to look, since naming an unknown class here creates it.
Refuses (`invalid_argument`) a class that would end up with a track width of zero or less, a negative clearance, or a via drill not smaller than its via diameter, counting kept, default and inherited values.
Requires the sibling project file (`file_not_found` if absent).

#### `get_netclasses`
Read every netclass with its settings and patterns from the sibling `.kicad_pro`, and match its patterns against live or saved PCB nets (`board_source` selects that).
KiCad need not be running.
`sources` identifies each part's origin and reports nets and matches as `unavailable` if saved PCB nets could not be read.
Reports `Default` (marked), each class's `tuning_profile` and patterns naming absent classes.
Requires the sibling project file (`file_not_found` if absent).

#### `assign_net_to_class`
Assign a net to an existing netclass via a `netclass_patterns` entry in the `.kicad_pro`; reassigning moves the entry.
Refuses with `file_not_found` if the project is missing and `stale_target` if the class is missing.

#### `delete_netclass`
Delete a netclass, or one `netclass_patterns` entry by its exact text, in the `.kicad_pro`, as Board Setup does: a deleted class's patterns move to `Default`, and `Default` cannot be deleted.
Schematic netclass labels are reported, not edited.
Refuses with `file_not_found` if the project is missing and `stale_target` if the selected class or pattern assignment is missing.

#### `get_tuning_profiles`
Read the tuning profiles of the saved `.kicad_pro` in mm and ps, each with the netclasses naming it and the board's copper layers it gives no delay; `missing` lists netclasses naming a profile that is not there.

#### `set_tuning_profile`
Create a tuning profile in the `.kicad_pro`, or replace the whole profile of that exact name: per copper layer a delay in ps/mm, width, gap and reference layers, a via delay and via overrides.
KiCad's length and skew rules in ps use the profile a netclass names (`create_netclass`).
Refuses while KiCad holds the board or the project, a layer the board has no copper on, and a project whose profiles KiCad 11 has saved (`plan_blocked`).

#### `delete_tuning_profile`
Delete a tuning profile from the `.kicad_pro`.
`plan_blocked` while a netclass names it or when KiCad 11 has saved the profiles, `stale_target` when there is none of that name.
Refuses while KiCad holds the board or the project.

---

### `autorouting` · 6 tools
**Purpose:** Specctra round trip for a live board: export a revision-bound DSN, route it with a
local Freerouting, plan and apply the SES; or import the tracks and vias of a board another
program routed.
**Source:** [`crates/copperpour-tools-pcb/src/tools/autorouting.rs`](crates/copperpour-tools-pcb/src/tools/autorouting.rs); the Freerouting
code in [`crates/copperpour-routing/src/autorouting/freerouting/`](crates/copperpour-routing/src/autorouting/freerouting/)

Migration from the former `autoroute` tool: use `export_specctra_dsn`,
`route_specctra_dsn`, then `plan_specctra_ses_import` / `apply_specctra_ses`.
Copperpour delegates routing to Freerouting's native MCP server instead of duplicating
the router or relying on the KiCad ActionPlugin workflow.

#### `export_specctra_dsn`
Export a deterministic, revision-bound Specctra DSN plus reverse manifest from a supported live KiCad board.
The Rust exporter is the default.
Set `native_bridge_mode` to `prefer` or `require` to use KiCad's own exporter first: KiCad 11 PCB Editor exports the open board (unsaved edits included) over IPC via `RunBoardJobExportSpecctraDsn` with no plugin or setting (`method: "kicad11_native_ipc"`, null bridge fields; a headless `kicad-cli api-server` without the PCB Editor is refused as a native source), and a KiCad without that command (KiCad 10) falls through to the opt-in authenticated ActionPlugin bridge.
Shared manifest/import checks run first; native is then attempted before Rust-only outline checks.
`require` never falls back and publishes no DSN or manifest: a failed job, missing PCB Editor, unavailable or failed KiCad 10 bridge, unreadable DSN, or semantic validation failure returns `plan_blocked`, while a failed IPC call returns `handler_error` (lost/unreadable reply), `plan_blocked` naming KiCad's status (busy/not ready), or `editor_unavailable` (unreachable).
`prefer` falls back to the Rust writer on all of these (applying Rust limits) and reports the reason in `native_bridge_diagnostics`.
A KiCad-native outline the Rust writer refuses can therefore export without relaxing SES validation.
Custom-shape pads export only through the native exporter, which writes each as a polygon; the Rust writer refuses them as `plan_blocked`.
Both exporters keep pad sizes and rounded-rectangle corner radii to the nanometre.
The Rust writer prints pad sizes to six figures.
Native adoption accepts KiCad 11's board-edge keep-outs and rounded-rectangle corner polygons drawn outside the arc at the pad's nominal size.
KiCad writes one DSN class per net class, also when their rules are equal, and native adoption checks each net's class against the board's width, clearance and via; `routing_class_count` and the manifest then follow KiCad's classes that hold a net, while the Rust writer groups nets by their rules.
An empty `kicad_default` class is skipped.
A via KiCad lists that no net's class uses, such as that class's or a locked via's own size, is in the manifest as an `unused_via` (schema 12): the session may repeat it in its library but not route with it. Via diameters and drills are kept to the nanometre, in the manifest's `size_nm` and `drill_nm` (schema 13), and the SES import places vias of that size.
A non-plated slot is a keep-out of the Rust writer's DSN only; adopting a native DSN does not read the keep-outs KiCad writes for holes, so it refuses such a board (`plan_blocked` under `require`, a fallback to the Rust writer under `prefer`).
The Rust writer builds the boundary as KiCad does, from every Edge.Cuts line, arc, rectangle, circle, polygon and curve of the board and of its footprints, and writes each loop inside it, and each footprint loop with a pad outside it, as a keep-out.
Outline refusals give `plan_blocked`.
Fix an open or self-crossing outline or a loop of fewer than three points or of no area: native export would write the bounding box instead of the board.
Where KiCad builds the board's outline and the Rust writer cannot match it (more than one outline, loops that cross or touch, an outline through one vertex twice, an edge shorter than the DSN's micrometre, and a trapezoid or non-normal-padstack pad in a footprint's loop), try native export only if the shared checks pass and the outline diagnostic calls for it.
Native export cannot bypass copper pad restrictions.
Preserves locked straight tracks and through vias as fixed wiring.
The Rust writer gives a locked via of another size than its net class's via a padstack of its own size, which the structure's via list and the manifest leave out; KiCad's native DSN lists it among the structure's vias, and the manifest records it as above.
Supports netted copper zones (planes in Rust and KiCad 10; protected wiring polygons with fill-keepout windows in KiCad 11) and straight, netless board and footprint routing rule areas with whole-micrometre vertices as keep-outs (intersecting canonical copper layers on footprint rule areas with the board's copper stack; footprint keep-outs export through the Rust writer only because KiCad's native DSN writes them in the component `library` image rather than `structure`, so native adoption fails closed with `plan_blocked` under `require` and falls back to the Rust writer under `prefer`); a rule area that allows both tracks and vias is recorded as `fill_only` and listed in `rule_areas_not_exported` instead of being written, and a KiCad 10 native DSN's keep-out for it is removed and counted in `native_keepouts_dropped` (KiCad 11 writes no keep-out for it, so `native_keepouts_dropped` is 0).
Observed on KiCad 11.0.0-rc1, KiCad writes a window for a fill-forbidding rule area into every copper zone, even on layers where the rule area does not apply.
Copperpour passes these windows on (refusing any window that matches no rule area of the board), so the router can see a hole in a zone that KiCad fills, while importing the result creates only tracks, arcs and vias and never changes or refills the board's zones.
Unsupported zone/rule-area forms, unlocked tracks/vias, routed arcs, unsupported geometry, incomplete routing settings and a custom rules file that does not parse give `plan_blocked` in every mode.
Any other `.kicad_dru` is bound to the manifest by its SHA-256: rules that bind only pads are listed in `custom_rules_not_carried`, a file with any other rule in `custom_rules_for_router`, for `route_specctra_dsn` to hand to Freerouting.
A board change during rule capture or before a successful native export finishes gives `conflict` in both modes; after a failed native export the board is not read again (`prefer` writes the Rust DSN from the first capture, and import refuses a session if the board has changed since the export).
Edge.Cuts arcs, circles and curves are flattened within the board's `max_error`, a polygon's own arcs at 1 µm.
The Rust DSN writes net-class track widths and clearances at the DSN's 0.1 µm resolution.
Pads that share a number, such as a connector's two `MP` pads, export as separate pins (`J1-MP`, `J1-MP@1`), and the manifest records each pin's pad UUID.
A native DSN's names for them are matched to the pads by position; two pads of one number at one position are refused.
`nets_to_route` or `nets_not_to_route` (Rust writer only) leaves the other nets in the DSN with their pins, planes and locked copper, in `copperpour_unrouted_*` classes that `route_specctra_dsn` tells Freerouting to ignore; the response and manifest (schema 11) list them as `unrouted_nets`, and the SES import refuses a session that adds copper on one.

#### `route_specctra_dsn`
Route a DSN through the local Freerouting JAR selected as in `check_freerouting` or pinned by `jar_path`.
Its native headless MCP server creates a new SES without cloud upload or replacement.
If `overall_timeout_seconds` is reached before the job ends, the SES is the last board taken from the running job, with `success: false` and `final_state` `OVERALL_TIMEOUT`; with none taken, the call returns `plan_blocked` and no SES.
That timeout response includes `open_nets` computed from the DSN and the SES, with the total `count` and up to `limit` names in `nets` (default 200, 0 for counts only).
Nets the two files cannot settle, including nets joined only through copper zones because neither file holds zone fills, are reported apart in `open_nets.undecided` with a `reason`, and nets in skipped classes appear in neither list.
The owned unauthenticated service is loopback-only, on ports that were free when picked for each launch, so another running Freerouting does not block it; its child is reaped on every exit path.
A missing Java executable or a confirmed older release returns `plan_blocked`.
A DSN without read permission returns `file_not_found`, and a `ses_output_path` whose folder cannot be created or written to (permission, read-only file system, or a file in its place) `invalid_argument`, both before Freerouting starts.
A job that Freerouting ends as `TIMED_OUT`, as when it reaches `job_timeout_seconds`, returns `plan_blocked` and no SES: raise the limit and retry with a new `ses_output_path`.
The project's `.kicad_dru` goes to Freerouting unchanged when the JAR lists `upload_job_kicad_file`; a JAR without it is refused a file whose rules a route could break (`plan_blocked`), and routes as before with one whose rules bind only pads.
A `.kicad_dru` that does not parse is refused.
Classes `export_specctra_dsn` left out of routing (`copperpour_unrouted_NNNN`) are added first to `autorouter.ignore_net_classes` and named in `ignored_net_classes` (a DSN that names them but does not parse, is not UTF-8 and declares one, or writes one outside its `network` classes, is refused); Freerouting still counts their open connections as unrouted.
A Freerouting older than 2.6.0, which still routes ignored classes in its fanout and optimizer, is refused such a DSN (`plan_blocked`).

#### `check_freerouting`
Locate Freerouting across KiCad PCM plugin directories, the macOS app and other local installations, preferring the highest version from 2.3.0 in file names or the macOS launcher config unless `jar_path` is supplied.
Probe the JAR with `-help` (30s timeout, matching the MCP startup budget; `java -version` keeps 10s) and report `engine_found`, `native_mcp_available`, and `bridge_available` as separate observed facts.

#### `plan_specctra_ses_import`
Strictly validate a Freerouting SES against its revision-bound manifest and the exact live board, returning every planned route item and the preserved locked-track/via inventory without mutation.
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when a busy or not-ready live read blocks planning.
A manifest or session it cannot use returns `malformed_file` on that file, and a manifest the live board or its project no longer matches `stale_target`.
Leaves out any segment whose ends a DSN writes as the same point (six significant figures in micrometres), keeps every other point, track and via in place, and reports them in `dropped_tracks` and `dropped_track_count` instead of `tracks` and `track_count`.

#### `apply_specctra_ses`
Preserve the manifest-bound locked straight tracks and through vias, apply a validated SES through KiCad IPC as one undo transaction, verify post-commit IPC read-back, create a separate candidate board, and report direct KiCad DRC evidence (including whether it is clean; schematic parity that did not run is `null`, with a diagnostic when known, and not clean).
Returns `editor_unavailable` when no PCB editor answers at the IPC endpoint (`AS_UNHANDLED` or `AS_UNIMPLEMENTED`), and `plan_blocked` when a busy or not-ready reply arrives before any change stands.
A manifest or session it cannot use returns `malformed_file` on that file, and a manifest the live board or its project no longer matches `stale_target`, before any change.
A pending commit can block import with `ipc_outcome_unknown` before any candidate items are sent.
Leaves out any segment whose ends a DSN writes as the same point (six significant figures in micrometres), keeps every other point, track and via in place, and counts them in `dropped_track_count` instead of `track_count`.
A `candidate_output_path` folder that cannot be created or written to (permission, read-only file system, or a file in its place) returns `invalid_argument` before changing the open board.

#### `plan_routed_board_import`
Read-only: take the tracks and vias a `.kicad_pcb` routed by a script or another router (`routed_board_path`) adds to the live board, and grade them as a plan for `apply_copper`.
The file is compared by geometry (UUIDs, locks and zone fills ignored) and refused (`plan_blocked`) unless it is the board plus straight tracks and vias.
The new copper is tested against the board's and its own, and kicad-cli's DRC runs on copies of the board without and with it under the board's saved project, zones refilled: a new error, or a net with more missing connections between items the board already had, is `plan_blocked` with the findings; so are a missing `.kicad_pro` and net class sizes in KiCad that differ from it.
Answers each net's status, open connections before and after, and copper below its class sizes (`narrowed`), and the new findings.
`success` needs every net with new copper connected, nothing `narrowed`, and `unproven` empty: it lists what the checks could not vouch for.
Apply the returned `plan_revision` with `apply_copper` (`dry_run: false`, no `tracks`, `arcs`, `vias` or `remove`); a board, net classes, saved rules or text variables changed since are `stale_target`.
Other Board Setup changes count only once saved: KiCad does not tell of them.

---

### `placement` · 10 tools
**Purpose:** Placement quality and automation — score, plan decoupling rows, plan BGA fanouts; every plan reports its own before/after score.
**Source:** [`crates/copperpour-tools-pcb/src/tools/placement.rs`](crates/copperpour-tools-pcb/src/tools/placement.rs)

#### `list_footprint_courtyards`
List named footprints with their position, rotation and layer, the board box their courtyard covers (`bbox`) and the same box about the anchor at rotation 0 (`local_bbox`), their size.
A footprint with no courtyard is measured by its pads, one with no pads by its anchor, said in `bbox_source`.
With default `board_source` (`auto`), reads the live board when open in KiCad and otherwise the saved file; `live` and `saved` select the source explicitly.

#### `get_placement_overview`
Describe a footprint placement as numbers: airwire length in total, per net and per footprint, longest airwires, crossings, and per net group (netclasses or `net_groups`) its region, foreign parts inside it and the closest other-net pads.
`image: true` adds a picture.
Live board when open in KiCad, else the saved file.

#### `score_placement`
Score the placement 0-100 with named deductions (courtyard overlaps, off-board parts, connector edge distance, decoupling distance).
Hard failures decide the verdict regardless of the numeric score; a missing outline blocks a pass rather than passing silently.
Off-board and connector-edge checks only count against a provably axis-aligned rectangular outline; any other Edge.Cuts shape (concave, notched, rounded, rotated, multi-boundary) skips them and gets the `outline_unproven` verdict instead of a pass, reported in `outline_shape` (`rectangular` / `unproven` / `missing`) and `outline_unproven`.
A board where no footprint could be scored (`footprints_scored` is 0) gets the `unscored` verdict, never `pass`.
The decoupling check reads `fp_text value` only when the footprint has no `Value` property.
Optional `decoupling_associations` entries (`capacitor_reference`, `ic_reference`, `pin_number`) measure pad-to-pad distance on the named pin's shared non-ground net, even above eight references.
Invalid entries refuse the call.
The `decoupling_associations` result reports the evidence, including `pin_number` for explicit pairs.
Unlisted capacitors keep the fanout limit and connector exemption (`interface_filter_caps`); `unproven_decoupling_caps` explains unproven pairings.
`references` and `sheet_name` score only those footprints, each against the whole board.

#### `place_decoupling_caps`
Plan (dry-run default) or apply a row of decoupling caps beside an IC, from `capacitor_references` the caller supplies — never discovered by shared nets, since GND alone pairs a cap with nearly every IC on the board.
Reports a blocked plan status naming why it can't apply (a target outside the board outline, or no score improvement) before anything is written.

#### `repeat_layout`
Place the footprints of every other placement of a sheet as they are placed on one, with the arithmetic of KiCad's Repeat Layout: matched by symbol instance path over the `anchor_reference`'s sheet and the sheets below it, each turned by the anchors' rotation difference and moved onto its placement's anchor.
Each entry of the reply's `placements` names the footprint it was matched to, `counterpart_reference`, and its target's anchor, `target_reference`.
Refuses (`plan_blocked`), moving nothing, a placement whose footprints differ in number, library footprint, pad count or side.
Unless `copy_routing` is false, copies the reference's tracks, arcs and vias inside the area KiCad's Generate Placement Rule Areas would draw around it onto each target, on the nets the matched pads give them there, replacing the routing inside the target's area; refuses a net that does not become one net there, or a net local to the reference that does not become one local to the target.
On a live board a copy that would touch copper of another net that stays, or a pad with no net that stays if the copy has a net, is refused (`plan_blocked`) unless `allow_copper_conflicts`; the refusal lists it in top-level `copper_check`, a dry run or an apply in `routing.copper_check`.
Writes through `set_component_placements`' copper check and one live KiCad update, or one revision-aware closed-board write.
A missing or unreadable inventory or an outline missing a centred pad blocks even a live preview; the outline test cannot detect stale outlines for off-centre pads.
With no pending commit, a busy or not-ready live editor before the write gives `plan_blocked`, and so does KiCad refusing the update once it confirms dropping the commit, with nothing applied; an unconfirmed drop gives `ipc_outcome_unknown`.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `save_pcb_design_block`
Save a group or a list of `items` (UUIDs) of a saved board as the layout of a KiCad PCB design block, `library` and `name`.
The library comes from the design-block-lib-table beside the board or KiCad's global one; `create_library` makes a missing one beside the board.
A layout is replaced only with `overwrite`, and the block's schematic and description stay.
The board is not changed.
Refuses (`plan_blocked`) a selection without a footprint, or with a nested group, dimension, table, image, text box or tuning pattern.

#### `apply_pcb_design_block`
Place a design block on a closed board as a new group linked to it (`x`, `y`, `rotation`), or apply it again to a `group`, which keeps its position, orientation and nets, and its link unless `block` names another block.
`anchor_reference` names the footprint of the block that `x` and `y` place, or that stays where it is in a group; otherwise the lowest reference, in a group the lowest one matched to a footprint already in it.
Dry run by default; applying takes its `plan_revision` as `expected_plan_revision`.
Footprints are matched by symbol, then by library footprint, value and pads, or by `footprint_map`, which can also add a copy under a new reference.
Each block net becomes the net of the matched pads, otherwise the one `net_map` names, never the one with its name.
The plan lists both, counts the items added and removed by kind, and gives the outside tracks, vias and pads that gain, lose or cross the group's copper, each as a total and its first 50.
That check leaves out zones and takes a custom, trapezoid or chamfered pad by its size only.
An unresolved net or footprint, a layer the board lacks, or inner copper of a board with another layer count blocks the plan and writes nothing: a dry run returns `status` `blocked` with the `reasons`, applying is refused with `plan_blocked`.
Zones come unfilled.
Refused (`conflict`) while KiCad has the board open.

#### `plan_bga_fanout`
Plan a BGA fanout with the pitch detected from the pad grid: dogbone or inline vias for inner pads, stub traces, conservative via sizes.
Apply uses a KiCad undo commit over live IPC and returns structured IPC errors with recovery guidance.
Before writing, apply tests each stub and via against the live board's copper as `route_trace` does and refuses the whole fanout (`plan_blocked`, with `copper_check`) for contact with copper of another net or, on a net, with a pad with no net; the plan alone is not tested.
If KiCad stores any of it, or any other track, arc or via, on another net, the whole fanout is removed, the rest is put back in a second commit and the call fails with `plan_blocked` naming each; an undoing it cannot confirm gives `ipc_outcome_unknown`, and the fanout can still be on the board.
An unresolved commit can block the live write with `ipc_outcome_unknown`.

#### `auto_place_from_schematic`
**Deprecated:** diagnostic planning only.
It can return a deterministic net-clustered starting plan and before/after scores, but autonomous whole-board mutation is retired.
A missing usable board-level Edge.Cuts outline returns `plan_blocked`.
`dry_run: false` returns structured `plan_blocked` without writing; apply bounded, explicit `move_component` operations instead.

#### `refine_placement_force_directed`
**Deprecated:** diagnostic deterministic spring embedder, not a recommended bulk-placement workflow.
Dry-run reports applicability and displacement; non-converged, non-improving (including score ties), hard-fail, off-board, unbounded, or over-limit plans cannot apply.
A missing usable board-level Edge.Cuts outline or one that is not provably rectangular is refused with `plan_blocked` before any plan is made.
Use explicit moves for justified score-neutral changes.

---

### `pcb_export` · 13 tools
**Purpose:** Drawing-sheet fit, Gerber, PDF, SVG, PNG, 3D model, BOM, netlist, pick-and-place, DXF/GenCAD/IPC-2581/ODB++.
**Source:** [`crates/copperpour-tools-pcb/src/tools/pcb_export.rs`](crates/copperpour-tools-pcb/src/tools/pcb_export.rs)

#### `check_board_page_fit`
Check saved Edge.Cuts and item boxes against the inner frame and title block.
Report conflicts and measurement gaps.
For a fully measured non-fit, suggest a landscape ISO A paper and whole-mm centring move when the items box clears both by 5 mm.

#### `export_gerber`
Export Gerber production files for all copper/mask layers using kicad-cli.
A layer KiCad does not know or the board does not have refuses the call.

#### `export_pdf`
Export selected PCB layers to one PDF file using kicad-cli, optionally in black and white.
Without `layers`, plots the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts.
A layer KiCad does not know or the board does not have refuses the call.

#### `export_svg`
Export selected PCB layers to one SVG file using kicad-cli, optionally in black and white.
Without `layers`, plots the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts.
A layer KiCad does not know or the board does not have refuses the call.

#### `render_board_png`
Render layers of the saved board to PNG: a kicad-cli plot rasterized in-process, in KiCad's built-in colours whatever theme the user set.
Returns the path, the pixel dimensions, the `region` drawn and provenance; `inline` adds the image so the caller can look at it.
Draws the whole board, one `region` in board mm, or one footprint, by `reference`, with 2 mm around it.
A region grows to hold whole any stroke-font text at least half inside it.
`side` picks the default layers, and the back is drawn as the board looks from there, left and right exchanged; it defaults to the side the footprint is on.
A region wholly outside the box around the outline and the plotted items, a picture too tall at `width_px`, a `reference` the board does not have, and an `output` that names a KiCad file are `invalid_argument`, and no PNG is written.
A `reference` several footprints share is `ambiguous_target`, listing each KIID: pass the one to draw as `kiid`, or get `stale_target` if it is no longer one of them.
Zone fills are drawn as saved.
Outline-font text is drawn with the fonts KiCad finds on the machine.

#### `export_3d`
Export the PCB as a 3D model using kicad-cli, with explicit control over unspecified footprint models.

#### `check_3d_models`
Audit placed footprints in a `.kicad_pcb` file on disk for missing 3D models or broken/unresolvable model file paths before `export_3d`; skips `dnp` and `board_only` footprints unless requested.

#### `export_bom`
Generate KiCad 10's CSV Bill of Materials from schematic fields.
A child sheet that KiCad 11 refuses is refused naming the project root.

#### `export_interactive_bom`
Export the saved board as an interactive bill of materials for soldering and debugging: one HTML file with the parts grouped into lines by value, footprint and the given `fields`, beside KiCad's plots of both sides (solder mask openings, silkscreen, outline).
Choosing a line, a reference or a part lights it in the table and on the board.
The page filters the lines and zooms the board, and the browser keeps a tick per line for that board file.
The file works offline, loads nothing, and states the board's file name, SHA-256, title, revision and date, and the KiCad and Copperpour versions.
`part_count` covers all listed parts, of which `dnp_count` are DNP, on lines of their own.
Parts excluded from the BOM are left out.
The answer and the page name what is missing: `excluded_from_bom`, `not_drawn` (parts whose geometry could not be read), `layers_not_drawn`, `differing_fields` (fields in which parts on one line differ; give them in `fields` to split the line) and `variants_not_shown` (the base design is shown).
Fields come from the footprints, so they are as of the last update from the schematic, and text variables in them and in the title block stay as written.
On the drawings KiCad resolves them in a copy beside `output`, so a file path or Git hash (`${FILEPATH}`, `${VCSHASH}`) there is the copy's.
`output` must end in `.html` or `.htm`, and an existing file is replaced.

#### `export_netlist`
Export a netlist: `format: "ipc"` writes the board's IPC-D-356 netlist (`pcb export ipcd356`); `format: "kicad"` exports a KiCad netlist from the root schematic beside the board (reported as `source_schematic`), and is refused when that schematic does not exist.
For `format: "spice"` and `"spicemodel"`, `unmodeled_references` lists the parts KiCad wrote without a simulation model, as in `generate_netlist`.
An unknown format is refused before kicad-cli runs.
A child sheet that KiCad 11 refuses is refused naming the project root.

#### `export_position_file`
Generate a component placement (pick-and-place) position file for SMT assembly.

#### `export_dxf`
Export the PCB to DXF, one file per layer KiCad plots, using kicad-cli.
`layers` is required — there is no all-layers default.
A layer KiCad does not know or the board does not have refuses the call.
`files` lists only the files this call wrote, not other files already in `output_dir`.
For mechanical CAD interchange.

#### `export_gencad`
Export the PCB in GenCAD format using kicad-cli.

#### `export_ipc2581`
Export the PCB in IPC-2581 format using kicad-cli — a unified fab/assembly/test data format.
Writes XML to `output`, or with `compress` a zip archive under that same name.

#### `export_odb`
Export the PCB in ODB++ format using kicad-cli — a unified fabrication data format.
Writes one archive file at `output` for `zip` or `tgz`, and a directory there for `none`.

---

## Library

### `library` · 11 tools
**Purpose:** Search, list, inspect and register symbol and footprint libraries, and search 3D models.
**Source:** [`crates/copperpour-tools-library/src/tools/library.rs`](crates/copperpour-tools-library/src/tools/library.rs)

#### `register_footprint_library`
Register a local footprint library directory in the KiCAD global or project library table.
Set `replace_existing` to update a stale URI in place while preserving entry metadata.
Returns `plan_blocked` if the global table path cannot be resolved.
A library table holding non-UTF-8 bytes returns `malformed_file` and nothing is written; an absent table is created.

#### `list_footprint_libraries`
List all registered footprint libraries (global and/or project), with `hidden` beside `disabled` on each row.
Returns `plan_blocked` if the requested global table path cannot be resolved.

#### `list_symbols_in_library`
List symbol names in a `.kicad_sym` file, up to `limit` (default 100), with full `count` and `shown`/`truncated`.

#### `register_symbol_library`
Register a `.kicad_sym` library file in the KiCAD global or project symbol table.
Reports `inserted`/`unchanged`/`updated`; set `replace_existing` to update a stale URI in place while preserving entry metadata.
Returns `plan_blocked` if the global table path cannot be resolved.
A library table holding non-UTF-8 bytes returns `malformed_file` and nothing is written; an absent table is created.

#### `list_symbol_libraries`
List all registered symbol libraries (global and/or project), with `hidden` beside `disabled` on each row.
Returns `plan_blocked` if the requested global table path cannot be resolved.

#### `search_symbols`
Search registered symbol libraries by name or keyword, the project's (`project_dir`) before the global ones, up to `limit` (default 50); `count`/`shown` count returned matches and `truncated` identifies an additional match.
Each `.kicad_sym` library's symbol names are kept between calls while its modified time and length are unchanged; database libraries are read again on each call.
Libraries marked `(hidden)` in the library table, and libraries in a hidden nested table, are left out.
Read-only SQLite database libraries (`.kicad_dbl`) are searched by shown name and mapped columns (symbol, description, keywords, fields), ignoring case.
Unreadable database libraries are named with their reason in `warnings` (omitted when empty), while other libraries' matches are still returned.

#### `list_library_footprints`
List all footprints in a specific registered library (`.pretty` directory).

#### `get_footprint_info`
Return detailed information about a footprint, its 3D models (path, transforms, visibility, opacity), fields, and rule areas (`rule_areas`) included.
Set `include_pads` for pad geometry, including each pad's drill size and shape offset, a custom pad's `custom_shape`, and the `chamfer_ratio` and `chamfered_corners` of a pad with a base chamfer.
Set `include_graphics` (and optionally `graphics_layer`) to inspect the footprint's shapes, KiCad 11's ellipses and elliptical arcs included, and user texts, with geometry, stroke, fill, text, and item IDs; copper with its solder mask open is listed on its copper layer with `solder_mask: true` and its own `solder_mask_margin_mm`.
Lists each field (`fields`) with its text and the keys `set_footprint_metadata`'s `field_placements` takes, and the attributes (`attributes`) and net-tie pad groups (`net_tie_pad_groups`) as written.

#### `search_footprints`
Search registered footprint libraries by name, the project's (`project_dir`) before the global ones, up to `limit` (default 50); `count`/`shown` count returned matches and `truncated` identifies an additional match.

#### `search_3d_models`
Search KiCad's bundled `3dmodels` directory and/or a project's `3dmodels/` folder for `.step`, `.stp`, `.stpz`, `.stp.gz`, `.step.gz`, `.igs`, `.iges`, `.wrl`, `.wrz`, `.x3d`, `.idf`, and `.emn` files by substring, returning KiCad variable paths (`${KICAD*_3DMODEL_DIR}/...` or `${KIPRJMOD}/3dmodels/...`) and resolved paths up to `limit` (default 50).

#### `get_symbol_info`
Return detailed information about a schematic symbol: pins (each with its unit and body style, positioned in the library's frame, where y points up), KiCad's pin count, duplicate-pin warnings, properties, the exclude-from attributes a placement takes, description, the drawing item by item (each with its unit, body style, index and item in `create_symbol`'s vocabulary, a text with its position, angle, font size, and bold, italic and justify when set) and, for `.kicad_sym` libraries, the library's revision, which `set_symbol_graphics` takes.
Name it by `lib_id` or by `library_path` and `symbol_name` in a `.kicad_sym` file, registered or not.
`lib_id` checks the library tables (including hidden libraries and read-only SQLite `.kicad_dbl` database libraries, such as `Parts:Resistors/RES-001`, which return the symbol KiCad builds from the row with no `revision`, ignoring pin-map columns), then the installed libraries if the nickname is a single normal path component without `/`, `\`, `:` or NUL.
A `lib_id` that resolves nowhere or points to a missing or unreadable `.kicad_dbl` or a missing database file returns `file_not_found`; an invalid `.kicad_dbl` returns `malformed_file`, an unreadable database file or an unsupported or otherwise unusable database library (including `;`-separated multi-symbol rows or an unmerged `-wal` file without `-shm`) returns `plan_blocked`, and a missing database key returns `invalid_argument`.
A database library may name its SQLite file by `connection_string`, by an ODBC data source (`dsn`), or by KiCad 11's `"type": "sqlite"` `path`.
The `dblib_sources` table in the server configuration can map a library's exact nickname to its SQLite file path or connection string instead of reading the `.kicad_dbl`'s `source`.
On Linux and macOS, an ODBC data source in a read-only user file is refused with `plan_blocked` because KiCad's ODBC manager ignores `Database` in a read-only user file.

---

### `symbol_editing` · 11 tools
**Purpose:** Author library symbols: create, derive, copy, rename and delete them, and edit their properties, pins and graphics.
**Source:** [`crates/copperpour-tools-library/src/tools/symbol_editing.rs`](crates/copperpour-tools-library/src/tools/symbol_editing.rs)

#### `create_symbol`
Create a new KiCAD schematic symbol and append it to a `.kicad_sym` library, with optional footprint, description, keywords, footprint filters, custom fields and exclude-from attributes (`exclude_from_sim`, `in_bom`, `on_board`, `in_pos_files`).
Escapes quotes and backslashes in pin names and numbers.
Refuses a name the library already defines, `{slash}` read as `/` as KiCad reads it.
A `library_path` that exists but holds non-UTF-8 bytes or does not parse returns `malformed_file` and nothing is written; an absent path creates a new library.

#### `derive_symbol`
Add a symbol that extends another of the same `.kicad_sym` library, as KiCad's New Symbol dialog derives one: copies of the parent's mandatory fields (Footprint and Datasheet empty unless kept, a power symbol's Value set to the new name), the parent's custom fields only when transferred, then `set_symbol_properties`' field arguments; written where KiCad saves it, the name escaped as the dialog escapes it (a space becomes `_`).
Refuses a name the library has, `{slash}` read as `/` as KiCad reads it, a parent it holds in both spellings, and a parent whose chain of `extends` loops.
Answers with the new symbol as `get_symbol_info` reports it.

#### `copy_symbol`
Copy a library symbol (by `lib_id` using the same library lookup as `get_symbol_info`, or `library_path` + `symbol_name`) into a `.kicad_sym` library under a new name, as KiCad's Save As does: unit blocks renamed, the Value following the name when it was the name, a derived symbol's parent chain copied along into another library, or with `flatten` one root symbol as Save As with Flatten writes it, then these field arguments of `set_symbol_properties`: `reference_prefix`, `value`, `footprint`, `datasheet`, `description`, `keywords`, `fp_filters` and `fields`; written where KiCad saves it.
A missing target library is created (`created_library`), folders included, in the source library's format version, without a library table entry.
Refuses a `lib_id` that resolves nowhere (`invalid_argument`), a taken name, for the copy or a parent, libraries of different format versions, a source or parent name defined twice, a broken parent chain, a source or target that is not a regular file, and a symbolic link as target.
Answers with the copy as `get_symbol_info` reports it.

#### `rename_symbol`
Rename a symbol in its `.kicad_sym` library as KiCad's symbol editor does: the symbol and its unit blocks take the new name, derived symbols extend it, and the Value changes when it equals the old name as KiCad reads it; the name is stored escaped as KiCad stores it, and the library keeps KiCad's save order.
Refuses a name in use, `{slash}` read as `/` as KiCad reads it, and a symbol the library holds in both spellings.
Placed symbols keep the old library id.

#### `delete_symbol`
Delete a symbol definition from a `.kicad_sym` library.
A library holding non-UTF-8 bytes returns `malformed_file` and nothing is deleted.

#### `set_symbol_properties`
Set the Reference prefix, Value, Footprint, Datasheet, Description, keywords, footprint filters or custom fields of an existing library symbol, or rename or remove its custom fields, with a revision-checked write, reporting each field's previous and current value.
Empty keywords or filters remove their property.
`field_order` puts named custom fields first, in that order.
`field_placements` moves, turns or hides any field's text, in the symbol's own coordinates.
`exclude_from_sim`, `in_bom`, `on_board` and `in_pos_files` set a root symbol's exclude-from attributes.

#### `set_symbol_graphics`
Append items to one unit and body style of an existing library symbol, or replace or delete one item, chosen by the index and revision `get_symbol_info` lists; a revision that no longer matches the file is refused, as is a derived symbol.
Items are in `create_symbol`'s vocabulary, or texts as `get_symbol_info` lists them, so a replace can move or retext a text; one append takes shapes or texts, not both; written in KiCad 10's layout, with nothing else in the file changed; reports the items written or removed, the unit's graphics after the edit and the new revision.

#### `edit_symbol_pin`
Set the electrical type, graphic style, name, number, position, angle, length or visibility (`hidden`) of one pin of an existing library symbol, chosen by number, by unit or body style where the number is in more than one, and by its current name or connection point where it shares a number in one place, refusing a number KiCad's symbol checker would call a duplicate, with a revision-checked write, reporting each changed part's previous and current value.

#### `edit_symbol_pins`
Change several pins of one existing library symbol in one revision-checked write, each entry choosing a pin and setting its parts as `edit_symbol_pin` does; every entry is checked before anything is written, so one refused entry writes nothing.
Entries choose pins as the library reads before the call, so pins can swap numbers; `keep: "body"` with `length` keeps the pin's end at the body.
Reports each pin's changes in entry order.

#### `add_symbol_pin`
Add one pin to an existing library symbol with `create_symbol`'s pin properties (number, name, type, style, x, y, angle, length, hide), into a unit and body style the symbol already draws, written as KiCad writes a pin where KiCad's save puts it; refuses a number KiCad's symbol checker would report as a duplicate, an undrawn unit and a derived symbol before writing; reports the pin and `derived_symbols`, and warns when it is off the 1.27 mm grid.

#### `delete_symbol_pin`
Remove one pin of an existing library symbol, chosen as `edit_symbol_pin` chooses one (number, then unit or body style, then current name or connection point), refusing an ambiguous choice and a derived symbol before writing; reports the removed pin and the symbols that extend the symbol, which lose it too.

---

### `footprint_editing` · 8 tools
**Purpose:** Author library footprints: create, rename and delete them, and edit their pads, graphics, metadata, 3D models and rule areas.
**Source:** [`crates/copperpour-tools-library/src/tools/footprint_editing.rs`](crates/copperpour-tools-library/src/tools/footprint_editing.rs)

#### `create_footprint`
Create a new footprint (`.kicad_mod`) file at `output` using footprint `name` and a `pads` layout, each pad optionally with a `drill` size and `drill_offset` and, for a rect or roundrect pad, chamfered corners (`chamfer_ratio` with `chamfered_corners`), in the KiCad 10 format KiCad writes, with courtyards on the pad sides, a fab outline, and optional `silkscreen` graphics (`outline`, `pin1_only`, or `none`).
With pads, a `${REFERENCE}` user text is centred on the fab outline unless `fab_reference` is `false`.
Unless `pin1_mark` is `false`, the fab outline has its corner nearest pin 1 cut and `outline` and `pin1_only` add a pin-1 dot where one clears the pads; `pin1_mark: false` draws a plain fab rectangle and no dot, and is refused with `pin1_only` before writing.
Back-only copper uses back layers for the fab and silk graphics and mirrors the user text and the Reference and Value fields on those layers.
Optional `model.rotate` uses the `.kicad_mod` sign (opposite of KiCad's 3D model dialog).
With `replace_existing`, an existing output holding non-UTF-8 bytes returns `malformed_file` and is not replaced.

#### `edit_footprint_pad`
Atomically edit or renumber matching pads, including valid circle/rect/oval/roundrect/custom shape transitions, a roundrect pad's corner ratio, chamfered corners on a rect or roundrect pad (`chamfer_ratio`, `chamfered_corners`, written as KiCad writes a chamfered pad), a custom pad's anchor and primitives (`custom_shape`, replacing the whole list), independent dimensions, a drilled pad's `drill_offset` (set, replaced, or cleared), the pad's layers (written as KiCad writes them), the pad's zone connection override, its fabrication property (castellated, heatsink, testpoint, …), its own solder mask and paste margins, and its own copper clearance and thermal relief width, gap and spoke angle (`clearance`, `thermal_bridge_width`, `thermal_gap`, `thermal_bridge_angle`), each reported with its previous and current value.

#### `set_footprint_graphics`
Atomically append, replace, or delete `line`, `arc`, `rect`, `circle`, `poly` and `text` primitives on one footprint layer; the description lists each type's item fields, every shape requires `stroke_width_mm`, and `rect`, `circle` and `poly` require `fill`.
Items take no `layer`: it comes from the selector, or from the replaced item.
A new user text (`fp_text user`) gets a UUID and is mirrored on a back layer.
Select a user text by `item_id` or exact `text`; several exact text matches return `ambiguous_target` with candidate IDs or layer and position.
Replacing one user text with one `text` keeps its layer, ID, visibility, justification, font style and omitted rotation, size or thickness; drops its old render cache; and refuses bare legacy keywords before writing.
A layer selector matches shapes only, so a layer replace or delete keeps every text, Reference and Value included, and refuses a `text` item.
An `ellipse`, `ellipse_arc` (KiCad 11) or `curve` that `get_footprint_info` lists is selected as the other shapes are, but no item writes one.
Replacement/deletion preserves unrelated source and rejects graphics referenced by a group.
Copper with its solder mask open (`(layers "F.Cu" "F.Mask")`) is on its copper layer: a layer or `item_id` selector finds it and delete removes it.
A shape on `F.Cu` or `B.Cu` takes `solder_mask` and `solder_mask_margin_mm` (a length within KiCad's range, or `inherited`), written as KiCad writes them; a replace of masked copper takes shapes only, each with `solder_mask`, and, when that copper has its own margin, `solder_mask_margin_mm` on each one that keeps the opening.
A copper graphic with another layer list, a graphic with both `layer` and `layers`, and one that repeats its `layer`, `layers` or `solder_mask_margin` (KiCad would read the last) are refused by name and block every selector on their footprint.
Denied inspection returns `file_not_found` without proving absence.
Access or space limits that prevent replacement return `plan_blocked`.

#### `set_footprint_metadata`
Atomically replace a footprint description, tags, supported attributes, Value text, its own solder mask and paste margins, or its net-tie pad groups (`net_tie_pad_groups`, such as `["1, 2"]`, each pad number trimmed and joined with `", "` as KiCad's own net ties hold them, then checked as placement checks them, so a pad the footprint lacks or a pad in two groups is refused) while preserving unrelated source.
Empty tags, attributes or net-tie pad groups remove their block.
Reports each changed field's previous and current value, and warns when attributes drop the footprint type or an attribute it does not accept.
`field_placements` moves, turns, hides, re-layers, resizes or restyles its fields (Reference, Value, user fields) as KiCad writes them, in `set_symbol_properties`' keys plus layer, size, thickness, bold, italic, knockout, mirrored (or mirror `auto`) and alignment.

#### `set_footprint_models`
Atomically append, replace, or delete one or more top-level 3D model blocks with optional offset, scale, and rotation transforms, visibility and opacity, in KiCad's layout; `rotate` uses the `.kicad_mod` sign (opposite of KiCad's 3D model dialog).
Replace keeps a same-path model's visibility and opacity and warns when it drops them.

#### `set_footprint_rule_areas`
Atomically append, replace, or delete rule areas in an existing `.kicad_mod` footprint, optionally targeting one rule area by `item_id` (`replace` or `delete`), in KiCad 10's keepout layout with post-write readback verification.
Preserves pads, graphics, copper zones, groups, and 3D models; un-targeted `replace`/`delete` affects all rule areas returned by `get_footprint_info`, and group-referenced rule areas are refused.

#### `rename_footprint`
Rename a footprint in its `.pretty` library as KiCad's footprint editor does: `NEW_NAME.kicad_mod` with the new name inside, and the Value too when it equals the old name.
Refuses a name in use, including one that differs only in case, and names KiCad cannot use; a case-only rename requires a regular file.
Waits while another `rename_footprint` or `delete_footprint` call works on the same library.
A footprint to rename whose file holds non-UTF-8 bytes returns `malformed_file` and nothing is renamed.
Symbols' Footprint fields and placed footprints keep the old library id.

#### `delete_footprint`
Delete a footprint from its `.pretty` library as KiCad's footprint editor does: its `NAME.kicad_mod` file is removed.
The name must match exactly, case included; refuses a folder that is not a `.pretty` library (`invalid_argument`), a library the system will not remove from and, on Windows, a read-only footprint file, which KiCad does not remove there (`plan_blocked`), a file that went away after the library was listed (`file_not_found`), and a file that changed or went away after it was read (`conflict`); a directory sync that fails after the removal returns `mutation_outcome_uncertain`.
Waits while another `rename_footprint` or `delete_footprint` call works on the same library.
Only regular `*.kicad_mod` files count, the extension matched as KiCad lists it.
Symbols' Footprint fields and placed footprints keep the library id, which no longer resolves.

---

### `library_maintenance` · 3 tools
**Purpose:** Maintain library files as a whole: upgrade their file format with content checked, and remove symbol or footprint library table entries.
**Source:** [`crates/copperpour-tools-library/src/tools/library_upgrade.rs`](crates/copperpour-tools-library/src/tools/library_upgrade.rs), [`crates/copperpour-tools-library/src/tools/library.rs`](crates/copperpour-tools-library/src/tools/library.rs)

#### `upgrade_library`
Upgrade a `.kicad_sym` symbol library or a `.pretty` footprint library to the running KiCad's file format with `kicad-cli`, comparing each older file with its upgraded copy as KiCad reads both, and replacing the older files in one journalled transaction only when none differs; a dry run, the default, reports counts and the files that differ or carry notes.

#### `unregister_footprint_library`
Remove a footprint library entry from the KiCAD global or project library table, reporting `removed` or `unchanged` (nickname absent).
Refuses, writing nothing, while the given project's saved schematic or board still references the nickname.
Returns `plan_blocked` if the global table path cannot be resolved.
A library table holding non-UTF-8 bytes returns `malformed_file` and nothing is written; an absent table reports the nickname absent (`unchanged`).

#### `unregister_symbol_library`
Remove a `.kicad_sym` library entry from the KiCAD global or project symbol table, reporting `removed` or `unchanged` (nickname absent).
Refuses, writing nothing, while the given project's saved schematic or board still references the nickname.
Returns `plan_blocked` if the global table path cannot be resolved.
A library table holding non-UTF-8 bytes returns `malformed_file` and nothing is written; an absent table reports the nickname absent (`unchanged`).

---

### `model_3d` · 2 tools
**Purpose:** Generate approximate package STEP geometry and inspect STEP model extents
and footprint placement without an external CAD runtime.
**Source:** [`crates/copperpour-tools-library/src/tools/model_3d.rs`](crates/copperpour-tools-library/src/tools/model_3d.rs)

#### `create_3d_model`
Create a new AP214 STEP approximation from an explicit body and pin-row boxes, or a single axis-aligned saved F.Fab rectangle with F.CrtYd fallback.
Reports the chosen source and independent solid bounds/colours.
Requires an existing parent directory; refuses existing outputs, never attaches models or edits footprints, and is write-gated through `call_tool`.
See [usage, limits and independent validation](docs/3d-model-generation.md).

#### `get_3d_model_info`
Read an ISO-10303-21 STEP (`.step`/`.stp`) 3D model offline without an external CAD kernel and report its millimetres bounding box, topology counts, and transformed footprint placement for optional `offset`, `scale`, and `rotate` (using `.kicad_mod` sign and KiCad 10.0.9 transform order).
Reports `model_bounds_mm`, `footprint_3d_bounds_mm` (Y up), and `footprint_2d_bounds_mm` (Y down, `y_2d = -y_3d`), with `exact` and `approximation_reasons`.
Read-only; permitted through `call_tool`.

## Integration

### `integration` · 9 tools
**Purpose:** JLCPCB parts database, datasheet URLs.
**Source:** [`crates/copperpour-tools-design/src/tools/integration.rs`](crates/copperpour-tools-design/src/tools/integration.rs); the [local catalog](crates/copperpour-tools-fab/src/sourcing/) and the LCSC and EasyEDA APIs in [`crates/copperpour-tools-design/src/sourcing/`](crates/copperpour-tools-design/src/sourcing/)

#### `download_jlcpcb_database`
Download or update the local JLCPCB parts database cache (SQLite).
Returns `invalid_argument` on `output_path` for invalid, non-file, or unwritable explicit destinations; `plan_blocked` for unresolvable or unusable configured/default paths, feed HTTP/network/data errors, or disk-full failures; `conflict` when an existing catalog cannot be replaced because it is in use or access is denied, or when, without `force`, a file appears at the destination during the download or the destination is a broken link; and `mutation_outcome_uncertain` if replacement rollback, backup cleanup, or post-install verification fails.

#### `search_jlcpcb_parts`
Search the local JLCPCB database by keyword, value, or category.
The query is split on whitespace; a part matches only if every word appears, in any order, in its LCSC number, MPN, package, manufacturer or description (case-insensitive, `%` and `_` literal).
A word that is a value (`20pF`, `4.7uF`, `1k`, `0402`) matches only as a whole value, so `20pF` does not find `220pF`.
`category` keeps parts whose category contains the given text (case-insensitive, `%` and `_` literal).
Results rank in-stock parts first, then as `suggest_jlcpcb_alternatives` ranks them: Basic, then Preferred, then Extended parts, then known price before unknown, price ascending, stock descending, LCSC number.
A missing catalog returns `file_not_found`.

#### `list_jlcpcb_categories`
List the category names of the local JLCPCB database for `search_jlcpcb_parts`' `category` filter: top-level groups with part, in-stock and subcategory counts, or with `contains`, every full `Group / Subcategory` name containing that text.
A missing catalog returns `file_not_found`.

#### `get_jlcpcb_part`
Retrieve full details for a single JLCPCB part by LCSC part number.
A missing catalog returns `file_not_found`.
An ID absent from the catalog returns `invalid_argument`.

#### `import_jlcpcb_part`
Import a symbol and footprint directly from JLCPCB / EasyEDA by LCSC part number (e.g. `C2856837`).
Converts pins, pads, standalone non-plated holes, graphics, and custom properties (LCSC, MPN, Manufacturer, JLCPCB_Class, verified datasheet URL), saves to the project's KiCad symbol and footprint libraries with courtyards on the copper pad sides, writes supported footprint tracks and circles on their mapped silkscreen or fabrication layers, replaces generated silk only when the source silk for that layer is written, preserves rectangular component-body outlines on F.Fab and reports their coverage, preserves straight-sided solid lead artwork on User.4 and component marking circles on User.5, reports skipped footprint records and verified generated fallbacks in footprint_coverage, reports graphics write failures with partial import paths and layer status, and on success registers both in sym-lib-table and fp-lib-table, optionally places the component onto the schematic, and when `include_3d` is true downloads the STEP or VRML (`.wrl`) 3D model, converts EasyEDA offset/rotation to KiCad coordinates, attaches the `(model ...)` entry to the `.kicad_mod` file, and reports the `model_3d` outcome.
Both formats require usable OBJ placement bounds; failures report partial import paths and skip schematic placement.
WRL supplies visualization rather than a STEP solid.
If neither the request nor server config supplies `project_dir`, or if `lcsc_id` is blank, the tool returns `invalid_argument`.
Re-import stops on a failed symbol deletion.
Inspect the library if deletion is uncertain or the next read fails after removal.
An unavailable project directory or denied read of the symbol or footprint to replace returns `file_not_found`.
If the footprint read fails with this kind, inspect `imported.symbol_path` before retrying.
A failed download, a bundle with no parseable pins or pads, or invalid geometry in a supported silkscreen or fabrication graphics batch returns `plan_blocked`.

#### `suggest_jlcpcb_alternatives`
Suggest JLCPCB-stocked parts with the same value in the package a KiCad footprint maps to.
Excludes parts below a stock floor and ranks Basic, then Preferred, then Extended parts, then known price and stock; the response states the LCSC package names matched, the ranking and what was excluded.
A missing catalog returns `file_not_found`.

#### `get_jlcpcb_database_stats`
Statistics about the local JLCPCB cache: part count, category count, file size.
Reports `exists: false` for a missing file and `file_not_found` when the server cannot resolve a catalog path.

#### `enrich_datasheets`
Fetch and cache datasheet URLs for all components in a schematic using the local JLCPCB catalog with LCSC API fallback.

#### `get_datasheet_url`
Retrieve the datasheet URL for a component by MPN or LCSC ID — from the local JLCPCB catalog first, falling back to the LCSC API.
Omitting both identifiers returns `invalid_argument`.

---

## Verification

### `verification` · 8 tools
**Purpose:** DRC, its violations, exclusions and checks' severities, net lengths, reference planes, clearance checks. ERC lives in `sch_export` (`run_erc`), and design rules in `pcb_rules`.
**Source:** [`crates/copperpour-tools-pcb/src/tools/verification.rs`](crates/copperpour-tools-pcb/src/tools/verification.rs)

#### `run_drc`
Run KiCad's configured DRC on the saved board and return up to `limit` violations (default 50), with per-rule `by_rule` counts and `shown`/`truncated`.
Reports the saved snapshot checked, `ignored_checks`, `rules_at_kicad_limit` (each rule whose count reached KiCad's per-rule limit, a floor), and `outcome` coverage, including unchecked schematic parity or skipped creepage.
Optional `sync_live_board` saves the exact live board first; busy or not ready before any sync change gives `plan_blocked`.
Optional `live_board` runs KiCad 11's own DRC on the board open in the PCB Editor, unsaved changes included, without saving; it leaves schematic parity out, replaces the editor's DRC markers, and is `unsupported_capability` on KiCad 10.
`rules` filters the summary by exact name (KiCad 11 reports `text_thickness` as `line_width`), and `output` writes the full report.
An `output` folder that cannot be created or written to (permission, read-only file system, or a file in its place) returns `invalid_argument` before any refill, save, or DRC starts.
Finding items identify ownership by exact UUID where available.
`custom_rules_diagnostic` says why a saved-file result cannot be read as checked by the custom rules, as when KiCad cannot parse the `.kicad_dru`, and is otherwise null.
An unresolved commit can block live sync with `ipc_outcome_unknown` before DRC runs.

#### `set_drc_severity`
Set the severity of named DRC checks (`error`, `warning`, `ignore`) under `board.design_settings.rule_severities` in the `.kicad_pro`, the sibling of `set_erc_severity`.
A check is one KiCad 10.0.6 has, one the file already names, or `line_width` in a KiCad 11 project; any other is refused with the list.
`text_thickness` and `line_width` are one check, which KiCad 11 renamed and extended to silkscreen graphics: either sets it under the name the file's version reads, reported as `key` where it is not the one passed, and naming both is refused.
Changes only the checks named (plus `meta.version` 2 when writing `text_thickness` into a section without `meta`, even if that severity is already there, returning `changed: true`), writes nothing when nothing changes, and returns each check's previous and current severity.
Refuses while KiCad holds the project.

#### `list_drc_exclusions`
List the DRC exclusions stored in the board's saved `.kicad_pro`, each key (KiCad 10) or marker object (KiCad 11) and comment as KiCad stored them, and the findings a fresh kicad-cli DRC of the saved board reports as excluded.
For each exclusion, `matches_current_finding` is false when this DRC excluded no finding it can be (the finding is gone, its check did not run, or KiCad stopped recording that check at its per-check limit), true when that is provable, and null when KiCad's report cannot tell which exclusion or `exclusion`-severity custom rule excluded a finding.
Refuses a project or `.kicad_dru` that changes while DRC runs.
It does not change exclusions: `add_drc_exclusion` and `remove_drc_exclusion` do for a board saved by KiCad 11, and KiCad 10 has no supported API for it.

#### `add_drc_exclusion`
Exclude one finding of the saved board's DRC, with the user's own reason as its `comment`.
The finding is named by its `rule`, `description` and item uuids as `run_drc` returns them; one KiCad no longer reports is `stale_target`, and several alike that are not excluded yet are `ambiguous_target` until `candidate` names one.
KiCad's headless API server writes the exclusion in a private copy of the project, the entry goes into the `.kicad_pro` unchanged, and a fresh kicad-cli DRC has to report the finding as newly excluded, or the result is `mutation_outcome_uncertain`.
A finding without items, one KiCad cannot tell from another and one whose exclusion KiCad cannot read back from its project are refused.
Needs KiCad 11's kicad-cli and a board saved by KiCad 11, and refuses while KiCad holds the board or the project.

#### `remove_drc_exclusion`
Remove one DRC exclusion from the board's `.kicad_pro`, passed as `list_drc_exclusions` returns it; one the project does not store is `stale_target`.
A fresh kicad-cli DRC then has to exclude no finding that only this exclusion explains, or the result is `mutation_outcome_uncertain`.
`still_excluded_findings` lists the findings on the same items that another exclusion or a custom rule can explain.
Needs KiCad 11's kicad-cli and a board saved by KiCad 11, and refuses while KiCad holds the board or the project.

#### `audit_reference_planes`
Report where the tracks and arcs of the nets in `nets` and `netclasses` run over a split or void in the plane of `reference_net` beside them: net, both layers, `start`, `end` and `length_mm`, the longest 200 listed (`truncated`).
A reference layer is a copper layer directly above or below the trace's in the saved stackup that holds a zone of `reference_net`; each is audited on its own, over the trace's whole width.
The fill measured is the one kicad-cli gives a copy of the saved board, so the project is not written.
The antipads of the trace's own vias and pads, and of its pair partner's, are no findings; `layers` gives their length as `own_antipad_mm`.
`status` is `clear` only when nothing is interrupted and `coverage.not_measured` is empty: it names a missing or mismatched stackup, a layer with no reference plane beside it, a zone saved unfilled, a saved fill the refill does not confirm, a zone inside a footprint under a trace (kicad-cli refills none), a net with no traces or with zones or graphic shapes, and tracks or arcs that do not read.
Only zone fill counts as return copper; whether the zone itself is connected, and stitching at layer changes, are not checked.
Part of an antipad can be a finding around a custom or chamfered pad, and where a `.kicad_dru` rule or a pad's own clearance enlarges it.
Unknown nets and classes are refused as `invalid_argument`, a missing kicad-cli as `plan_blocked`, and a board kicad-cli cannot load as `malformed_file`.

#### `list_net_lengths`
Report the routed length of named nets (`length_mm`) as KiCad's DRC measures it for a `length` rule, the skew of each differential pair among them (`skew_mm`, positive less negative) and the spread of named groups (`spread_mm`, longest less shortest).
Runs kicad-cli's DRC on a copy of the saved board under one temporary rule per net, writing nothing to the project.
Refuses a net a KiCad rule condition cannot name alone, and one KiCad gives no length.
A missing kicad-cli is refused as `plan_blocked`, and a board kicad-cli cannot load as `malformed_file`.

#### `check_clearance`
Measure footprint spacing from the live KiCad board when open, otherwise the saved file.
`mode: "anchor"` (default) preserves placement-origin distance and its deprecated `distance_mm` alias.
`mode: "courtyard"` measures transformed authored-courtyard bbox edge distance, reports overlap, and refuses absent/unreadable courtyards or opposite-side comparisons.
Neither mode measures copper clearance; use `run_drc` for that.

#### `get_drc_violations`
Run KiCad's configured DRC on the saved board and return up to `limit` violations (default 50).
Reports totals before `limit`, `shown`/`truncated`, the saved snapshot checked, `ignored_checks`, `rules_at_kicad_limit` (each rule whose count reached KiCad's per-rule limit, a floor), and `outcome` coverage.
Optional `sync_live_board` saves the exact live board first; busy or not ready before any sync change gives `plan_blocked`.
Optional `live_board` runs KiCad 11's own DRC on the board open in the PCB Editor, unsaved changes included, without saving; it leaves schematic parity out, replaces the editor's DRC markers, and is `unsupported_capability` on KiCad 10.
`output` writes the full report.
An `output` folder that cannot be created or written to (permission, read-only file system, or a file in its place) returns `invalid_argument` before any refill, save, or DRC starts.
Finding items identify ownership by exact UUID where available.
`custom_rules_diagnostic` says why a saved-file result cannot be read as checked by the custom rules, as when KiCad cannot parse the `.kicad_dru`, and is otherwise null.
An unresolved commit can block live sync with `ipc_outcome_unknown` before DRC runs.

---

## Configuration

### `config` · 7 tools
**Purpose:** User preferences, project rules, design rules, fab constraints. **Call `load_user_config` at session start.**
**Source:** [`crates/copperpour-tools-design/src/tools/config.rs`](crates/copperpour-tools-design/src/tools/config.rs)

#### `load_user_config`
Load the user's global Copperpour preferences (manufacturers, fab constraints, default passives, design rules).
Call at session start.
`source` says file or defaults; a file that exists (including a broken symbolic link) but cannot be parsed or read is refused (`invalid_configuration`), never replaced by defaults.
Returns `plan_blocked` if the per-user path cannot be resolved.

#### `save_user_config`
Update a user preference using dot-notation, e.g. `fab_constraints.fab_house`.
Keeps every other key, reports the file as read back, and refuses an unreadable, malformed, or non-regular file (including a broken symbolic link) with `invalid_configuration`.
Returns `plan_blocked` if the per-user path cannot be resolved.

#### `load_project_config`
Load project-specific config from `<project_dir>/.copperpour/project.json` (merged over user config by `get_effective_config`).
`source` says file or defaults; an unusable file (including a broken symbolic link) is refused (`invalid_configuration`), and `project_dir` returns `invalid_argument` when blank or when omitted without a configured default.

#### `save_project_config`
Save a project-specific rule or override using dot-notation.
Refuses an unreadable, malformed, or non-regular project config file (including a broken symbolic link) with `invalid_configuration`, and returns `invalid_argument` when `project_dir` is blank or when it is omitted without a configured default.

#### `get_effective_config`
Return the merged config (user config or defaults + project overrides) with `sources` for each half.
The config Claude should use for design decisions; refuses rather than merge defaults in place of a file that cannot be used.
Returns `invalid_argument` if `project_dir` is blank, and otherwise `plan_blocked` if the per-user path cannot be resolved.

#### `add_design_rule`
Add a natural-language design rule Claude should follow.
Examples: "Always use 100nF X7R for MCU decoupling within 3mm of power pin".
For project scope, returns `invalid_argument` when `project_dir` is blank or when it is omitted without a configured default; for user scope, returns `plan_blocked` if the per-user path cannot be resolved.

#### `list_design_rules`
List all active design rules (user-level + project-level).
Returns `invalid_argument` if `project_dir` is blank, and otherwise `plan_blocked` if the per-user path cannot be resolved.

---

## Design Review

### `design_review` · 6 tools
**Purpose:** AI-powered design audits: decoupling, connections, power rails, DFM, BOM health.
**Source:** [`crates/copperpour-tools-design/src/tools/design_review.rs`](crates/copperpour-tools-design/src/tools/design_review.rs)

#### `audit_decoupling`
Audit schematic connectivity between IC power nets and decoupling capacitors; findings use primary net names.
Does not measure PCB placement distance.
Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance.

#### `audit_connections`
Check that a part's first SDA and SCL pins, and its pins named RESET, NRST or RST, have a pull-up resistor when their net is named: one to a net that has a part's supply pin on it or a rail's name.
For a reset pin, a resistor to ground counts too.
Each resistor of an array counts alone, told apart by the pin names of KiCad's `R_Pack` and `R_Network` symbols; a part of more than two pins with other names counts for none.
Nothing else is checked.
Findings use primary net names.
Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance, where a resistor on any sheet counts for a globally named net and a net that crosses by hierarchical labels is judged per sheet.

#### `audit_power_rails`
Check power rail integrity: missing bulk capacitance, no test points, missing regulator output caps.
Reports the primary name of each rail.
Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance and pools only global rails across sheets.

#### `audit_manufacturing`
Basic DFM checks on the saved `.kicad_pcb`: checks whether `Edge.Cuts` appears in the saved board text (does not verify a drawn outline), reports front/back (`F.Cu`/`B.Cu`) footprint counts and adds an `info` finding when both sides have footprints, warns when two footprints with a readable `Reference` property and placement have anchors less than 1 mm apart (including opposite sides; does not inspect silkscreen geometry), and compares the minimum track width rule in the same-stem `.kicad_pro` (not routed track widths) against the selected fab profile's limit; once the board is read, `diagnostics` says when that comparison did not run.
`fab_house` matches in any case; one without a profile of its own uses the generic profile's minimum track width, and `summary` says so.
With `profile: "jlcpcb_2layer"`, also measures the saved board against JLCPCB's 2-layer limits: hole overlaps, hole-to-hole and hole-to-edge webs (the edge limit is derived from published tolerances), solder-mask bridges and silkscreen; each check names its limit and source and lists what it could not measure, and `profile.complete` is true only when nothing was missed ([limits](docs/JLCPCB_2_LAYER_PROFILE.md)).

#### `run_design_review`
Run all available audit checks across every reachable schematic sheet and produce a consolidated report with status, coverage, and diagnostics.
Net findings use the same primary names as the individual audits.
Returns `INCOMPLETE` rather than approval when coverage is partial or failed.
The DRC summary names the checks KiCad's report lists as ignored.

#### `check_bom_health`
Check the BOM for missing values and footprints, and for `U` references with no `MPN` or `LCSC` (a blank value counts as missing).
It does not check stock, lifecycle or distributor availability.
Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance.

#### `check_design_requirements`
Check a saved project against a JSON file of written requirements (`requirements_path`), such as what its datasheets demand, using KiCad's own netlist of the whole hierarchy.
Kinds: `pin_net` and `pin_unconnected` (where a pin must be), `supply_pin` (a pin's rail, and the rail's voltage from the file's `rails` inside the range the pin accepts), `parts_between` (how many fitted two-pin parts of a value join two nets, or with `fitted: false` how many are drawn there and marked Do Not Populate) and `decoupling` (how many fitted capacitors, `C1`, `C2` and so on, of at least a value stand from a pin's net to ground).
A part of another value between the nets fails `parts_between`, a fitted one also with `fitted: false`, unless `allow_other_values`.
A part of more than two pins, all on the two nets, counts as one whose value cannot be read.
`pin` is a number or a name, and a name covers every pin that has it; nets are KiCad's full names.
A number wins over a name: where a pin's name is another pin's number, as on some BGA parts, give the pin by its own number.
A name without its overbar finds the pin, `RESET` for `~{RESET}`, unless another pin is named just so.
A part excluded from the board is never counted.
Each requirement is `pass`, `fail` or `not_checked` with what was found, and its `citation` if the file gives one; `verdict` is `PASS` only when all pass, `INCOMPLETE` when none fails but some could not be checked.
Lists up to `limit` (default 50) that do not pass, and those that do with `include_passed`.
A mistake in the file is `malformed_file` with the reason: broken JSON by its line, a mistake in a requirement by its id.
A file that is not text is `invalid_argument`.
Pass the root schematic; reads saved files, needs kicad-cli, and checks no placement or copper.

#### `compare_kicad_files`
Compare two saved versions (`before` and `after`) of a KiCad board (`.kicad_pcb`), schematic (`.kicad_sch`), symbol library (`.kicad_sym`), or footprint library folder (`.pretty`) using KiCad 11's `kicad-cli pcb|sch|sym|fp diff`.
Requires KiCad 11 or later; on KiCad 10 it returns `unsupported_capability`.
For a single `.kicad_mod` file, pass the `.pretty` folder that holds it.
Returns `differences_found`, `counts` and `counts_by_type` across all changes, and up to `limit` items (default 50; `0` for counts only) with `box_mm`, old and new `properties`, and nested `items` for modified objects.
A schematic is compared across its whole hierarchy from the given root, so each version needs its child sheet files beside it; a change on a sheet used twice is listed once per use, and a missing or unparseable child sheet is refused as `file_not_found` or `malformed_file`.
Single sheet files can also be compared alone.
If a compared file (including a child sheet or a file inside a `.pretty` folder) is saved between KiCad runs in a call with modified items or an image, the call is refused as `conflict` with `error.paths` naming the changed files; comparing again is safe because nothing is written.
For boards, `not_compared` states what KiCad omits (net-only moves, changed pad shapes, moved or resized items inside a footprint, and teardrops), so no differences does not prove two boards equal.
With `include_image: true` (boards only), returns a PNG rendered from KiCad's SVG with added items in green, removed in red, and modified in amber.
Reads saved files only, does not see unsaved editor changes, and does not compare git revisions or merge files.

---

## Templates

### `templates` · 4 tools
**Purpose:** Reference circuit library — USB-C, LDO, buck converter, STM32, I2C, LED — verified component values.
**Source:** [`crates/copperpour-tools-design/src/tools/templates.rs`](crates/copperpour-tools-design/src/tools/templates.rs)

**Built-in templates** (loaded by `load_all_templates` in `templates.rs`):
`usb_c_5v_sink`, `ldo_3v3`, `stm32_minimal`, `i2c_pullups`, `led_indicator`, `buck_converter`.

#### `search_templates`
Search the reference circuit template library.
Returns matches for common subcircuits; templates have verified component values.

#### `get_template`
Get full details for a template: components, connections, design notes.
Use the template ID from `search_templates`.
An unknown ID returns `invalid_argument` for `template_id`.

#### `apply_template`
Instantiate a template into the current schematic.
An unknown ID returns `invalid_argument` for `template_id`, as does a template field whose JSON type is wrong (`components[].footprint`, `pwr_flags`, `no_connects`), before writing.
A missing schematic returns `file_not_found`, a directory `invalid_argument` on `schematic`, and a non-UTF-8, unparseable or non-`kicad_sch` sheet `malformed_file`, before writing; an unpreparable lock directory returns `conflict`.
A failed read of the in-memory candidate's designators returns `plan_blocked`.
A library symbol that cannot be resolved or prepared also returns `plan_blocked`.
The install fallback for template symbols uses the same nickname rule as `add_schematic_component`.
Places components with space for labelled stubs, in a column from `position_x`/`position_y` that, when the sheet's drawing area is known, continues in new columns to the right before the frame's bottom or the title block.
A template that still cannot fit inside the frame, with room for its net labels, returns `plan_blocked` before anything is written, naming the part and the frame edge.
When the drawing area cannot be read, `drawing_area_unavailable` gives the reason and placement stays one column.
Wires resolvable connection-map entries; `net_mappings` re-binds template nets.
Inspect saved `connections_made`, `connections_unresolved`, `unconnected_pins` and `joined_existing_nets`.
Placement and each net are separate writes.
The deprecated `connections_to_wire` is the mapped guide, not outstanding work.
A component's `footprint` is copied onto its placed symbol.
`pwr_flags` lists rails that get a `PWR_FLAG` on one connected pin, reported in `power_flags_placed` and `power_flags_unresolved`; a rail whose saved net already has a `power_out` pin, including an existing `PWR_FLAG`, is not written and is reported in `power_flags_placed` with `already_driven` and `driven_by`.
When template wiring puts a `power_out` pin on a net that already has a `PWR_FLAG`, the flag stays and is reported in `redundant_power_flags` with `net`, `flag` and `driven_by` so the caller can delete it.
`no_connects` lists pins that get a no-connect flag after wiring and are reported in `no_connects_placed` and `no_connects_unresolved`.
A marker write that may have landed returns `mutation_outcome_uncertain` with `uncertain_target`, the completed work and `markers_not_attempted`.

#### `list_template_categories`
List all available template categories and the number of templates in each.

---

## Manufacturing

### `manufacturing` · 4 tools
**Purpose:** Design-to-fab pipeline: export Gerber+BOM+positions package, validate for fab house, estimate cost.
**Source:** [`crates/copperpour-tools-fab/src/tools/manufacturing.rs`](crates/copperpour-tools-fab/src/tools/manufacturing.rs); fab house profiles and JLCPCB assembly in [`crates/copperpour-tools-fab/src/fab/`](crates/copperpour-tools-fab/src/fab/)

#### `export_manufacturing_package`
Generate Gerbers, drill, fab-house BOM, and pick-and-place.
JLCPCB assembly requires the exact board open with IPC enabled: native pad-box midpoints and board exports share a stable live snapshot, then versioned CPL corrections apply.
Geometry and correction evidence remain separate; Component Placements preview is required.
The whole evidence is written beside the CPL (`placement_orientation.evidence_path`); the response counts its lists and returns up to `limit` applied corrections (default 50).
For a package exported from the saved board, a missing board file returns `file_not_found`; for any package, an `output_dir` that is or lies under a file, or holds a file named `gerbers`, returns `invalid_argument`, before anything is exported.
Assembly, the default, needs `schematic`: without it the call returns `invalid_argument`, and a missing schematic or CPL correction policy file returns `file_not_found`, also before anything is exported.
An incomplete package returns `handler_error` naming the failed steps, with the files written and the warnings to resolve.
Files already in `output_dir` or its `gerbers` folder that the run did not write stay there, and a warning gives their number and names up to 20.
`fab_house` matches in any case; one without a profile of its own gets the generic profile, with assembly files in KiCad's native format, and a package's `summary` says so.

#### `validate_for_manufacturing`
Board pre-flight before ordering: checks outline, the minimum track width set in the board's `.kicad_pro` against the fab's (a warning when it cannot be read), footprints, routing evidence, and complete DRC results.
Returns the verdict first and up to `limit` issues (default 50) with `issues_count`; optional `output` writes them all.
The DRC summary names the checks KiCad's report lists as ignored.
`fab_house` matches in any case; one without a profile of its own uses the generic profile's minimum track width, and `summary` says so.

#### `generate_jlcpcb_order_link`
Upload the JLCPCB package (Gerbers, drills, and for assembly an EasyEDA-format BOM and CPL) to JLCPCB through EasyEDA's order endpoint and return the quote link JLCPCB gives, which opens with the files loaded after a JLCPCB login.
DRC checks the exported board before upload unless skipped.
An incomplete package, a DRC execution failure, missing unconnected-item evidence, DRC errors, or an unmeasurable outline returns `plan_blocked` with `upload_outcome: not_sent`.
Local export and staging can run before the refusal.
A PCB-only order of a missing board, or an assembly order of a missing schematic or CPL correction policy file, returns `file_not_found` before anything is exported.
An upload request that fails before sending returns `handler_error` with `upload_outcome: not_sent`; files sent, or possibly sent, without a usable link return `mutation_outcome_uncertain` with `order_id`: inspect before retrying.
Places no order.
Needs the `jlcpcb` build feature.

#### `estimate_cost`
Estimate total manufacturing cost from board dimensions, layers, and the parts the BOM lists, with an itemized breakdown.
For JLCPCB, parts with an `LCSC` field are priced from the local catalog at the price break for the order's quantity, plus the fee per unique Extended part, and the response lists which parts were priced from data.
`fab_house` matches in any case; `oshpark` and any value without a profile of its own get generic bare-board prices, and `notes` says so.

#### `get_gerber_info`
Inspect a Gerber or Excellon drill file using KiCad 11's `kicad-cli gerber info --format json --area --strict`, returning file type, item and aperture counts, bounding box, copper area, units, `area_units`, and `is_empty` (`item_count == 0`).
`bounding_box` is in KiCad's Y-down board frame (the file's Y negated), with its origin at the top-left corner.
KiCad does not detect a file cut off before its end marker, so such a file returns partial metrics.
Returns `unsupported_capability` on KiCad 10, `plan_blocked` if `kicad-cli` is missing, `file_not_found` for a missing file, `invalid_argument` for invalid options or non-regular files, and `malformed_file` for corrupt inputs.

#### `compare_gerbers`
Compare two Gerber or Excellon drill files using KiCad 11's `kicad-cli gerber diff --format json --strict`, passing `--no-align` by default so bounding-box shifts and coordinate regressions are caught unless `align_bounding_boxes` is true.
Derives `has_differences` and `identical` directly from added and removed areas so empty-vs-nonempty comparisons are not hidden behind KiCad's `0%` / `within_threshold: true`.
When `include_diff_image` is true, renders a diff PNG in a temporary directory and attaches it as an inline base64 PNG content block alongside actual pixel dimensions; returns `plan_blocked` if neither file has any copper area and KiCad cannot render a diff PNG.
Returns `unsupported_capability` on KiCad 10, `plan_blocked` if `kicad-cli` is missing, `file_not_found` for a missing file, `invalid_argument` for invalid options or non-regular files, and `malformed_file` naming the corrupt input.

#### `render_gerber_png`
Render a single Gerber or Excellon drill file to PNG using KiCad 11's `kicad-cli gerber convert png --strict` in a temporary directory and return actual PNG pixel dimensions alongside the inline base64 PNG content block.
Supports `dpi`, `width_px`, `height_px`, `antialias`, `transparent`, `#RRGGBB` `foreground`/`background` colors (`background` is rejected when `transparent` is true), and an optional `viewport` crop in the same Y-down frame as `get_gerber_info`'s `bounding_box`.
Disambiguates KiCad 11's exit-2 `"no draw items"` failure via `gerber info --strict`, returning `plan_blocked` for valid empty files and `malformed_file` for corrupt files; returns `unsupported_capability` on KiCad 10, `plan_blocked` if `kicad-cli` is missing, `file_not_found` for a missing file, and `invalid_argument` for invalid options or non-regular files.

---

## DRC entry points

Use `run_drc` for an interactive summary and `get_drc_violations` in an export
workflow. Both use `tools::drc` for synchronization, refill ordering and source
evidence, and `cli::run_drc` for parsing and item ownership. By default they
check the saved file. Standalone refill waits for completion and leaves saving
to the caller. See [DRC synchronization](docs/DRC_SYNCHRONIZATION.md).

## Regenerating this doc

Update tool entries from the `tool!(...)` definitions in the area crates'
`src/tools/` directories. Each tool has a `####` heading, with each sentence below it
on a line of its own, however long, so that fewer PRs conflict. At release,
`cargo xtask fix-doc-counts` updates the totals from the registry; each toolset's
entries must then match its `tools()` list.
