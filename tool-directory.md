# Copperpour — Tool Directory

Canonical reference for every MCP tool exposed by Copperpour. Generated from the Rust source (not from hand-maintained prose), so it reflects what the binary actually serves.

**Source of truth**
- Toolset metadata + declared counts: `crates/copperpour-core/src/router/registry.rs` (`ALL_TOOLSETS`)
- Meta-tool definitions: `crates/copperpour-core/src/router/meta_tools.rs` (`meta_tool_descriptions()`)
- Per-tool names + descriptions: `crates/copperpour-core/src/tools/<toolset>.rs` (each `tool!(…)` in the `tools()` vec)

Compatibility notes for removed or narrowed arguments are recorded in
[`docs/API_MIGRATIONS.md`](docs/API_MIGRATIONS.md), and in
[`docs/api-migrations/`](docs/api-migrations/) until they are released.

## Overview

- **27 toolsets** organized into 10 categories
- **307 registered tools** + **12 always-visible meta-tools** = **319 total**
- **Discovery pattern**: the server pre-loads only the **starter kit** (`project`, `config`) so baseline `tools/list` costs ~2K tokens instead of ~23K. The LLM reads `list_toolboxes` → calls `load_toolset(name)` to expose additional tools on demand; `unload_toolset(name)` prunes them. `tools/list_changed` is notified on every mutation. If the LLM calls a tool whose toolset isn't loaded, the error names the owning toolset so recovery is a single `load_toolset` hop. `load_toolset` also accepts an array of names to load several toolsets with a single `tools/list` refresh.
- **Observability**: every `tools/call` is recorded — ring buffer of the last 100 calls + per-tool counters + JSONL at `<copperpour dir>/logs/calls.jsonl`. The LLM self-diagnoses via `get_recent_calls` and `server_stats`.

## Meta-tools (always visible)

Twelve cross-platform tools, grouped into *guidance*, *discovery/routing*, *observability*,
*runtime diagnostics* and *issue reporting*. The standalone Unix executable running exclusively
over stdio also advertises `reload_server`; embedded, HTTP, mixed-transport,
and Windows servers do not.

### Guidance

| Tool | Purpose |
|------|---------|
| `get_guidance` | Read this build’s bundled skills and references without installing files. Omit `path` to list all exact bundle paths; pass a listed path such as `copperpour/SKILL.md` to return MCP-shaped `contents`. Read-only, always visible, no filesystem or network fallback. |

### Discovery / routing

| Tool | Purpose |
|------|---------|
| `list_toolboxes` | List all 27 toolsets with category, tool count, and whether each is currently loaded. The LLM's starting point. |
| `find_tools` | Search registered KiCad tools by name or capability across loaded and unloaded toolsets. Returns ranked tool names, descriptions, owning toolsets, and load state without changing the listing. |
| `load_toolset` | Load a toolset by name to expose its tools in `tools/list`. Returns the list of tools added. |
| `call_tool` | Call a tool by name, whether or not its toolset is loaded or listed. `tools/list` does not change. For clients that never see tools added after their first listing. Runs only the reviewed read-only tools unless the operator sets `call_tool_allow_writes = true` in the server configuration; anything else is refused with `tool_not_permitted` before it runs. Never runs itself or `reload_server`. |
| `unload_toolset` | Unload a toolset to prune its tools from `tools/list`. Use when switching tasks to keep context small. |
| `get_active_toolsets` | Return the currently loaded toolsets and how many tools each provides. |

### Observability

| Tool | Purpose |
|------|---------|
| `get_recent_calls` | Last N tool calls (newest first) — `call_id`, tool, toolset, duration, status (ok/error/not_found), `error_kind`. The LLM's debug log. Default limit 20, max 100. |
| `server_stats` | Uptime, total/error call counts, per-tool totals + errors, and the JSONL log path. |

### Runtime diagnostics

| Tool | Purpose |
|------|---------|
| `get_installation_info` | Report the serving build version and commit, executable path, verified install source, on-disk binary version, cached KiCad CLI and IPC prerequisite health with an explicit refresh option, redacted IPC endpoint provenance, proven stale-process evidence, platform-specific restart guidance, and whether installed skills, agents, and hooks match this build's bundle. |

### Issue reporting

| Tool | Purpose |
|------|---------|
| `report_issue` | Send a structured Copperpour bug report or feature request to Sentry (or send locally captured pending reports by ID) and return the Sentry event ID(s). Scrubs paths, usernames, hostnames, and IPs; never includes design files or tool arguments/results. Requires the `issue-reporting` feature (on by default; omitted from `--no-default-features` offline builds). |
| `discard_pending_reports` | Discard locally stored pending crash/error reports without sending them, optionally setting `issue_reporting.capture = false` (`never_ask: true`). Requires the `issue-reporting` feature. |

### Unix stdio maintenance

| Tool | Purpose |
|------|---------|
| `reload_server` | After explicit confirmation, open and validate the on-disk Copperpour binary, preserve the original argv (including `--config`), flush the reply, stop accepting requests, release process bookkeeping, recheck the candidate identity at the final handoff, and replace the current standalone Unix stdio process image. Linux executes the open file directly. Version comparisons ignore development Git commit suffixes. Same-version development rebuilds require `allow_same_version=true`; downgrades are refused. |

---

## Project

### `project` · 7 tools
**Purpose:** Create, open, save, rename, snapshot KiCAD projects, and launch the live schematic viewer.
**Source:** [`crates/copperpour-core/src/tools/project.rs`](crates/copperpour-core/src/tools/project.rs)

| Tool | Description |
|------|-------------|
| `create_project` | Create a new KiCAD project at the given path. Creates the directory, a blank `.kicad_pro`, empty `.kicad_sch`, and blank `.kicad_pcb`; refuses to replace any existing project file. |
| `open_project` | List PCB documents open in the running KiCad UI and optionally check a specific `.kicad_pro` or `.kicad_pcb` path over IPC; when KiCad does not answer, `ipc_failure` names why. |
| `save_project` | Save the currently open PCB board file via KiCAD IPC. Requires KiCAD to be running with IPC enabled. |
| `get_project_info` | Read project metadata from a `.kicad_pro` file. Returns name, schematic/PCB paths, last-modified time, project-file format version, and the generator versions recorded by the sibling design files. |
| `rename_project` | Rename the `.kicad_pro`/`.kicad_sch`/`.kicad_pcb`/`.kicad_prl` files *and* the internal references that carry the old name. Renaming the files alone makes KiCad treat the design as unannotated, losing every reference designator, because each symbol instance stores `(project "name")`. Supports `dry_run` and reports destination collisions detected during preflight, for the files, the `-backups` folder and the folder renamed by `rename_directory`, as `conflict`. |
| `snapshot_project` | Export the schematic and PCB to PDF as a timestamped snapshot/checkpoint. Useful before major edits. |
| `open_schematic_viewer` | Open a context-owned browser viewer for saved schematics; returns a private loopback URL. Set `open_browser: false` for headless use. Startup failures return `plan_blocked`. |

### `editor_navigation` · 5 tools
**Purpose:** Observe and semantically navigate exact KiCad editor, document, sheet, selection, and cross-probe context.
**Source:** [`crates/copperpour-core/src/tools/editor_navigation.rs`](crates/copperpour-core/src/tools/editor_navigation.rs)

| Tool | Description |
|------|-------------|
| `get_editor_state` | Observe the configured KiCad IPC endpoint's running version, addressable schematic/PCB editors, exact open document identities, capability availability, and explicit active-context limitations. |
| `get_editor_selection` | Read the selection from one exact editor, project, document, and hierarchical sheet instance with stable KIID/UUID identities and document-readback freshness checks. |
| `resolve_navigation_target` | Resolve an exact open project/document/sheet object by stable KIID, or by a human reference only when saved KiCad structure yields one unambiguous candidate. |
| `mutate_editor_selection` | Clear, add to, or remove from one exact editor selection after saved-object validation; report success only when a fresh typed selection readback proves the complete requested set transition. |
| `resolve_cross_probe_target` | Resolve an exact schematic-symbol/PCB-footprint destination in either direction from saved KiCad symbol-path linkage, while proving both explicit live document contexts and performing no activation or selection. |

---

## Schematic

### `sch_components` · 19 tools
**Purpose:** Add, edit, move, rotate, mirror, and delete schematic symbols.
**Source:** [`crates/copperpour-core/src/tools/sch_components.rs`](crates/copperpour-core/src/tools/sch_components.rs)

| Tool | Description |
|------|-------------|
| `add_schematic_component` | Add a symbol from a KiCAD library to the schematic. Snaps to the 1.27mm grid, accepts only exact multiples of 90° for `rotation`, copies the library Value and Footprint unless explicitly overridden, preserves every saved hierarchy instance, and reports committed-file readback. Set `autoplace_fields` to try clearer positions for the new Reference and Value. Refuses stale instance metadata or an already held numbered reference before writing. Also refuses `Reference`, `Value`, `Footprint` or `DNP` in any case, or a non-string value, in `fields` before writing; another case of `Datasheet` or `Description` overrides that field. If the numbered reference check cannot read the in-memory candidate's designators, returns `plan_blocked`. Returns `plan_blocked` if the library symbol cannot be resolved or prepared. |
| `delete_schematic_component` | Remove a component and all of its placed units by reference designator. |
| `edit_schematic_component` | Update or remove shared fields, and set KiCad's native `dnp`, `in_bom`, `on_board`, `exclude_from_sim` and `in_pos_files` flags, consistently across every placed unit of a component, and move or hide any field's text. |
| `get_schematic_component` | Get shared properties, the `dnp` state and every placed unit's position for a component. |
| `list_schematic_components` | List all symbol instances with positions, values, footprints, `dnp` state, and properties. |
| `move_schematic_component` | Move the lowest-numbered unit to a new position and translate every other unit by the same delta, or, with `unit`, move that placed unit alone. Does NOT adjust connected wires. Junction dots are re-judged, and a no-connect flag travels with the pin it protects. |
| `rotate_schematic_component` | Set the lowest-numbered unit's absolute rotation and rotate every other unit by the same delta. The requested and selected saved angles must be exact multiples of 90°. Does NOT adjust connected wires; junction dots are re-judged where the pins turned, and a no-connect flag travels with the pin it protects. Set `autoplace_fields` to preview; apply with the preview's `revision`, `turn`, and field `approvals`. |
| `mirror_schematic_component` | Set or clear a placed component's mirror (`x`, `y` or `none`), on every placed unit or, with `unit`, on one unit alone. Refuses a selected unit with a saved angle that is not an exact multiple of 90°. Field text reflects with the body. The orientation is stored in the rotation and mirror pair eeschema writes, so the stored rotation can change (180° with `x` is stored as 0° with `y`), and a later `rotate_schematic_component` works from that stored angle; `mirrored_units` reports each selected unit as written, and a call that changes nothing does not rewrite the file. Does NOT adjust connected wires; junction dots are re-judged where the pins moved, and a no-connect flag travels with the pin it protects. |
| `move_connected` | Not implemented: always refuses. Use `move_schematic_component` to move the symbol only, then re-route or use `connect_pins` for the affected nets. |
| `move_region` | Move all symbols within a bounding box by a given offset. With `include: "all"`, move everything in the box as one rigid block (wires, buses, junctions, labels, no-connects, sheets), refusing when a wire, bus, symbol or sheet crosses the edge or a pin's net or a named net would change. |
| `annotate_schematic` | Number `?` designators the way eeschema's Tools → Annotate does (first free number in the project, ascending X per sheet instance, numbers reserved across every instance in the file, both places written). The units of one multi-unit part share one designator. Separate parts sharing a designator are reported as `unresolved` with a `partial` outcome, or renumbered with `resolve_duplicates`; a shared designator that could be a package is never renumbered. Annotates one project's instance records (`project`, default the schematic's owner). With `schematic_scope: "hierarchy"` on the project's root it annotates every sheet instance at once, in eeschema's page order, finding duplicates across sheets, in one transaction. Copperpour's own implementation; kicad-cli has no annotate command. |
| `get_schematic_pin_locations` | Get exact (X,Y) coordinates of every pin on every placed unit, accounting for rotation/mirroring, plus each pin's `orientation_degrees` and `length_mm` and each placement's `mirror_x`/`mirror_y`. |
| `batch_get_schematic_pin_locations` | Get pin locations for multiple components in a single file read, with the same fields. |
| `add_component_annotation` | Add or update a custom property supplied as `key` and `value` across every placed unit of a component. A key named `DNP` is refused: set the native attribute with `edit_schematic_component`'s `dnp`. |
| `group_components` | Add or update a group property across every placed unit of multiple components. |
| `replace_component` | Replace every placed unit's `lib_id`, clear its sheet-local alias, and preserve and validate its unit number. Refuse repeated IDs on a selected placement before writing. Write new definitions in KiCad layout and report the old embedded definition as `removed_lib_symbol` when its last use is replaced. `update_fields` lists fields that take the new symbol's text, as KiCad's Change Symbol "Update field text": a missing custom field is added from the library, an empty or missing library field and a power symbol's Value stay; reported in `updated_fields`, `added_fields`, `kept_fields`. Returns `plan_blocked` if the replacement symbol cannot be resolved or prepared. |
| `update_symbols_from_library` | Re-embed placed symbols' definitions from their libraries, like KiCad's "Update Symbols from Library", and embed one the sheet lacks (reported in `added`). Write new and refreshed definitions in KiCad layout. Refuses a symbol whose pins moved or disappeared (wires attach at pin coordinates) unless `allow_pin_moves` is set. |
| `reset_schematic_field_positions` | Move each symbol's Reference and Value text back to its library anchor, through the symbol's rotation — KiCad's "Reset field text positions". Repairs sheets whose fields sit at a uniform offset. |
| `get_schematic_view` | Render a sheet with kicad-cli and return the path to the SVG it wrote. There is no PNG — KiCad has no schematic rasteriser. The file lands in a temp directory; use `export_schematic_svg` to choose the location. |

### `sch_wiring` · 20 tools
**Purpose:** Wires, net labels, power symbols, junctions, no-connects, pin-to-pin connections.
**Source:** [`crates/copperpour-core/src/tools/sch_wiring.rs`](crates/copperpour-core/src/tools/sch_wiring.rs)

| Tool | Description |
|------|-------------|
| `add_wire` | Add a wire segment (H or V) between two points. Refuses coincident endpoints after grid snapping. Dots the T-junctions this wire forms, and no others. |
| `batch_add_wire` | Add multiple wire segments in a single file read/write cycle. Writes nothing if any segment has coincident endpoints after grid snapping. |
| `delete_schematic_wire` | Delete a wire segment by UUID or by matching start/end coordinates, pruning the junction dots it leaves unjustified. |
| `batch_delete_schematic_wire` | Delete multiple wire segments in a single file read/write cycle, pruning the junction dots they leave unjustified. |
| `split_wire_at_point` | Split a wire at a given point, creating two segments and a junction. |
| `add_schematic_net_label` | Add a net label (`net_label`, `global_label`, or `hierarchical_label`). |
| `delete_schematic_net_label` | Delete a net label by `net` name and `x`/`y` position. |
| `rotate_schematic_label` | Rotate one net label, by uuid or by net and position, to a new angle and update its justify direction. If several labels match by net and position, retry by uuid. |
| `move_labels_by_offset` | Move all labels matching a net name by a given X/Y offset. Accepts both displayed '/' and stored '{slash}' in net names. |
| `batch_rotate_labels` | Rotate multiple labels, each by uuid or by net and position, in a single file read/write cycle. A missing or ambiguous label, or a label named twice, refuses the whole batch without writing. |
| `add_power_symbol` | `power_net` names a KiCad power library symbol. For a custom global rail name, use `add_schematic_component` with a stock global power symbol and set `value` to the rail name. Give `reference` + `pin_number` to place a power symbol on a straight outward stub, or `x` + `y` for coordinate placement on the 1.27 mm grid. `stub_length` defaults to 2.54 mm and must be a multiple of 1.27 mm. Zero preserves the old on-tip placement and facing-away default rotation. An explicit `rotation` must be an exact multiple of 90° and wins over automatic orientation; otherwise prefer the library direction where clear. Obstacles or unresolved pins on the sheet block new stubs with `plan_blocked` and no write. When pins are known, unmeasured drawing bounds appear in `bounds_unresolved` alongside saved placement and clearance findings. Allocates `#PWR` or `#FLG` across the saved hierarchy, refuses stale sheet instance metadata, and lists unreadable peer sheets in `other_sheets_unreadable`. Returns `plan_blocked` if the power symbol cannot be resolved or prepared. |
| `add_no_connect` | Add a no-connect flag (X marker) to an unconnected pin endpoint. |
| `delete_no_connect` | Remove a no-connect flag at a given position. |
| `batch_delete_no_connect` | Delete multiple no-connect flags in a single file read/write cycle. |
| `batch_add_no_connect` | Add multiple no-connect flags in one write. Marking one MCU's unused pins is routinely 15–20 flags. |
| `add_junction` | Add a junction dot at a point where wires cross or T-intersect; a point that already has one is reported as `already_present` and not rewritten. |
| `batch_add_junction` | Add multiple junction dots in a single file read/write cycle, skipping points that already have one; `added` counts the dots written. |
| `connect_to_net` | Connect a pin to a named net with a short stub and label. Name the pin (`reference` + `pin_number`) or give its coordinates. For clearance, `direction: "auto"` tries outward before turning across, and omitting `stub_length` lets the tool try 2.54, 5.08 and 7.62 mm in each direction. Fixed arguments stay fixed; `stub_length: 0` adds only the label. Returns the length used, new `text_overlaps` and `bounds_unresolved` for unchecked symbol bounds. If none clear, writes the first electrically safe stub or refuses with `plan_blocked` if none is safe. Also refuses a named pin if KiCad would read the wire or label anchor away from its tip. |
| `connect_pins` | Connect two pins by reference and pin number. Prefers the elbow that crosses fewer symbol bodies, then fewer label and field text runs. Reports the drawn path or `already_connected` with `x` and `y` for verified pin-tip contact, including hidden pins. Checks saved pin geometry, including legacy angles KiCad can load. Refuses (`plan_blocked`) unverified contact, repeated position records on any placed symbol, unreadable symbol angles, zero-length or diagonal straight routes, missed pin tips, and joins to other nets. It also refuses routes it cannot check on a sheet with a near-axis diagonal wire. Conflict diagnostics use the net's primary name. Its `outcome` distinguishes verified completion, refusal before writing, and an uncertain result that requires inspecting the saved sheet. |
| `add_schematic_connection` | Connect two points by coordinates. Uses the same routing and primary net names in diagnostics as `connect_pins`. A straight route must be horizontal or vertical in saved coordinates. Refuses zero-length routes, joins to another net, and routes it cannot check on a sheet with a near-axis diagonal wire. |

### `sch_bus` · 4 tools
**Purpose:** Buses, bus entries, and fanning a group of pins out onto a bus.
**Source:** [`crates/copperpour-core/src/tools/sch_bus.rs`](crates/copperpour-core/src/tools/sch_bus.rs)

| Tool | Description |
|---|---|
| `add_bus` | Add a bus segment. Geometrically a wire; KiCad treats it as a bus, carrying the members named by the bus label (`NAME[1..6]` or `{A B C}`). Wires join it only through a bus entry. A diagonal segment returns `invalid_argument`. |
| `batch_add_bus` | Add multiple bus segments in one file read/write cycle. |
| `add_bus_entry` | Add the 45° tick that connects a wire to a bus. Required — a wire and bus that merely touch are *not* connected. `x`/`y` are the wire-side end; `direction` picks which corner the tick runs to (`down_right` default, `down_left`, `up_right`, `up_left`). |
| `connect_pins_to_bus` | Fan a set of pins onto a bus: wire stub + bus entry + member label per pin. Bus membership is by name, so the label is part of the connection, not decoration. Supply exactly one of `bus_y` or `bus_x`. An unparseable schematic returns `malformed_file`. |

### `sch_analysis` · 14 tools
**Purpose:** Net connectivity, pin queries, trace paths, and orphan detection.
**Source:** [`crates/copperpour-core/src/tools/sch_analysis.rs`](crates/copperpour-core/src/tools/sch_analysis.rs)

| Tool | Description |
|------|-------------|
| `list_schematic_wires` | List all wire segments with start/end coordinates and UUIDs. |
| `list_schematic_nets` | List all distinct net names from net labels, global labels, and power symbols. |
| `list_schematic_labels` | List all net, global, and hierarchical labels with positions, net names, types, and UUIDs. Includes saved shapes for global and hierarchical labels. |
| `get_net_connections` | Get all pins and labels on a named net. Drawn label attachment uses saved schematic coordinates and KiCad's one-unit allowance. Returns `malformed_file` if the pin geometry of a placed symbol cannot be resolved. |
| `get_net_connectivity` | Return wires, labels, and T-junction locations for a named net. A nearby label that KiCad leaves detached does not put the wire on that net. |
| `get_pin_connections` | Get the primary net name at a specific pin using saved-coordinate label attachment. Global power takes precedence over local power. |
| `get_pin_net_name` | Return the primary net name at a specific pin using saved-coordinate label attachment. Global power takes precedence over local power. |
| `get_component_nets` | Get the primary net name for each pin using saved-coordinate label attachment. Global power takes precedence over local power. A reference absent from the requested sheet returns `stale_target`. |
| `get_net_components` | Get all components and pins on a named net, using saved-coordinate label attachment. |
| `trace_from_point` | Return nearby wires, labels, component pins and junction dots, and the primary net name at the saved coordinate. An item in `labels_here` need not belong to that net. Hierarchical sheet pins and no-connect flags are not reported, so an empty `pins_here` does not prove a wire dangles. |
| `find_orphan_items` | Find dangling wire ends, floating labels, and unconnected pin endpoints. Pins, sheet pins, junctions, and no-connect flags all count as connections. A nonpositive `tolerance` returns `invalid_argument`. |
| `find_shorted_nets` | Detect accidentally merged nets — distinct net names that KiCad nets together, through a wire path they share or through a name that joins their segments. |
| `find_single_pin_nets` | Find nets that reach at most one pin — often a missing counterpart, an orphan label, or a stub left by a deleted component. Component pins and hierarchical sheet pins count; a power symbol's own pin names the rail rather than consuming it and does not. Reports the pin and label counts, and every label kind that named the net. Read per sheet: a net a global, hierarchical or power label can carry off this one is flagged cross_sheet_unverified. |
| `get_connected_items` | Get wires, attached labels, and other components on the given component's nets. Reports the primary names separately from the attached labels. A nearby label that KiCad leaves detached is not attached by proximity. A reference absent from the requested sheet returns `stale_target`. |

### `sch_readability` · 13 tools
**Purpose:** Drawing and layout checks and preview-first edits of saved schematic sheets.
**Source:** [`crates/copperpour-core/src/tools/sch_readability.rs`](crates/copperpour-core/src/tools/sch_readability.rs)

| Tool | Description |
|------|-------------|
| `autoplace_schematic_fields` | Preview clearer Reference and Value positions on a saved sheet. Apply only the individual placements approved against the preview revision. |
| `check_connector_pin_signals` | Report which connector pins show their signal on one saved schematic sheet. Lists connected pins with no signal evidence as findings. |
| `check_placement` | Report the overlaps `check_schematic_overlaps` finds, placed symbol pin tips off KiCad's nominal 1.27 mm grid, and caller-specified pin pairs that do not share the expected row or column on one saved sheet. Refuses unresolved pin geometry or selectors. Read-only. |
| `check_schematic_overlaps` | Find collisions using transformed symbol drawings, pins, and label and field text (excluding free text). Report wires drawn through a symbol body, label text, visible power symbol Value text, visible Reference or Value text on ordinary symbols, or a drawn pin name or number. Report visible Reference/Value text overlapping its own body or pin stroke. Name symbols checked using the origin fallback, symbols whose pin text could not be measured (`pin_text_unresolved`), and incomplete own-field checks (`field_own_overlap_unresolved`). |
| `check_schematic_page_fit` | Check a saved schematic against its inner drawing frame and title block. Report per-item overflow, intrusion and missing coverage without editing the schematic or changing paper size. |
| `check_schematic_wire_runs` | Report long or indirect branch-free orthogonal wire runs on a saved sheet. Includes lengths in mm, bends, endpoint status, and electrical net names where known. Run geometry uses drawn contacts. Opt in to labels-versus-wires advice for a region or one selected run. Makes no edits. |
| `compare_schematic_layout` | Score a saved schematic sheet, including undotted wire crossings, wire-to-symbol clearance violations below 0.381 mm, and wires crossing visible Reference or Value text on ordinary symbols or drawn pin names and numbers. Compare pin connectivity, primary names, scoped aliases, symbol identity, saved PCB/BOM properties, effective rule-area flags, Component Classes, exported text dependencies, embedded library identity, jumpers, fields (including Description, `ki_keywords`, and `ki_fp_filters`), units, and pins, and selected pin functions and electrical types. Accepts proven export-neutral edits to unplaced pins or unused secondary-alias unit names. Refuses different schematic format versions for retained symbols and edits that could affect unresolved exports or Netclass assignments. Unchanged literal `${KIPRJMOD}/` paths can compare when both revisions prove the same saved project and text-variable context. Does not write or run KiCad. |
| `exchange_schematic_wires_and_labels` | Preview one wire/label exchange on a standalone saved sheet. Applying requires the preview revision and acknowledgement of any exact netlist rename. No batch or hierarchy edits. |
| `find_pin_contacts` | Report visible pins touching on distinct symbols and branch-free pin-to-pin runs shorter than `min_wire_mm` (default 2.54 mm). Read-only drawing check on one saved sheet. |
| `plan_schematic_cleanup` | Preview net-preserving reroutes and permitted symbol moves on one saved schematic. Skips edits that introduce undotted wire crossings or wire-to-symbol clearance violations. Returns a revision, ordered steps and skip reasons without writing. |
| `plan_schematic_split` | Report which nets an explicit block of placed symbol UUIDs and units would hide or expose on one saved sheet. Suggest a sheet interface and flag supporting parts left behind. Read-only advice, not a transfer plan. |
| `preview_block_order` | Preview translations and compact boundary routes for explicit blocks and signal connectors on one saved sheet. Does not write or run KiCad. |
| `preview_block_placement` | Preview placement and wiring for explicitly selected supporting parts around a fixed IC on one saved sheet. Label-named bypass rails require an explicit supply-pin assignment and saved connections to anchor power-input pins. Does not write or run KiCad. |

### `sch_batch` · 20 tools
**Purpose:** Bulk add, edit, delete, and move schematic elements in one call; add, list, edit and delete free text items; add and list graphic shapes.
**Source:** [`crates/copperpour-core/src/tools/sch_batch.rs`](crates/copperpour-core/src/tools/sch_batch.rs)

| Tool | Description |
|------|-------------|
| `apply_schematic_cleanup` | Apply `plan_schematic_cleanup` with the same arguments and its `revision`. Replans one saved sheet with the same crossing and clearance checks, checks pin nets and route joins, then writes once and verifies the result. An empty plan returns `unchanged: true` without writing. |
| `batch_add_power_symbol` | Tie several pins to one power net. Pins that face the same way, sit on one row and lie within `max_gap` of a neighbour share a bar and one power symbol. Stacked pins share one symbol; pins already on the rail are skipped. Unjoined pins get their own stubs and follow `add_power_symbol` orientation and clearance reporting (`text_overlaps` and `bounds_unresolved`). A per-pin `rotation` used for unjoined placement must be an exact multiple of 90° or the call refuses before writing; joined bars report ignored overrides in `ignored_rotations`. `stub_length` must be a positive multiple of 1.27 mm. Stale or ambiguous selectors refuse the call. Obstacles and unresolved pin geometry are reported per pin in `errors`. If all stubs are blocked, nothing is written. Allocates `#PWR` or `#FLG` across the saved hierarchy, reports `other_sheets_unreadable`, and verifies one file write by readback. Returns `plan_blocked` if the power symbol cannot be resolved or prepared. |
| `batch_connect_to_net` | Connect many pins to a named net by adding labels at each endpoint, oriented away from the symbol body. `stub_length`, `direction` and `label_type` give `connect_to_net`'s stub and label for every pin in the call. Skips pins whose stub would join another net or whose wire or label anchor KiCad would read away from the tip, and reports them in `errors`. Labels and wires are deduplicated at their saved positions. Single read → all edits → single write. |
| `batch_add_schematic_net_label` | Add multiple net labels of any type in a single file read/write cycle, each as `add_schematic_net_label` takes it, such as a sheet's hierarchical labels; a malformed label adds none, and `added` is read back with each label's uuid. |
| `batch_delete` | Delete multiple schematic items (wires, labels, junctions, components) by UUID (`uuids`) or component reference designator (`references`) in a single file write. Prunes redundant junctions touched by removed wires. |
| `bulk_move_schematic_components` | Move multiple components by a uniform dx/dy offset in a single atomic write. Junction dots are re-judged, and a no-connect flag travels with the pin it protects. |
| `batch_edit_schematic_components` | Update fields and the native `dnp` attribute on multiple schematic components in one atomic write. Set `create_missing: true` to create missing custom fields on every placed unit; built-in fields remain update-only. Per-field `updated_units` and `created_units` report what happened. Each edit also accepts `field_placements` and `unit`, as in `edit_schematic_component`; successful placement entries include saved-file `units` readback. Absolute multi-unit text positions require a unit selector; inspect partial `errors`. |
| `batch_delete_schematic_components` | Delete multiple components by reference designator in a single atomic write. |
| `connect_passthrough` | Add a wire stub and matching net label at a point to route a signal through a region without drawing a full path. Direction defaults to `auto`. |
| `add_schematic_text` | Add a text annotation (non-net label) to the schematic at a given position. Aligns the text against that position with `justify`, per axis and defaulting to `left bottom` as KiCad does; an omitted axis is centred, and `center` centres both. Takes `bold`, `italic`, `thickness` and `color` for the font. Style validation returns `invalid_argument` with the affected field. |
| `list_schematic_texts` | List a sheet's free text items, as `add_schematic_text` writes them: uuid, text, position, rotation and font size, with the sheet's revision for `edit_schematic_text` and `delete_schematic_text`. |
| `edit_schematic_text` | Change one free text item's text, position or font size by uuid and revision; only those tokens change. Refused on a stale revision, or while KiCad holds the sheet or its project's root open. |
| `delete_schematic_text` | Delete one free text item by uuid and revision. Refused on a stale revision, for a member of a group, or while KiCad holds the sheet or its project's root open. |
| `add_schematic_shapes` | Add graphic lines, polylines, rectangles and circles in one write, with `set_footprint_graphics`'s shape types and geometry keys, plus stroke style, colour and a sheet's fills. One bad shape writes none; refused on a stale `revision`, if given, or while KiCad holds the sheet or its project's root open. |
| `list_schematic_shapes` | List a sheet's graphic lines, polylines, rectangles, circles, arcs and Bezier curves with uuid, geometry, stroke and fill, and the sheet's revision. Wires, text and library-symbol shapes are not listed. |
| `get_schematic_layout` | Return symbol positions and their drawing/pin bounds. Optionally include wires, labels, and free-text note bounds. The overall bounding box still covers symbols only. Notes that cannot be measured are reported separately from blank notes. |
| `validate_wire_connections` | Check all wire endpoints for floating ends not connected to a pin, label, or another wire. |
| `validate_component_connections` | Check that every non-passive pin has at least one wire or label connected. Reports unconnected pins. |
| `batch_place_components` | Place multiple symbols from KiCAD libraries in one write with committed-file readback. Copies each library Value and Footprint unless that entry explicitly overrides it, preserves every saved hierarchy instance, and preflights stale metadata before any placement. Set `autoplace_fields` per entry to try clearer Reference and Value positions. Pass explicit references -- there is no auto-numbering; an omitted reference becomes '?' like an eeschema-unannotated symbol, same as `add_schematic_component`. An invalid angle (not an exact multiple of 90°), an already held numbered reference, or a reserved name (as for `add_schematic_component`) or non-string value inside a `fields` object refuses its entry. Valid entries can still be placed. If every entry is refused as an invalid argument, the call returns `invalid_argument`. If the numbered reference check cannot read the in-memory candidate's designators, the entry reports `plan_blocked`. A symbol that cannot be resolved or prepared reports `plan_blocked` for its entry. |
| `batch_connect_pins` | Connect multiple pin pairs by reference and pin number in a single file read/write cycle. Routes and names net conflicts as `connect_pins` does. Repeated position records on any placed symbol block routes. Reports verified pin-tip contacts, including hidden pins, in `already_connected`, new routes in `connected_count`, and refused pairs in `errors`. |

### `sch_export` · 11 tools
**Purpose:** Export schematic to SVG/PDF/PNG/netlist, run ERC and set its checks' severities, and synchronize a live PCB.
**Source:** [`crates/copperpour-core/src/tools/sch_export.rs`](crates/copperpour-core/src/tools/sch_export.rs)

| Tool | Description |
|------|-------------|
| `export_schematic_svg` | Export a schematic to SVG using kicad-cli, with optional monochrome rendering and colour theme. `output` names the root file; a hierarchy writes one file per sheet beside it and reports every path. |
| `render_schematic_png` | Render a sheet to PNG: kicad-cli SVG rasterized in-process with deterministic stroke-font rendering. Returns the path and actual pixel dimensions; `inline` adds base64 content so the caller can inspect its own output. Rasterization failures return `plan_blocked` before writing the output. |
| `set_visual_baseline` | Capture the current render of a sheet as its visual baseline under the project's `.copperpour/baselines/`, recording the source hash and renderer identity. If the exported SVG cannot be rasterized, return `plan_blocked` without replacing the baseline. |
| `compare_visual_baseline` | Re-render at the baseline's width and report pixel drift vs a 2% threshold, with the changed region's bounding box. "No baseline stored" is an explicit result. Invalid JSON metadata, a `width_px` that is missing or is not an integer in `1..=4096`, and an undecodable stored PNG return `malformed_file`. A current SVG rasterization failure returns `plan_blocked`. A stale-renderer baseline is flagged. |
| `export_schematic_pdf` | Export a schematic to PDF using kicad-cli, optionally monochrome or limited to the root sheet. |
| `generate_netlist` | Generate a KiCAD netlist file from the schematic using kicad-cli. |
| `export_netlist_summary` | Return a JSON netlist summary (components, nets, pin counts). Lists authored names under `nets` and the primary name at each pin. Does not require `kicad-cli`. |
| `run_erc` | Run the Electrical Rules Check via kicad-cli and return violations at or above `error`, `warning` (default), or `info`. The parent directory of `output` must already exist. A report that is not in kicad-cli's ERC shape is an error, never zero violations. |
| `set_erc_severity` | Set ERC checks' severities (`error`, `warning`, `ignore`) under `erc.rule_severities` in the `.kicad_pro`, by the check keys KiCad 10.0.6 has or the file already names; only the named keys change, and the reply gives each one's previous and current severity. Refused while KiCad holds the project. |
| `fix_connectivity` | Scan for near-miss wire endpoints within `snap_tolerance` of a pin/label and snap them into place. Supports `dry_run`. |
| `update_pcb_from_schematic` | Plan saved schematic hierarchy changes or apply them to the live PCB in one KiCad undo commit. Defaults to a non-mutating dry run; apply requires its exact plan revision. Preserves placement, routing, board-only footprints, and footprint artwork. A footprint linked to any unit of a multi-unit symbol is that symbol's, as KiCad matches it. A symbol with no footprint assigned is reported under `unassigned_footprints` and the sync proceeds for every other component. A pin KiCad left unconnected needs no pad, so a keyed header's footprint is synced. A part whose footprint cannot be placed or rebuilt, lacks a connected pad, or would lose what KiCad's API drops is skipped and listed under `skipped_footprints` in the dry run and the apply, and every other part is still synced; with nothing else to apply, the dry run is a conflict. A footprint the schematic names differently is replaced in place, as KiCad's Update PCB replaces it; a locked one keeps its footprint with a note. A pad net change on a net routed copper uses is a `routed_pad_net_change` conflict until `acknowledged_net_changes` names it; the plan moves each via and copper zone whose net leaves the schematic as KiCad's Update PCB does (`copper_net_changes`) and notes those it leaves while a pad keeps the net (no note for a zone on a net whose name starts with a schematic net's name); where no pad keeps it, KiCad removes the net, and the plan moves those vias and zones, and each track and arc on it, to no net (`to` empty; `kind` `track` or `arc` for a track or arc), even when nothing else changes, leaving to KiCad's commit the copper KiCad lists as connected to a reassigned pad, through a zone too, unless it is routed only to pads that take two nets or none; the apply of that plan then reports each named net's routed copper and DRC. KiCad moves the copper connected to a pad only when it reaches no pad keeping another net; the apply names the copper still connected to a reassigned pad on its old net (`connected_copper_on_old_net`; when KiCad's pre-commit list joins the pad to a filled zone, only copper chained to the pad's centre by track and arc ends and via centres that meet exactly, layer by layer, is named, and the rest of that list still on the old net is counted per pad in `connected_copper_through_zone` for inspection) and the other tracks left on such an old net when it left the schematic (`track_net_not_in_schematic`); it does not list all copper on an old net, and tracks left on other nets that left the schematic are not named. When that check cannot run, for example on KiCad before 10.0.1, a `connected_copper_unchecked` note says so; then inspect the board. When KiCad cannot list a reassigned pad's connected copper, the note is in the dry run too when a track is on a net the schematic does not have, and no track on a net such a pad leaves for another is moved, and the apply is partial when the plan left such a track on a net KiCad removes, whether or not KiCad's commit moved it; KiCad busy for that read refuses the plan. A footprint no symbol matched, or whose symbol is marked Exclude from board, is kept, and named under `footprints_without_symbols` with its `reason` unless it has the board-only attribute; `delete_footprints_without_symbols` deletes those in the same commit, as KiCad's "Delete footprints with no symbols", and keeps a locked one with a note. The shared `outcome` distinguishes refused plans from applied work that needs inspection. Added footprints are staged in bounded columns beside the board; a plan that would stage one past KiCad's coordinate limit is refused as `plan_blocked` with a `staging_out_of_range` diagnostic, and no PCB change is sent. |

### `sch_hierarchy` · 20 tools
**Purpose:** Sheet files and hierarchical sheets: create a schematic file and set its page
size and title block, add/edit/move/delete/duplicate a sheet, hierarchy and page-numbering
queries, stale symbol instance record repair, moving circuit objects between sheets,
import/add/edit/delete sheet pins, net label renames and moves, pin/label sync validation.
**Source:** [`crates/copperpour-core/src/tools/sch_hierarchy.rs`](crates/copperpour-core/src/tools/sch_hierarchy.rs)

| Tool | Description |
|------|-------------|
| `create_schematic` | Create a new blank `.kicad_sch` schematic file, on A4 unless another paper size is given. Use `set_schematic_page` to change it later. |
| `set_schematic_page` | Set the sheet's paper size (A0–A5, A–E, US Letter/Legal/Ledger) and orientation. Returns the size in mm — content outside the frame still exports and still nets up, so a too-small page is a silent defect. |
| `set_schematic_title_block` | Set any of a sheet's title-block fields (`title`, `date`, `revision`, `company`, `comment_1`..`comment_9`), which that sheet's `${REVISION}`, `${COMMENT1}` and the like resolve from. `scope: "hierarchy"` also sets every sheet file below it, each shared file once, in one journaled transaction. An omitted field is kept and an empty string clears it. Refused while KiCad holds a target or the project's root schematic. Returns each sheet's block read back and `changed`. |
| `add_hierarchical_sheet` | Insert a hierarchical sheet into a parent schematic, linking it to a child `.kicad_sch` file. Creates the child file if it doesn't exist, or links to an existing one (multi-instance reuse). Patches existing symbols' instance paths if the linked file already has components. |
| `edit_sheet` | Rename, resize, reposition, or repoint (`Sheetfile`) an existing sheet. A resize carries the pins on the right and bottom edges and the `Sheetfile` caption with those edges, and pulls a pin past the end of a shrunken edge back to its corner. `hide_name` and `hide_file` hide (`true`) or show (`false`) the sheet's name and file text, as KiCad's Sheet Properties dialog does; a field left out stays as it is. |
| `move_sheet` | Reposition a sheet on the parent canvas without touching any other field. |
| `delete_sheet` | Remove a sheet reference from the parent schematic. Does not delete the child file. |
| `duplicate_sheet` | Copy an existing sheet and its child file under a new name/file, offset from the source, with an independent internal UUID. |
| `get_sheet_hierarchy` | Recursively walk the sheet tree, returning nested JSON with each sheet's name/file/uuid/position/size/page/pins and its own children. |
| `renumber_sheet_pages` | Walk the whole sheet tree and reassign sequential page numbers in depth-first order, fixing gaps left by delete/duplicate. |
| `repair_instance_metadata` | Repair the placed-symbol instance records that refuse a sheet's writes as `stale_target`: drop the owning project's paths its sheet tree no longer gives the file and the records of projects no candidate `.kicad_pro` defines, and add the owning project's missing paths. A record of another candidate project is kept and named, and the repair refused. A dry run by default; apply takes its `plan_revision`. |
| `move_schematic_objects_between_sheets` | Move circuit objects selected by UUID between two single-instance sheets in one saved project. Keep symbol and pin UUIDs, references, units, and relative geometry. The same transaction updates matching footprint paths, sheet names and filenames, and renamed nets on the same-named PCB. Dry run is the default. Apply requires the dry run's `plan_revision` as `expected_plan_revision` and `kicad-cli` netlist and ERC checks. See [cross-sheet transfer](docs/CROSS_SHEET_TRANSFER.md). |
| `apply_schematic_split` | Preview or apply a designer-specified split into an existing direct child sheet. Stage the selected objects, crossing wire cuts, and matching hierarchical ports together. Requires `kicad-cli` to check the uncut project against the finished split. Dry run is the default; apply requires its exact `plan_revision`. Updates the linked project PCB in the same journaled transaction or refuses without writing. |
| `import_sheet_pins` | Scan the child sheet's hierarchical_labels and auto-generate matching pins on the parent sheet block, skipping names that already have a pin — the primary way pins get created. Optional `side` (`right`, `left`, `top`, `bottom`, default `right`) picks the edge and sets each pin's rotation, which is what KiCad reads the edge from; a `right`/`left` stack runs down the edge, a `top`/`bottom` one across it. Pins stack after the pin that reaches furthest along that edge, so an existing gap is left alone rather than filled — one pin on the last slot therefore fills the edge, and the refusal says so rather than suggesting a resize. An occupied slot is never written over, including one held by a pin whose rotation names no edge or one the sheet shrank away from. The whole import is planned and validated before anything is written, and refused entire — nothing written — if it would run past a corner, because KiCad clamps such a pin back onto the box. |
| `add_sheet_pin` | Manually add a single pin to an existing sheet block. Optional `side` (`right`, `left`, `top`, `bottom`) selects the edge by writing the rotation KiCad reads it from, and makes the call validate `x`/`y` against that edge on both axes, corners included — an off-edge position is refused rather than written and then relocated by KiCad on load. Omitting `side` keeps the previous behavior: rotation `0` and no position check. `x`, `y`, and `side` in the response are read back off the saved pin. |
| `edit_sheet_pin` | Rename a pin, change its electrical type, reposition it along the sheet border, or move it to another edge with the optional `side` (`right`, `left`, `top`, `bottom`). `side` is judged against the position the pin ends up with, so `side` and `x`+`y` in one call are checked together. Without `side`, `x`+`y` on another edge turns the pin to that edge (`changed_fields` includes `side`); on its own edge or a corner of it the pin keeps its side; on a corner of two other edges it takes the first of `right`, `left`, `top`, `bottom`. `changed_fields` names only what actually differs — restating the side a pin already has is an honest no-op that writes nothing — alongside `requested_fields` and the `pin` read back off the file. |
| `rename_schematic_net_label` | Rename a net label in place, by uuid or position, or every label of a net on a sheet or down the hierarchy with its sheet pins; refuses a rename that joins or splits nets unless allowed. |
| `move_schematic_label` | Move one saved KiCad label by UUID to an absolute position in mm, carrying its fields without moving wires or changing the label's settings. |
| `delete_sheet_pin` | Remove a single pin without touching the rest of the sheet. |
| `validate_sheet_pins` | Read-only. Walk the sheet tree and report unmatched hierarchical labels/pins and stored pin positions inconsistent with their rotation-selected edge or its span. Geometry findings identify the pin, stored position, expected edge and recovery action; no pins are repaired. |

---

## PCB

### `pcb_board` · 20 tools
**Purpose:** Board outline, layers, physical stackup, zones, mounting holes, board text, SVG logo import, custom fields on placed footprints.
**Source:** [`crates/copperpour-core/src/tools/pcb_board.rs`](crates/copperpour-core/src/tools/pcb_board.rs)

| Tool | Description |
|------|-------------|
| `set_board_size` | Set a rectangular board outline of the given dimensions on the Edge.Cuts layer. Replaces every board-level line segment on Edge.Cuts, line-drawn cut-outs and notches included, and reports `replaced_segments`; refuses, before writing, when Edge.Cuts holds any other shape, or on a saved file text or a text box (change the outline with `replace_board_outline`, or clear it with `delete_graphics` first). |
| `get_board_info` | Return metadata about the PCB: title, revision, company, paper size (with `paper_size_mm` dimensions on a custom User size), `layer_count`, `copper_layer_count`, and `net_count`. `board_source` selects auto/live/saved; once KiCad identifies the exact board, live query failures are returned. `source`, per-domain `sources`, and `source_evidence` disclose the observation; paper settings remain saved-file facts. |
| `set_board_title_block` | Set any of the board's title-block fields — `title`, `date`, `revision`, `company`, `comment_1`..`comment_9`, which `${TITLE}`, `${REVISION}`, `${COMMENT1}` and the like resolve from. An omitted field is kept and an empty string clears it. Writes the open board over IPC (KiCad 10.0.1+, else `unsupported_capability`, never a file fallback), unsaved and without an undo step, or the saved file when KiCad does not hold it. Returns the block read back, `changed` and `source`. |
| `set_board_page` | Set the paper size (A0–A5, A–E, USLetter, USLegal, USLedger, as `set_schematic_page` offers) and orientation of a board KiCad does not hold open, in its saved file; nothing on the board moves. The `(paper …)` token is replaced, or inserted after `(general …)` on a board without one, as KiCad writes it. KiCad 10 has no page-settings command, so a board KiCad holds open is refused with `unsupported_capability` (use File > Page Settings, or close the board). Returns `paper` and `paper_size_mm` read back from the file, as `get_board_info` reports them, with `portrait` and `changed`. |
| `get_board_extents` | Return the box enclosing the board's items, footprint text excluded. Reads the live board where it can (`board_source`); a saved-file answer names what it could not measure, and a live answer names each item class KiCad would not list (generators on KiCad 10, plus tables before 10.0.7). |
| `get_layer_list` | Return enabled layers with `name`, `display_name`, `display_name_source`, and a `copper` flag. The ordinal `id`, `type`, and optional `user_name` come from the saved board. IPC-first so unsaved stackup changes are visible; `board_source` (`auto`/`live`/`saved`) selects the board state and `sources` identifies each part's origin. If a live name lookup fails without losing IPC, the canonical name is marked `derived`. |
| `get_board_stackup` | Read the physical stackup of the board KiCad holds open: each layer's type, thickness and material, dielectric εr and loss tangent, the copper finish, impedance control, edge settings, and the board thickness KiCad computes from the stack. `findings` lists unspecified fabrication values and, given `expected`, every value that differs from it. Live only and read-only; changes are made in Board Setup, or by `set_board_stackup` on a closed board. |
| `set_board_stackup` | Replace the physical stackup of a board KiCad does not hold open: copper thicknesses (or ounces, read as KiCad reads `oz`), each dielectric's type, thickness, material, εr and loss tangent, solder mask color and thickness, silkscreen color, finish and impedance control; a value left out is the board's, else KiCad's default. The board thickness written is the stack's sum. kicad-cli loads and saves a copy first, and the write is refused unless KiCad reads back every value, or with no kicad-cli. Does not change the copper-layer count. |
| `add_layer` | Add a new inner copper or technical layer to the board stack, under the id KiCad gives its name; `layer_type` defaults to `signal` on copper and `user` elsewhere. Rejects a layer the board already has, a type KiCad does not give the layer, and a non-canonical layer name — KiCad refuses to open a board containing one. Use the canonical name and pass your own label as its user name. |
| `set_active_layer` | Return `unsupported_capability` without writing: active layer is editor-session state and the bundled stable KiCad IPC protocol exposes no supported mutation/readback. |
| `add_board_outline` | Add a rectangular Edge.Cuts outline with sharp or circular rounded corners, identically over IPC and file fallback. Appends — clear the old edges with `delete_graphics` first. |
| `replace_board_outline` | Replace the board's own Edge.Cuts shapes with closed contours of lines and arcs (`start`, `mid`, `end` in mm), outlines and cut-outs alike. The default dry run lists what would go and returns a `plan_revision`; apply takes it as `expected_plan_revision`. Refuses, before writing, a joint whose points differ, a line or arc of 0.001 mm or less, and primitives that cross or touch other than at their shared joint. One KiCad commit on a live board, else the saved file; read back either way. |
| `delete_graphics` | Delete board graphics (lines, rects, arcs, circles, polys, curves, text, textboxes, dimensions) matching a UUID/layer/type filter; `dry_run` lists them instead. |
| `add_mounting_hole` | Add an NPTH mounting hole footprint at the specified position, under the MountingHole library name stock KiCad 10 ships for that drill; a drill with no shipped footprint is refused. |
| `add_board_text` | Add a silkscreen or fabrication text string to the board. |
| `add_zone` | Add a copper fill zone polygon on a specified layer and net, with optional `name`, `priority`, `pad_connection` (`solid`/`thermal`/`thermal_pth`/`none`), thermal relief (`thermal_gap`, `thermal_spoke_width`, refused narrower than `min_width`) and island removal (`island_removal` `always`/`never`/`area`, `min_island_area_mm2`). Tries KiCad IPC first — a live board gets the zone through the API and a refill, so it appears immediately and is undoable — and falls back to an S-expression file insert only when no live KiCad answers, reporting `source` and a `warning` when it does. Refuses a net the board does not declare rather than binding copper to net 0, refuses a layer the open board has not enabled as `invalid_argument` on `layer`, answers a KiCad that is busy when asked to create the zone with `plan_blocked`, reports a zone KiCad created but would not yet refill with `zones_refilled: false`, and refuses outright if KiCad answers but rejects the request. |
| `list_zones` | List copper fill zones and rule areas on an exact live or saved board with UUID, name, kind, layers, net, source and a complete-board revision token; each copper zone also gives its settings under `add_zone`'s argument names. Optional exact-name filtering changes returned rows, not revision coverage; unsupported zone kinds are counted and cannot be deleted. |
| `delete_zone` | Delete exactly one zone UUID returned by `list_zones` using its matching source and revision. Live deletion uses one KiCad commit; it then requests refill, waits for readiness and verifies full readback. Saved-file deletion checks the same revision under the atomic document lock and verifies absence and preserved zone metadata. |
| `import_svg_logo` | Import an SVG file as filled silkscreen/copper artwork (curves flattened to polygons). `width_mm` sets the width in mm of the SVG's viewport, whatever its units, and `x`/`y` its top-left corner; paths keep their SVG transforms and viewBox mapping. |
| `set_footprint_field` | Add or update a custom field (LCSC, MPN, …) on a placed footprint via KiCAD IPC. Refuses the mandatory fields; a new field is hidden by default and sits on the footprint's Fab layer. One undo step; the response is a fresh read-back. |

### `pcb_text` · 5 tools
**Purpose:** List and edit placed board text and footprint reference/value fields in place.
**Source:** [`crates/copperpour-core/src/tools/pcb_text.rs`](crates/copperpour-core/src/tools/pcb_text.rs)

| Tool | Description |
|------|-------------|
| `list_board_texts` | List board-level text items with their UUID, raw text (including any `${VARIABLE}`), board-absolute position, angle, glyph size, thickness, font face, layer, alignment, and KiCad's bounding box. Live only. |
| `edit_board_text` | Move, rotate, resize, re-layer, re-word or restyle (`mirrored`, `horizontal_alignment`, `vertical_alignment`, `bold`, `italic`, `keep_upright`, `knockout`, `locked`, `font`) one board-level text item in place by UUID, preserving every property not named (font face, non-square size, raw variable text). `mirror: "auto"` sets `mirrored` from the side of the layer the text ends on. Refuses when the live text has lost a text variable the saved board holds. One undo step; fresh readback, and a property KiCad did not take is an error. Live only. |
| `list_footprint_fields` | List the reference, value and other fields of one or every placed footprint with board-absolute position, absolute angle, glyph size, thickness, layer, visibility, alignment, and KiCad's bounding box. Live only. |
| `edit_footprint_field` | Move, rotate, resize, hide/show, re-layer or restyle (`mirrored`, `horizontal_alignment`, `vertical_alignment`, `bold`, `italic`, `keep_upright`, `knockout`, `locked`, `font`) a placed footprint's reference or value field in place, preserving every property not named. `mirror: "auto"` sets `mirrored` from the side of the layer the field ends on. One undo step; fresh readback, and a mismatch is an error. Live only. |
| `set_footprint_field_style` | Set the glyph size, stroke thickness, layer, visibility or mirror flag of the reference or value field on the named footprints, or on every footprint: the repair for fields below a minimum text thickness, or every Reference onto its side's Fab layer at once. `layer` is named as on a front-side footprint; a back-side footprint gets the flipped layer. Live in one undo step when KiCad holds the board, otherwise (size and thickness only) a revision-checked edit of the saved file (`source` says which). Lists each field's values before and after from a fresh readback. |

### `pcb_rule_areas` · 2 tools
**Purpose:** Create and manage KiCad rule areas (keep-out zones), and keep-outs round fastener holes.
**Source:** [`crates/copperpour-core/src/tools/pcb_board_rule_area.rs`](crates/copperpour-core/src/tools/pcb_board_rule_area.rs)

| Tool | Description |
|------|-------------|
| `add_rule_area` | Add a KiCad rule area (keep-out zone) on one or more enabled copper layers (`F.Cu`, `B.Cu`, `In1.Cu`..`In30.Cu`, or `*.Cu`) from `points` or `rect`, with keepout flags (`keepout_tracks`, `keepout_vias`, `keepout_pads`, `keepout_copper_pours`, `keepout_footprints`). Live only: creates a typed `ZT_RULE_AREA` in one KiCad commit, verifies readback by KIID, and refills copper zones afterward. Explains the Freerouting subset: straight, netless rule areas on copper layers with whole-micrometre vertices; pour/pad/footprint-only areas are left out of the DSN and enforced by refill and DRC; enabled placement, cutouts and arc edges remain unsupported. |
| `add_fastener_keepouts` | Add keep-out rule areas round fastener holes or points: one regular polygon per centre in `centers`, round a circle of `diameter_mm` or of a named `fastener` (ISO 7045 pan head, ISO 4762 socket head or ISO 7089 washer, M2 to M4, at the standard's maximum) plus `clearance_mm`. Vertices and edges never fall inside the circle; the vertex count is the smallest within `max_error_mm` (default 0.005 mm), on whole micrometres. Caller-chosen `layers` and `keepout_*` flags (default: tracks, vias and pours disallowed). The default dry run returns the polygons and a `plan_revision`; apply takes it as `expected_plan_revision`. One KiCad commit on a live board, read back by KIID and refilled; else one write of a saved KiCad 10 board, read back. Refuses names already on the board. |

### `pcb_components` · 20 tools
**Purpose:** Place, refresh, move, rotate, flip, align, duplicate and repair PCB footprints; inspect pads; inspect and edit a placed footprint's graphics and 3D models.
**Source:** [`crates/copperpour-core/src/tools/pcb_components.rs`](crates/copperpour-core/src/tools/pcb_components.rs)

Live `move_component`, `rotate_component`, `set_component_placements`, `align_components`, and `repeat_layout` can [drop footprint unit metadata before KiCad 10.0.8](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit).

| Tool | Description |
|------|-------------|
| `place_component` | Place a footprint on F.Cu or B.Cu through live KiCAD IPC when reachable, or use a revision-aware file fallback when no KiCAD process can hold the board open. The live path carries the library's 3D models, attributes and description, and reaches B.Cu through KiCad's native flip (10.0.6+). A pre-6.0 `(module …)` footprint is upgraded in a private copy with `kicad-cli fp upgrade`. The fallback preserves complete footprint content and rejects duplicate references. |
| `move_component` | Move a placed footprint through live KiCAD IPC when reachable, or use a revision-aware closed-board file fallback. On a live board it first refuses (`plan_blocked`) a move that would put a pad on a via, track or arc of another net; `allow_copper_conflicts` applies anyway, `dry_run` only reports, and the file fallback reports the check as `not_run`. |
| `rotate_component` | Set a placed footprint's absolute rotation through live KiCAD IPC when reachable, or use a revision-aware closed-board file fallback that updates child angles. On a live board it first refuses (`plan_blocked`) a rotation that would put a pad on a via, track or arc of another net; `allow_copper_conflicts` applies anyway, `dry_run` only reports, and the file fallback reports the check as `not_run`. |
| `set_component_placements` | Set X/Y positions and absolute rotations for multiple existing footprints atomically, using one live KiCAD update and one undo step or one revision-aware closed-board write. On a live board it first refuses (`plan_blocked`) the whole batch if a moved pad would land on a via, track or arc of another net; `allow_copper_conflicts` applies anyway, `dry_run` only reports, and the file fallback reports the check as `not_run`. |
| `flip_component` | Set a placed footprint to F.Cu or B.Cu. On a board open in KiCad 10.0.6+, uses KiCad's native FlipItems IPC command, including the 3D-model transform. Falls back to a revision-aware file edit only when no live KiCad holds the board; an older reachable KiCad returns `unsupported_capability`. The file path refuses unsupported 3D-model geometry. Optional `kiid` chooses one of several footprints sharing a reference. |
| `delete_component` | Remove a footprint from the board via KiCAD IPC. |
| `edit_component` | Change a placed footprint's value, lock, DNP, BOM and position-file exclusions, or rename a board-owned footprint in place (`new_reference`, optional `kiid`), in one KiCad undo step, read back. |
| `repair_corrupted_footprints` | Dry-run and atomically repair anonymous layerless pads that replaced footprint drawing shapes. Restores the affected shapes from the registered library while preserving live placement, identity, pad nets and non-shape children; apply requires the dry-run revision and is one KiCAD undo commit. |
| `find_component` | Find a footprint by reference designator and return its position and KIID; optional `kiid` chooses one of several footprints sharing a reference. |
| `update_footprints_from_library` | Plan or atomically apply KiCad's Update Footprints from Library operation to placed footprints on the live board. Defaults to a non-mutating dry run; apply requires its exact plan revision. Preserves supported placed-instance state and pad nets, except [unit metadata before KiCad 10.0.8](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit). Field text, fabrication attributes and clearance overrides are kept unless reset_text_content, reset_fabrication_attributes or reset_clearance_overrides is set. Refuses to replace a footprint that owns a group, or whose groups can't be read from the live board. Carries supported pad drill offsets, pad clearance, chamfers, trapezoids and unconnected annular-ring modes. Unsupported library padstack clauses cause a conflict before apply. Reports the shared `outcome`; after an uncertain apply, inspect the listed footprints before retrying. When the board gate refuses before planning, the error carries `error.kind`; a busy or not-ready KiCad that refuses a planning read, `BeginCommit`, or `UpdateItems` or the publishing `EndCommit` when it then acknowledges the drop gives `plan_blocked`. Recognizes rotated line, circle, arc and polygon coordinates as KiCad represents them after a save and reopen. |
| `list_board_footprint_graphics` | List the graphic items inside a footprint placed on the board — silkscreen, fabrication, and courtyard artwork — with the UUID needed to edit one. Reports `editable`, plus `outlines` and `holes` for polygons. Requires KiCAD running with the board open. |
| `edit_board_footprint_graphic` | Replace the vertices of a single-outline polygon inside a placed footprint, selected by UUID, without re-placing the part. Anything with multiple outlines or holes is refused by name rather than flattened. Keeps a last point that repeats the first. Reports the number of points KiCad holds after the edit, or `mutation_outcome_uncertain` if that readback fails. Requires KiCAD running with the board open. |
| `set_placed_footprint_models` | Inspect, append, replace, or remove one exact indexed 3D-model entry on a placed footprint through live KiCad IPC. Mutations require the latest inspection revision, update the complete parent footprint in one undo step, preserve unrelated entries, and return fresh readback. There is no open-board file fallback. |
| `get_component_pads` | Return live board-space pad positions, layers, and net assignments for a named footprint. Skip empty references and report `preflight_refusal` for incomplete live footprint inventory. Fall back to the saved board only when KiCad IPC is unreachable. A present but unreadable saved pad net reports `null`. |
| `get_pad_position` | Return the live board-space position, layers, and net assignment of a specific pad number. Live lookup skips empty references and reports `preflight_refusal` for incomplete footprint inventory. |
| `get_component_list` | List all footprints on the board with positions, layers, and values. |
| `place_component_array` | Place multiple copies of a footprint in a grid or line array via KiCAD IPC. |
| `align_components` | Align multiple footprints along a common X or Y axis via KiCAD IPC. |
| `duplicate_component` | Duplicate an existing footprint at a new position via KiCAD IPC. |
| `get_board_2d_view` | Render the saved board with kicad-cli and return a JSON report with its provenance, then the PNG. This is the 3-D render viewed from the top, not a layer plot, and takes no layer selection — use `export_svg` for layer-aware output. |

### `pcb_routing` · 20 tools
**Purpose:** Traces, vias, pad nets, copper pours, net classes, differential pairs, and strict Specctra SES import.
**Source:** [`crates/copperpour-core/src/tools/pcb_routing.rs`](crates/copperpour-core/src/tools/pcb_routing.rs)

| Tool | Description |
|------|-------------|
| `add_net` | Idempotently add a net to a pre-KiCad-10 board's top-level net table (S-expression insert, no IPC required). Existing names return their observed ID without writing. KiCad 10 has no top-level net table, so this fails closed there and points at `route_trace` / `add_via` / `add_copper_pour`, which create a net by naming it on copper. |
| `route_trace` | Route a trace segment between two points on a copper layer via KiCad IPC. Reports `zone_refill` guidance after success. |
| `route_pad_to_pad` | Route a direct trace between two pads of named components (L-bend routing) via IPC. Reports `zone_refill` guidance after success. Reports `invalid_argument` for an endpoint whose footprint or pad is absent. Reports `preflight_refusal` for incomplete pad inventory before writing copper. |
| `add_via` | Add a through-hole via at a position and assign it to a net via IPC. Reads the via back and reports the net KiCad stored; a via KiCad put on another net (it landed on that net's copper) is removed again and refused with `plan_blocked`. Reports `zone_refill` guidance after success. |
| `plan_specctra_ses_import` | Strictly validate a Freerouting SES against its revision-bound manifest and the exact live board, returning every planned route item and the preserved locked-track/via inventory without mutation. |
| `apply_specctra_ses` | Preserve the manifest-bound locked straight tracks and through vias, apply a validated SES through KiCad IPC as one undo transaction, verify post-commit IPC read-back, create a separate candidate board, and report direct KiCad DRC evidence (including whether it is clean). |
| `add_copper_pour` | Alias of `add_zone`, kept for compatibility: same arguments, same defaults, same IPC-first behaviour. (Its `min_width` default was 0.25 and is now 0.2, matching `add_zone` and KiCad.) |
| `delete_trace` | Delete one observed trace segment by UUID via KiCad IPC. Refuses non-trace or stale UUIDs before deletion, targets the requested board, and reports the observed preimage only after readback proves the segment is absent. Reports `zone_refill` guidance after success. |
| `query_traces` | List trace segments on the board, optionally filtered by net and/or layer. |
| `query_vias` | List vias on the live board, optionally filtered by net, with the UUID `delete_via` and `move_via` take, position, net, drill, size, type and layer span. |
| `delete_via` | Delete one observed via by UUID via KiCad IPC. Refuses non-via or stale UUIDs before deletion and reports the observed preimage only after readback proves the via is absent. |
| `move_via` | Move one via by UUID via KiCad IPC, keeping its net, drill, size and layers. A via KiCad put on another net at the new position is moved back and refused with `plan_blocked`. |
| `set_pad_net` | Assign a net to a placed footprint's pad, or clear it, via KiCAD IPC: how the netlist is edited on a schematic-less KiCad 10 board. KiCad creates a net it does not have. Every pad sharing the number is set; one undo step; the response is a fresh read-back. |
| `get_nets_list` | Return all nets defined on the PCB via KiCAD IPC. |
| `modify_trace` | Change a trace segment in place, keeping its UUID, in one KiCad undo step. Refuses, leaving the board unchanged, when the UUID is not a trace segment or the board has no such net or copper layer. Reports `zone_refill` guidance after success. |
| `create_netclass` | Create or update a netclass in the project's `net_settings` (the sibling `.kicad_pro`, where KiCad keeps netclasses since v7). Never touches the board file. An update changes only the settings named; use `get_netclasses` to look, since naming an unknown class here creates it. Refuses (`invalid_argument`) a class that would end up with a track width of zero or less, a negative clearance, or a via drill not smaller than its via diameter, counting kept, default and inherited values. Requires the sibling project file (`file_not_found` if absent). |
| `get_netclasses` | Read every netclass with its settings and patterns from the sibling `.kicad_pro`, and match its patterns against live or saved PCB nets (`board_source` selects that). KiCad need not be running. `sources` identifies each part's origin and reports nets and matches as `unavailable` if saved PCB nets could not be read. Reports `Default` (marked) and patterns naming absent classes. Requires the sibling project file (`file_not_found` if absent). |
| `assign_net_to_class` | Assign a net to an existing netclass via a `netclass_patterns` entry in the `.kicad_pro`; reassigning moves the entry. Refuses with `file_not_found` if the project is missing and `stale_target` if the class is missing. |
| `delete_netclass` | Delete a netclass, or one `netclass_patterns` entry by its exact text, in the `.kicad_pro`, as Board Setup does: a deleted class's patterns move to `Default`, and `Default` cannot be deleted. Schematic netclass labels are reported, not edited. Refuses with `file_not_found` if the project is missing and `stale_target` if the selected class or pattern assignment is missing. |
| `route_differential_pair` | Route a differential pair (two parallel traces with a specified gap). Reports `zone_refill` guidance after success. Returns `editor_unavailable` if the IPC endpoint cannot serve open PCB documents. |

### `pcb_copper` · 5 tools
**Purpose:** Copper edits on the board open in KiCad: create tracks and vias, batch-move existing vias, list the footprints, vias and tracks in a region, move or turn board items and groups as one rigid block, read or set native pad and via teardrops, and plan stitching for cut-off pour islands.
**Source:** [`crates/copperpour-core/src/tools/pcb_copper.rs`](crates/copperpour-core/src/tools/pcb_copper.rs)

| Tool | Description |
|------|-------------|
| `set_via_positions` | Move existing vias by `placements: [{uuid, x, y}]` or `uuids` plus `offset: {x, y}` (mm). Live only, dry run by default; apply requires `expected_plan_revision`. Refuses locked, missing, duplicate and non-via targets. One commit plus full via readback, preserving identity and native properties; a net-only mismatch restores the whole batch in a second verified commit. Unconfirmed outcomes name UUIDs to inspect. No save, refill or DRC; connected tracks stay put. |
| `set_routing_lock` | Lock or unlock existing tracks, arcs and vias, selected by `uuids`, by `nets` or with `all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`). Live only, dry run by default; apply requires `expected_plan_revision`. Items already in the requested state are counted, not sent; requested nets with no routing of any kind are named. UUIDs match in either case. Refuses UUIDs that are not routing of the requested kinds. One commit plus readback of every changed item; a refused commit is `plan_blocked` once the originals read back, an unconfirmed one `mutation_outcome_uncertain` naming the UUIDs. No save. `export_specctra_dsn` keeps locked straight tracks and through vias as fixed routing and refuses unlocked ones; it refuses routed arcs and blind, buried or micro vias whether locked or not. |
| `transform_pcb_items` | Move or turn footprints, vias, straight and arc tracks, board texts, text boxes, graphics, zones and rule areas as one rigid block in one live commit; a group's UUID moves the whole group (KiCad 10.0.7 or newer). `references` and/or `uuids`; `offset: {x, y}` (mm), or `rotation` (degrees) about `origin: {x, y}`. Text boxes and rounded rectangles turn by multiples of 90° only. Nothing is rerouted: `boundary_connections` lists copper left behind, and `copper_check` refuses a pad on another net's copper. Refuses other types, a group moved in part, teardrops, tuning patterns, hatches KiCad's API would drop, and locked, missing or duplicate targets. Dry run by default; apply needs `expected_plan_revision`. Read back, board text compared, a net change undone; else `mutation_outcome_uncertain`. No save or refill; fills stay stale. |
| `query_pcb_items` | List the footprints, vias and straight tracks in `region: {x_min, y_min, x_max, y_max}` (mm, edges included) of the board open in KiCad, by UUID, for `transform_pcb_items`. `match`: `contained` (default) or `intersecting`, each row then with its `relation`. A footprint is KiCad's box of it without its text, a via the disc of its largest pad, a track its copper with its width. Under `intersecting`, a footprint matches when KiCad's box of it (without text) meets the region, so it can be listed even though none of its copper or graphics lies inside; KiCad's own crossing selection tests each child. Filters intersect: `kinds`, `nets`, `layers` (the board's copper layers; a via by its drill span), `references`; a footprint's pads and graphics are never listed apart from it. `crossing_count` counts what crosses the edge. Without `kinds`, `not_covered` counts the other items by their KiCad box, inside the region under `contained`, meeting it under `intersecting` (a group: meeting it). `complete` only with no filter, nothing counted or `unavailable`, and no cut by `limit`. A board that changes while it is read is a `conflict`. `geometry` adds each shape. Reads only. |
| `apply_copper` | Create a batch of straight tracks and vias (through, blind, buried or micro, with `start_layer` and `end_layer`) on the live board in one KiCad commit (one undo step), without saving. Dry run by default: checks every item (nets and copper layers the board has, sizes above zero, drill smaller than size, a via span that is its type's, no zero-length track) and returns the plan rounded to the nanometre with a `plan_revision`; apply needs it as `expected_plan_revision`. One commit plus a read-back by UUID, not an atomic transaction: a batch KiCad stores partly on other nets is removed again in a second commit and refused with `plan_blocked`; a partial create is dropped; an unconfirmed removal is `mutation_outcome_uncertain` with the UUIDs. |
| `plan_zone_stitching` | Read-only: find the pieces of a net's pours (`net`, default `GND`) that are electrically cut off and propose stitching, live or saved (`board_source`). Joins zone fill pieces through the net's pads, vias and tracks across layers (a via only on layers KiCad gives it copper) and counts connected groups, not polygons; the main group has the largest fill area. Each island reports layers, area, bounding box, pieces, its pads and vias and why it is cut off, plus a proposal: a via inside it and inside main fill on another layer, clear of other nets (their copper graphic shapes included), pads, holes, vias and via keep-outs (footprints' rule areas included) by the project's clearances and hole clearance (each existing via by its diameter on each layer) and `min_copper_edge_clearance` from the board edge; else a via within 3 mm of one of its pads and a straight track from the pad's land, at least `min_track_width` wide and `min_copper_edge_clearance` from the board edge; else `unresolved` with the reason. Via size defaults to the net class (`via_diameter_mm`, `via_drill_mm` override). `plan` is `apply_copper`'s `tracks`/`vias` shape; replan live if the layout changed or the saved file lacks unsaved edits, dry-run it with `apply_copper` and apply with `dry_run: false` and that dry run's `plan_revision` as `expected_plan_revision`, then `refill_zones` (`pcb_export`) and `run_drc` with `sync_live_board: true` (`verification`) verify (without it DRC reads the saved file). An empty plan (a connected net, or every island `unresolved`) has nothing to apply; `apply_copper` refuses it. Other nets' fills and `.kicad_dru` rules are not evaluated. `coverage` is `partial`, with its `gaps`, when unfilled zones, unreadable items or approximated pads limit the answer, or when the plan adds copper on a board with copper text (`copper_text`, its extent left to DRC and counted in `not_checked`). Refuses a missing board (`file_not_found`), a board or `.kicad_pro` that does not read (`malformed_file`), a via size whose drill is not smaller than it or that is below the board's minimum drill, via diameter or annular width (`invalid_argument` when given, `plan_blocked` from the net class). |
| `get_teardrop_settings` | Read KiCad's native teardrop settings of the pads and vias on the board open in KiCad 10.0.7 or newer, with each item's UUID, reference, pad number, net and position, the board's teardrop zones by net, and whether it uses legacy teardrops. Filters: `references` (pads only), `nets`, `kinds`; `limit` bounds the list, with `total` and `truncated`. Older or unknown KiCad versions are `unsupported_capability`. |
| `set_teardrop_settings` | Enable, adjust or disable native teardrops on selected pads and vias in one KiCad undo step, without saving. `targets` is the union of `pads` (`{reference, pad_number}` or `{uuid}`), `vias` (UUIDs), `references` (their pads), `nets` (pads and vias), `all_pads` and `all_vias`; a selector that matches nothing refuses the call. Omitted `settings` fields keep their value; both length limits take `null` for no limit. KiCad rebuilds the edited items' teardrops in that step. `refill_zones` (default `false`) requests a board-wide refill afterwards; the copper read after the request does not prove the queued fill finished. Pad edits send the whole footprint back, as `set_pad_net` does. Item readback lists the teardrop fields changed in `verified_changes`. An additional comparison of the full board text can detect changes missing from item readback, including [lost footprint unit metadata](docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit) on KiCad 10.0.7. Unexpected changes return `mutation_outcome_uncertain` after the commit. Reports commit copper and copper observed after the refill request separately; `dry_run` writes nothing. Refuses KiCad before 10.0.7 or of unknown version (`unsupported_capability`), legacy-teardrop boards and pads of footprints that own groups (`plan_blocked`), with nothing written. |

### `placement` · 7 tools
**Purpose:** Placement quality and automation — score, plan decoupling rows, plan BGA fanouts; every plan reports its own before/after score.
**Source:** [`crates/copperpour-core/src/tools/placement.rs`](crates/copperpour-core/src/tools/placement.rs)

| Tool | Description |
|------|-------------|
| `list_footprint_courtyards` | List named footprints with their position, rotation and layer, the board box their courtyard covers (`bbox`) and the same box about the anchor at rotation 0 (`local_bbox`), their size. A footprint with no courtyard is measured by its pads, one with no pads by its anchor, said in `bbox_source`. With default `board_source` (`auto`), reads the live board when open in KiCad and otherwise the saved file; `live` and `saved` select the source explicitly. |
| `get_placement_overview` | Describe a footprint placement as numbers: airwire length in total, per net and per footprint, longest airwires, crossings, and per net group (netclasses or `net_groups`) its region, foreign parts inside it and the closest other-net pads. `image: true` adds a picture. Live board when open in KiCad, else the saved file. |
| `score_placement` | Score the placement 0-100 with named deductions (courtyard overlaps, off-board parts, connector edge distance, decoupling distance). Hard failures decide the verdict regardless of the numeric score; a missing outline blocks a pass rather than passing silently. Off-board and connector-edge checks only count against a provably axis-aligned rectangular outline; any other Edge.Cuts shape (concave, notched, rounded, rotated, multi-boundary) skips them and gets the `outline_unproven` verdict instead of a pass, reported in `outline_shape` (`rectangular` / `unproven` / `missing`) and `outline_unproven`. A board where no footprint could be scored (`footprints_scored` is 0) gets the `unscored` verdict, never `pass`. A decoupling deduction requires the capacitor and IC to share a non-ground net with bounded fanout; `decoupling_associations` reports the qualifying evidence and `unproven_decoupling_caps` explains capacitors that cannot be associated conservatively. A cap sitting on a connector's own pins for cable filtering is judged against that connector instead of the nearest IC, and every such waiver is listed in `interface_filter_caps` — evidence that the check ran and was answered, not a separate score. |
| `place_decoupling_caps` | Plan (dry-run default) or apply a row of decoupling caps beside an IC, from `capacitor_references` the caller supplies — never discovered by shared nets, since GND alone pairs a cap with nearly every IC on the board. Reports a blocked plan status naming why it can't apply (a target outside the board outline, or no score improvement) before anything is written. |
| `repeat_layout` | Place the footprints of every other placement of a sheet as they are placed on one, with the arithmetic of KiCad's Repeat Layout: matched by symbol instance path over the `anchor_reference`'s sheet and the sheets below it, each turned by the anchors' rotation difference and moved onto its placement's anchor. Refuses (`plan_blocked`), moving nothing, a placement whose footprints differ in number, library footprint, pad count or side. Unless `copy_routing` is false, copies the reference's tracks, arcs and vias inside the area KiCad's Generate Placement Rule Areas would draw around it onto each target, on the nets the matched pads give them there, replacing the routing inside the target's area; refuses a net that does not become one net there, or a net local to the reference that does not become one local to the target. Writes through `set_component_placements`' copper check and one live KiCad update, or one revision-aware closed-board write. |
| `plan_bga_fanout` | Plan a BGA fanout with the pitch detected from the pad grid: dogbone or inline vias for inner pads, stub traces, conservative via sizes. Apply uses a KiCad undo commit over live IPC and returns structured IPC errors with recovery guidance. |
| `auto_place_from_schematic` | **Deprecated:** diagnostic planning only. It can return a deterministic net-clustered starting plan and before/after scores, but autonomous whole-board mutation is retired. A missing usable board-level Edge.Cuts outline returns `plan_blocked`. `dry_run: false` returns structured `plan_blocked` without writing; apply bounded, explicit `move_component` operations instead. |
| `refine_placement_force_directed` | **Deprecated:** diagnostic deterministic spring embedder, not a recommended bulk-placement workflow. Dry-run reports applicability and displacement; non-converged, non-improving (including score ties), hard-fail, off-board, unbounded, or over-limit plans cannot apply. A missing usable board-level Edge.Cuts outline or one that is not provably rectangular is refused with `plan_blocked` before any plan is made. Use explicit moves for justified score-neutral changes. |

---

### `pcb_export` · 15 tools
**Purpose:** Gerber, PDF, SVG, 3D model, BOM, revision-bound Specctra DSN, pick-and-place, DRC, DXF/GenCAD/IPC-2581/ODB++.
**Source:** [`crates/copperpour-core/src/tools/pcb_export.rs`](crates/copperpour-core/src/tools/pcb_export.rs)

| Tool | Description |
|------|-------------|
| `export_gerber` | Export Gerber production files for all copper/mask layers using kicad-cli. |
| `export_pdf` | Export selected PCB layers to one PDF file using kicad-cli, optionally in black and white. Without `layers`, plots the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts. |
| `export_svg` | Export selected PCB layers to one SVG file using kicad-cli, optionally in black and white. Without `layers`, plots the front view: F.Cu, F.Mask, F.SilkS, and Edge.Cuts. |
| `export_3d` | Export the PCB as a 3D model using kicad-cli, with explicit control over unspecified footprint models. |
| `check_3d_models` | Audit placed footprints in a `.kicad_pcb` file on disk for missing 3D models or broken/unresolvable model file paths before `export_3d`; skips `dnp` and `board_only` footprints unless requested. |
| `export_bom` | Generate KiCad 10's CSV Bill of Materials from schematic fields. |
| `export_netlist` | Export a netlist: `format: "ipc"` writes the board's IPC-D-356 netlist (`pcb export ipcd356`); `format: "kicad"` exports a KiCad netlist from the root schematic beside the board (reported as `source_schematic`), and is refused when that schematic does not exist. An unknown format is refused before kicad-cli runs. |
| `export_specctra_dsn` | Export a deterministic, revision-bound Specctra DSN plus reverse manifest from a supported live KiCad board. The Rust exporter is the default. On KiCad 10, explicitly set `native_bridge_mode` to `prefer` or `require` for the optional authenticated ActionPlugin native exporter. Shared manifest/import checks run first; native is then attempted before Rust-only outline checks. `require` never falls back and returns `plan_blocked` if the native export is unavailable or fails semantic validation. `prefer` applies Rust writer limits only on fallback. KiCad-native circular cutouts can therefore export without relaxing SES validation. Preserves locked straight tracks and through vias as fixed wiring. Supports netted copper zones as planes and straight, netless routing rule areas with whole-micrometre vertices as keep-outs; a rule area that allows both tracks and vias is recorded as `fill_only` and listed in `rule_areas_not_exported` instead of being written, and a native DSN's keep-out for it is removed and counted in `native_keepouts_dropped`; refuses unsupported zone/rule-area forms, unlocked tracks/vias, routed arcs, unsupported geometry, or incomplete rules. Circular Edge.Cuts arcs are flattened within the board's `max_error`. The Rust DSN writes net-class track widths and clearances at the DSN's 0.1 µm resolution. Pads that share a number, such as a connector's two `MP` pads, export as separate pins (`J1-MP`, `J1-MP@1`), and the manifest records each pin's pad UUID. A native DSN's names for them are matched to the pads by position; two pads of one number at one position are refused. |
| `export_position_file` | Generate a component placement (pick-and-place) position file for SMT assembly. |
| `export_dxf` | Export the PCB to DXF, one file per requested layer, using kicad-cli. `layers` is required — there is no all-layers default. For mechanical CAD interchange. |
| `export_gencad` | Export the PCB in GenCAD format using kicad-cli. |
| `export_ipc2581` | Export the PCB in IPC-2581 format using kicad-cli — a unified fab/assembly/test data format. |
| `export_odb` | Export the PCB in ODB++ format using kicad-cli — a unified fabrication data format. |
| `refill_zones` | Refill every copper pour zone over KiCad IPC. Per-zone selection is not available; requires a running KiCad with the board open. |
| `get_drc_violations` | Run KiCad's configured DRC on the saved board and return up to `limit` violations (default 50). Reports full totals, `shown`/`truncated`, the saved snapshot checked, `ignored_checks`, and `outcome` coverage. Optional `sync_live_board` saves the exact live board first; `output` writes the full report. Finding items identify ownership by exact UUID where available. |

---

## Library

### `library` · 20 tools
**Purpose:** Search, register, and author symbol and footprint libraries — create symbols and footprints, edit pads, graphics, metadata and 3D models.
**Source:** [`crates/copperpour-core/src/tools/library.rs`](crates/copperpour-core/src/tools/library.rs)

| Tool | Description |
|------|-------------|
| `create_footprint` | Create a new footprint (`.kicad_mod`) file at `output` using footprint `name` and a `pads` layout, each pad optionally with a `drill` size and `drill_offset`, in the KiCad 10 format KiCad writes, with courtyards on the pad sides, a fab outline, and optional `silkscreen` graphics (`outline`, `pin1_only`, or `none`). Back-only copper uses back layers for the fab and silk graphics and mirrors the Reference and Value fields on those layers. |
| `edit_footprint_pad` | Atomically edit or renumber matching pads, including valid circle/rect/oval/roundrect/custom shape transitions, a roundrect pad's corner ratio, a custom pad's anchor and primitives (`custom_shape`, replacing the whole list), independent dimensions, a drilled pad's `drill_offset` (set, replaced, or cleared), the pad's layers (written as KiCad writes them), the pad's zone connection override, its fabrication property (castellated, heatsink, testpoint, …), and its own solder mask and paste margins, each reported with its previous and current value. |
| `set_footprint_graphics` | Atomically append, replace, or delete `line`, `arc`, `rect`, `circle` and `poly` primitives on one footprint layer; `rect`, `circle` and `poly` require `fill`. Replacement/deletion preserves unrelated source and rejects graphics referenced by a group. |
| `set_footprint_metadata` | Atomically replace a footprint description, tags, supported attributes, Value text, or its own solder mask and paste margins while preserving unrelated source. Empty tags or attributes remove their block. Reports each changed field's previous and current value, and warns when attributes drop the footprint type or an attribute it does not accept. `field_placements` moves, turns, hides, re-layers, resizes or restyles its fields (Reference, Value, user fields) as KiCad writes them, in `set_symbol_properties`' keys plus layer, size, thickness, bold, italic, knockout, mirrored (or mirror `auto`) and alignment. |
| `set_footprint_models` | Atomically append, replace, or delete one or more top-level 3D model blocks with optional offset, scale, and rotation transforms, visibility and opacity, in KiCad's layout; replace keeps a same-path model's visibility and opacity and warns when it drops them. |
| `register_footprint_library` | Register a local footprint library directory in the KiCAD global or project library table. Set `replace_existing` to update a stale URI in place while preserving entry metadata. Returns `plan_blocked` if the global table path cannot be resolved. |
| `list_footprint_libraries` | List all registered footprint libraries (global and/or project). Returns `plan_blocked` if the requested global table path cannot be resolved. |
| `create_symbol` | Create a new KiCAD schematic symbol and append it to a `.kicad_sym` library, with optional footprint, description, keywords, footprint filters, custom fields and exclude-from attributes (`exclude_from_sim`, `in_bom`, `on_board`, `in_pos_files`). |
| `delete_symbol` | Delete a symbol definition from a `.kicad_sym` library. |
| `set_symbol_properties` | Set the Reference prefix, Value, Footprint, Datasheet, Description, keywords, footprint filters or custom fields of an existing library symbol, or rename or remove its custom fields, with a revision-checked write, reporting each field's previous and current value. Empty keywords or filters remove their property. `field_order` puts named custom fields first, in that order. `field_placements` moves, turns or hides any field's text, in the symbol's own coordinates. `exclude_from_sim`, `in_bom`, `on_board` and `in_pos_files` set a root symbol's exclude-from attributes. |
| `edit_symbol_pin` | Set the electrical type, graphic style, name, number, position, angle, length or visibility (`hidden`) of one pin of an existing library symbol, chosen by number, by unit or body style where the number is in more than one, and by its current name or connection point where it shares a number in one place, refusing a number KiCad's symbol checker would call a duplicate, with a revision-checked write, reporting each changed part's previous and current value. |
| `list_symbols_in_library` | List symbol names in a `.kicad_sym` file, up to `limit` (default 100), with full `count` and `shown`/`truncated`. |
| `register_symbol_library` | Register a `.kicad_sym` library file in the KiCAD global or project symbol table. Reports `inserted`/`unchanged`/`updated`; set `replace_existing` to update a stale URI in place while preserving entry metadata. Returns `plan_blocked` if the global table path cannot be resolved. |
| `list_symbol_libraries` | List all registered symbol libraries (global and/or project). Returns `plan_blocked` if the requested global table path cannot be resolved. |
| `search_symbols` | Search registered symbol libraries by name or keyword, the project's (`project_dir`) before the global ones, up to `limit` (default 50); `count`/`shown` count returned matches and `truncated` identifies an additional match. |
| `list_library_footprints` | List all footprints in a specific registered library (`.pretty` directory). |
| `get_footprint_info` | Return detailed information about a footprint, its 3D models (path, transforms, visibility, opacity) included. Set `include_pads` for pad geometry, including each pad's drill size and shape offset (a custom pad also gets its `custom_shape`), and `include_graphics` (and optionally `graphics_layer`) to inspect supported top-level primitives, geometry, stroke, fill, and item IDs. Lists each field (`fields`) with its text and the keys `set_footprint_metadata`'s `field_placements` takes. |
| `search_footprints` | Search registered footprint libraries by name, the project's (`project_dir`) before the global ones, up to `limit` (default 50); `count`/`shown` count returned matches and `truncated` identifies an additional match. |
| `search_3d_models` | Search KiCad's bundled `3dmodels` directory and/or a project's `3dmodels/` folder for `.step`, `.stp`, `.stpz`, `.stp.gz`, `.step.gz`, `.igs`, `.iges`, `.wrl`, `.wrz`, `.x3d`, `.idf`, and `.emn` files by substring, returning KiCad variable paths (`${KICAD*_3DMODEL_DIR}/...` or `${KIPRJMOD}/3dmodels/...`) and resolved paths up to `limit` (default 50). |
| `get_symbol_info` | Return detailed information about a schematic symbol: pins (each with its unit and body style), KiCad's pin count, duplicate-pin warnings, properties, the exclude-from attributes a placement takes, description, the drawing item by item (each with its unit, body style, index and item in `create_symbol`'s vocabulary) and the library's revision, which `set_symbol_graphics` takes. Name it by `lib_id` through the library tables, or by `library_path` and `symbol_name` in a `.kicad_sym` file, registered or not. |

---

### `library_maintenance` · 10 tools
**Purpose:** Maintain library files as a whole: upgrade their file format with content checked, rename library symbols and footprints, change several pins of a library symbol in one write, remove one pin of a library symbol, edit a library symbol's graphics, and remove symbol or footprint library table entries.
**Source:** [`crates/copperpour-core/src/tools/library_upgrade.rs`](crates/copperpour-core/src/tools/library_upgrade.rs), [`crates/copperpour-core/src/tools/library.rs`](crates/copperpour-core/src/tools/library.rs), [`crates/copperpour-core/src/tools/footprint_rename.rs`](crates/copperpour-core/src/tools/footprint_rename.rs), [`crates/copperpour-core/src/tools/symbol_rename.rs`](crates/copperpour-core/src/tools/symbol_rename.rs), [`crates/copperpour-core/src/tools/symbol_pins.rs`](crates/copperpour-core/src/tools/symbol_pins.rs), [`crates/copperpour-core/src/tools/symbol_graphics.rs`](crates/copperpour-core/src/tools/symbol_graphics.rs)

| Tool | Description |
|------|-------------|
| `upgrade_library` | Upgrade a `.kicad_sym` symbol library or a `.pretty` footprint library to the running KiCad's file format with `kicad-cli`, comparing each older file with its upgraded copy as KiCad reads both, and replacing the older files in one journalled transaction only when none differs; a dry run, the default, reports counts and the files that differ or carry notes. |
| `unregister_footprint_library` | Remove a footprint library entry from the KiCAD global or project library table, reporting `removed` or `unchanged` (nickname absent). Refuses, writing nothing, while the given project's saved schematic or board still references the nickname. Returns `plan_blocked` if the global table path cannot be resolved. |
| `unregister_symbol_library` | Remove a `.kicad_sym` library entry from the KiCAD global or project symbol table, reporting `removed` or `unchanged` (nickname absent). Refuses, writing nothing, while the given project's saved schematic or board still references the nickname. Returns `plan_blocked` if the global table path cannot be resolved. |
| `rename_footprint` | Rename a footprint in its `.pretty` library as KiCad's footprint editor does: `NEW_NAME.kicad_mod` with the new name inside, and the Value too when it equals the old name. Refuses a name in use, including one that differs only in case, and names KiCad cannot use; a case-only rename requires a regular file. Symbols' Footprint fields and placed footprints keep the old library id. |
| `rename_symbol` | Rename a symbol in its `.kicad_sym` library as KiCad's symbol editor does: the symbol and its unit blocks take the new name, derived symbols extend it, and the Value changes when it equals the old name; the name is stored escaped as KiCad stores it, and the library keeps KiCad's save order. Refuses a name in use, `{slash}` read as `/` as KiCad reads it, and a symbol the library holds in both spellings. Placed symbols keep the old library id. |
| `edit_symbol_pins` | Change several pins of one existing library symbol in one revision-checked write, each entry choosing a pin and setting its parts as `edit_symbol_pin` does; every entry is checked before anything is written, so one refused entry writes nothing. Entries choose pins as the library reads before the call, so pins can swap numbers; `keep: "body"` with `length` keeps the pin's end at the body. Reports each pin's changes in entry order. |
| `delete_symbol_pin` | Remove one pin of an existing library symbol, chosen as `edit_symbol_pin` chooses one (number, then unit or body style, then current name or connection point), refusing an ambiguous choice and a derived symbol before writing; reports the removed pin and the symbols that extend the symbol, which lose it too. |
| `add_symbol_pin` | Add one pin to an existing library symbol with `create_symbol`'s pin properties (number, name, type, style, x, y, angle, length, hide), into a unit and body style the symbol already draws, written as KiCad writes a pin where KiCad's save puts it; refuses a number KiCad's symbol checker would report as a duplicate, an undrawn unit and a derived symbol before writing; reports the pin and `derived_symbols`, and warns when it is off the 1.27 mm grid. |
| `derive_symbol` | Add a symbol that extends another of the same `.kicad_sym` library, as KiCad's New Symbol dialog derives one: copies of the parent's mandatory fields (Footprint and Datasheet empty unless kept, a power symbol's Value set to the new name), the parent's custom fields only when transferred, then `set_symbol_properties`' field arguments; written where KiCad saves it, the name escaped as the dialog escapes it (a space becomes `_`). Refuses a name the library has, `{slash}` read as `/` as KiCad reads it, a parent it holds in both spellings, and a parent whose chain of `extends` loops. Answers with the new symbol as `get_symbol_info` reports it. |
| `copy_symbol` | Copy a library symbol (by `lib_id` through the symbol library tables, or `library_path` + `symbol_name`) into a `.kicad_sym` library under a new name, as KiCad's Save As does: unit blocks renamed, the Value following the name when it was the name, a derived symbol's parent chain copied along into another library, or with `flatten` one root symbol as Save As with Flatten writes it, then these field arguments of `set_symbol_properties`: `reference_prefix`, `value`, `footprint`, `datasheet`, `description`, `keywords`, `fp_filters` and `fields`; written where KiCad saves it. A missing target library is created (`created_library`), folders included, in the source library's format version, without a library table entry. Refuses a taken name, for the copy or a parent, libraries of different format versions, a source or parent name defined twice, a broken parent chain, a source or target that is not a regular file, and a symbolic link as target. Answers with the copy as `get_symbol_info` reports it. |
| `set_symbol_graphics` | Append items to one unit and body style of an existing library symbol, or replace or delete one item, chosen by the index and revision `get_symbol_info` lists; a revision that no longer matches the file is refused, as is a derived symbol. Items are in `create_symbol`'s vocabulary and written in KiCad 10's layout, with nothing else in the file changed; reports the items written or removed, the unit's graphics after the edit and the new revision. |

---

### `model_3d` · 1 tool
**Purpose:** Generate approximate package STEP geometry without an external CAD runtime.
**Source:** [`crates/copperpour-core/src/tools/model_3d.rs`](crates/copperpour-core/src/tools/model_3d.rs)

| Tool | Description |
|------|-------------|
| `create_3d_model` | Create a new AP214 STEP approximation from an explicit body and pin-row boxes, or a single axis-aligned saved F.Fab rectangle with F.CrtYd fallback. Reports the chosen source and independent solid bounds/colours. Requires an existing parent directory; refuses existing outputs, never attaches models or edits footprints, and is write-gated through `call_tool`. See [usage, limits and independent validation](docs/3d-model-generation.md). |

## Integration

### `integration` · 11 tools
**Purpose:** JLCPCB parts database, local Freerouting MCP routing, datasheet URLs.
**Source:** [`crates/copperpour-core/src/tools/integration.rs`](crates/copperpour-core/src/tools/integration.rs); the catalog and the LCSC and EasyEDA APIs in [`crates/copperpour-core/src/sourcing/`](crates/copperpour-core/src/sourcing/); the Freerouting code in [`crates/copperpour-core/src/autorouting/freerouting/`](crates/copperpour-core/src/autorouting/freerouting/)

| Tool | Description |
|------|-------------|
| `download_jlcpcb_database` | Download or update the local JLCPCB parts database cache (SQLite). Returns `plan_blocked` if no path is specified or configured and the default per-user path cannot be resolved. |
| `search_jlcpcb_parts` | Search the local JLCPCB database by keyword, value, or category. The query is split on whitespace; a part matches only if every word appears, in any order, in its LCSC number, MPN, package, manufacturer or description (case-insensitive, `%` and `_` literal). A word that is a value (`20pF`, `4.7uF`, `1k`, `0402`) matches only as a whole value, so `20pF` does not find `220pF`. `category` keeps parts whose category contains the given text (case-insensitive, `%` and `_` literal). Results rank in-stock parts first, then as `suggest_jlcpcb_alternatives` ranks them: Basic, then Preferred, then Extended parts, then known price before unknown, price ascending, stock descending, LCSC number. A missing catalog returns `file_not_found`. |
| `list_jlcpcb_categories` | List the category names of the local JLCPCB database for `search_jlcpcb_parts`' `category` filter: top-level groups with part, in-stock and subcategory counts, or with `contains`, every full `Group / Subcategory` name containing that text. A missing catalog returns `file_not_found`. |
| `get_jlcpcb_part` | Retrieve full details for a single JLCPCB part by LCSC part number. A missing catalog returns `file_not_found`. An ID absent from the catalog returns `invalid_argument`. |
| `import_jlcpcb_part` | Import a symbol and footprint directly from JLCPCB / EasyEDA by LCSC part number (e.g. `C2856837`). Converts pins, pads, standalone non-plated holes, graphics, and custom properties (LCSC, MPN, Manufacturer, JLCPCB_Class, verified datasheet URL), saves to the project's KiCad symbol and footprint libraries with courtyards on the copper pad sides, writes supported footprint tracks and circles on their mapped silkscreen or fabrication layers, replaces generated silk only when the source silk for that layer is written, reports graphics write failures with partial import paths and layer status, and on success registers both in sym-lib-table and fp-lib-table, optionally places the component onto the schematic, and when `include_3d` is true downloads the STEP or VRML (`.wrl`) 3D model, converts EasyEDA offset/rotation to KiCad coordinates, attaches the `(model ...)` entry to the `.kicad_mod` file, and reports the `model_3d` outcome. Both formats require usable OBJ placement bounds; failures report partial import paths and skip schematic placement. WRL supplies visualization rather than a STEP solid. If neither the request nor server config supplies `project_dir`, or if `lcsc_id` is blank, the tool returns `invalid_argument`. An unavailable project directory returns `file_not_found`. A failed download, a bundle with no parseable pins or pads, or invalid geometry in a supported footprint graphics batch returns `plan_blocked`. |
| `suggest_jlcpcb_alternatives` | Suggest JLCPCB-stocked parts with the same value in the package a KiCad footprint maps to. Excludes parts below a stock floor and ranks Basic, then Preferred, then Extended parts, then known price and stock; the response states the LCSC package names matched, the ranking and what was excluded. A missing catalog returns `file_not_found`. |
| `get_jlcpcb_database_stats` | Statistics about the local JLCPCB cache: part count, category count, file size. Reports `exists: false` for a missing file and `file_not_found` when the server cannot resolve a catalog path. |
| `enrich_datasheets` | Fetch and cache datasheet URLs for all components in a schematic using the local JLCPCB catalog with LCSC API fallback. |
| `get_datasheet_url` | Retrieve the datasheet URL for a component by MPN or LCSC ID — from the local JLCPCB catalog first, falling back to the LCSC API. Omitting both identifiers returns `invalid_argument`. |
| `check_freerouting` | Locate a Freerouting installation, including KiCad PCM plugin directories, then report `engine_found`, `native_mcp_available`, and `bridge_available` as separate observed facts. |
| `route_specctra_dsn` | Route a DSN through the discovered local Freerouting JAR's native headless MCP server and create a new SES without cloud upload or replacement. The owned unauthenticated service is loopback-only; its child is reaped on every exit path. A missing Java executable or a confirmed older release returns `plan_blocked`. |

Migration from the former `autoroute` tool: use `export_specctra_dsn`,
`route_specctra_dsn`, then `plan_specctra_ses_import` / `apply_specctra_ses`.
Copperpour delegates routing to Freerouting's native MCP server instead of duplicating
the router or relying on the KiCad ActionPlugin workflow.

---

## Verification

### `verification` · 17 tools
**Purpose:** DRC and its checks' severities, design rules, layer constraints, clearance checks, KiCAD UI control. ERC lives in `sch_export` (`run_erc`), not here.
**Source:** [`crates/copperpour-core/src/tools/verification.rs`](crates/copperpour-core/src/tools/verification.rs)

| Tool | Description |
|------|-------------|
| `run_drc` | Run KiCad's configured DRC on the saved board and return up to `limit` violations (default 50), with per-rule `by_rule` counts and `shown`/`truncated`. Reports the saved snapshot checked, `ignored_checks`, and `outcome` coverage, including unchecked schematic parity or skipped creepage. Optional `sync_live_board` saves the exact live board first; `rules` filters the summary, and `output` writes the full report. Finding items identify ownership by exact UUID where available. |
| `set_drc_severity` | Set the severity of named DRC checks (`error`, `warning`, `ignore`) under `board.design_settings.rule_severities` in the `.kicad_pro`, the sibling of `set_erc_severity`. A check is one KiCad 10.0.6 has or one the file already names; any other is refused with the list. Changes only the checks named, writes nothing when they already hold those severities, and returns each check's previous and current severity. Refuses while KiCad holds the project. |
| `set_design_rules` | Set board-level design rules (clearance, trace width, via size, via annular width, hole clearance, copper-to-edge clearance, silkscreen text height and thickness) in the sibling `.kicad_pro` project file. The board file is not modified. |
| `get_design_rules` | Return the current design rule constraints from the sibling `.kicad_pro` project file. |
| `get_solder_mask_settings` | Read the board's solder mask settings (Board Setup > Solder Mask/Paste) from the saved `.kicad_pcb`: expansion (`pad_to_mask_clearance`), minimum web width, whether bridges are allowed inside footprints, the stackup's mask colours, and how many pads and footprints override the expansion with their own margin. |
| `set_solder_mask_settings` | Set `expansion_mm`, `min_web_width_mm` and `allow_bridges_in_footprints` in the board file's `(setup …)`, as KiCad writes them; a value left out is kept, and pad or footprint margins are not touched. The default dry run returns the old and new values and a `plan_revision`; apply takes it as `expected_plan_revision`. kicad-cli first loads and saves a copy and nothing is written unless KiCad reads back every value; the board is read back after the write. Refuses a board open in KiCad (KiCad 10's IPC API cannot set these) and a board saved in a format older than KiCad 7's 20220815. |
| `set_predefined_sizes` | Write the PCB editor Pre-defined Sizes list (track widths and via pad/drill pairs) into the sibling `.kicad_pro`. These fill the Track/Via dropdowns; they are not DRC limits. |
| `get_predefined_sizes` | Return the Pre-defined Sizes list from the sibling `.kicad_pro`, including the 0 / 0,0 netclass sentinel. |
| `check_kicad_ui` | Check whether the KiCad GUI is running and whether IPC responds within the requested bounded timeout; when it does not, `ipc_failure` names why. |
| `launch_kicad_ui` | Launch the KiCAD GUI application and optionally open a project file, on the X display `display` if given. |
| `open_board` | Open a `.kicad_pcb` in KiCad's PCB editor (`pcbnew`) and wait until an IPC endpoint reports that exact board; when several endpoints answer, the calls that follow use that one. An endpoint already holding the board is used without starting an editor; one started beside a running KiCad serves its own `api-<pid>.sock`, found by the board it reports. An unanswered probe stops delaying launch when a fresh NNG connection confirms the listener is gone. |
| `copy_routing_pattern` | Copy the segments, arcs and vias inside a source region of a board KiCad is not holding, shifted by (dest_x - src_x1, dest_y - src_y1). An item is copied when all of its points (segment start/end, arc start/mid/end, via position) are inside the region, edges included; one that crosses the edge is listed in `excluded_crossing` and not copied. Copies keep every attribute and get fresh UUIDs. |
| `set_layer_constraints` | Set per-layer design constraints (min trace width, clearance) as named rules in the sibling `.kicad_dru` custom-rules file. |
| `set_custom_rule` | Add or replace one named rule in the sibling `.kicad_dru`: constraints with min/opt/max values, none for `bridged_mask` and `via_dangling`, or the item types `disallow` names, and an optional condition, layer and severity, the rest of the file left as written. A new rule goes last, where KiCad gives it precedence over earlier rules. Refuses, writing nothing, when KiCad 10's rule parser would fault any rule in the resulting file, or when `kicad-cli` does not load it on a copy of the board; on a board with no item yet, the first check alone decides. |
| `delete_custom_rule` | Delete one named rule from the sibling `.kicad_dru` with the blank space before it, the rest of the file left as written. Refuses, writing nothing, when no rule or more than one has the name, when KiCad 10's rule parser would fault a rule left in the file, or when `kicad-cli` does not load what is left on a copy of the board; on a board with no item yet, the first check alone decides. |
| `list_custom_rules` | List the rules in the sibling `.kicad_dru` in file order, each with its name, line and text as written, and `faults`, what `set_custom_rule`'s check of the file finds. A fault the check cannot read past hides the rules after it; a string left open, or a text variable, which KiCad expands and the check does not, hides them all. A rule with no name is not listed. `kicad-cli` is not run, so property names come back in `unchecked_properties`. A board with no rules file gives `exists: false` and no rules. |
| `check_clearance` | Measure footprint spacing from the live KiCad board when open, otherwise the saved file. `mode: "anchor"` (default) preserves placement-origin distance and its deprecated `distance_mm` alias. `mode: "courtyard"` measures transformed authored-courtyard bbox edge distance, reports overlap, and refuses absent/unreadable courtyards or opposite-side comparisons. Neither mode measures copper clearance; use `run_drc` for that. |

---

## Configuration

### `config` · 7 tools
**Purpose:** User preferences, project rules, design rules, fab constraints. **Call `load_user_config` at session start.**
**Source:** [`crates/copperpour-core/src/tools/config.rs`](crates/copperpour-core/src/tools/config.rs)

| Tool | Description |
|------|-------------|
| `load_user_config` | Load the user's global Copperpour preferences (manufacturers, fab constraints, default passives, design rules). Call at session start. `source` says file or defaults; a file that exists but cannot be parsed or read is refused (`invalid_configuration`), never replaced by defaults. Returns `plan_blocked` if the per-user path cannot be resolved. |
| `save_user_config` | Update a user preference using dot-notation, e.g. `fab_constraints.fab_house`. Keeps every other key, reports the file as read back, and refuses an unreadable, malformed, or non-regular file. Returns `plan_blocked` if the per-user path cannot be resolved. |
| `load_project_config` | Load project-specific config from `<project_dir>/.copperpour/project.json`. Project overrides user. `source` says file or defaults; an unusable file is refused. |
| `save_project_config` | Save a project-specific rule or override using dot-notation. Refuses an unreadable, malformed, or non-regular project config file. |
| `get_effective_config` | Return the merged config (user defaults + project overrides) with `sources` for each half. The config Claude should use for design decisions; refuses rather than merge defaults in place of a file that cannot be used. Returns `plan_blocked` if the per-user path cannot be resolved. |
| `add_design_rule` | Add a natural-language design rule Claude should follow. Examples: "Always use 100nF X7R for MCU decoupling within 3mm of power pin". Returns `plan_blocked` for user scope if the per-user path cannot be resolved. |
| `list_design_rules` | List all active design rules (user-level + project-level). Returns `plan_blocked` if the per-user path cannot be resolved. |

---

## Design Review

### `design_review` · 6 tools
**Purpose:** AI-powered design audits: decoupling, connections, power rails, DFM, BOM health.
**Source:** [`crates/copperpour-core/src/tools/design_review.rs`](crates/copperpour-core/src/tools/design_review.rs)

| Tool | Description |
|------|-------------|
| `audit_decoupling` | Audit schematic connectivity between IC power nets and decoupling capacitors; findings use primary net names. Does not measure PCB placement distance. Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance. |
| `audit_connections` | Check for common connection mistakes: missing pull-ups on I2C/reset, missing series resistors on LEDs, floating inputs, shorted outputs. Findings use primary net names. Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance. |
| `audit_power_rails` | Check power rail integrity: missing bulk capacitance, no test points, missing regulator output caps. Reports the primary name of each rail. Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance and pools only global rails across sheets. |
| `audit_manufacturing` | DFM checks for the configured fab house: component spacing, silkscreen overlap, via-in-pad, acid traps, board-outline issues. |
| `run_design_review` | Run all available audit checks across every reachable schematic sheet and produce a consolidated report with status, coverage, and diagnostics. Net findings use the same primary names as the individual audits. Returns `INCOMPLETE` rather than approval when coverage is partial or failed. |
| `check_bom_health` | Analyze the BOM for supply-chain risks: parts with no MPN, lifecycle warnings, low stock, unavailable from preferred distributors. Defaults to one file; `schematic_scope: hierarchy` covers every reachable sheet instance. |

---

## Templates

### `templates` · 4 tools
**Purpose:** Reference circuit library — USB-C, LDO, buck converter, STM32, I2C, LED — verified component values.
**Source:** [`crates/copperpour-core/src/tools/templates.rs`](crates/copperpour-core/src/tools/templates.rs)

| Tool | Description |
|------|-------------|
| `search_templates` | Search the reference circuit template library. Returns matches for common subcircuits; templates have verified component values. |
| `get_template` | Get full details for a template: components, connections, design notes. Use the template ID from `search_templates`. An unknown ID returns `invalid_argument` for `template_id`. |
| `apply_template` | Instantiate a template into the current schematic. An unknown ID returns `invalid_argument` for `template_id`. A missing or unreadable schematic returns `file_not_found`; invalid saved bytes or a parse failure on load return `malformed_file`. Other load failures, such as a blocked cooperative lock with a readable schematic, return `plan_blocked`. A failed read of the in-memory candidate's designators also returns `plan_blocked`. A library symbol that cannot be resolved or prepared also returns `plan_blocked`. Places components with space for labelled stubs and wires resolvable connection-map entries; `net_mappings` re-binds template nets. Inspect saved `connections_made`, `connections_unresolved`, `unconnected_pins` and `joined_existing_nets`. Placement and each net are separate writes. The deprecated `connections_to_wire` is the mapped guide, not outstanding work. |
| `list_template_categories` | List all available template categories and the number of templates in each. |

**Built-in templates** (loaded by `load_all_templates` in `templates.rs`):
`usb_c_5v_sink`, `ldo_3v3`, `stm32_minimal`, `i2c_pullups`, `led_indicator`, `buck_converter`.

---

## Manufacturing

### `manufacturing` · 4 tools
**Purpose:** Design-to-fab pipeline: export Gerber+BOM+positions package, validate for fab house, estimate cost.
**Source:** [`crates/copperpour-core/src/tools/manufacturing.rs`](crates/copperpour-core/src/tools/manufacturing.rs); fab house profiles and JLCPCB assembly in [`crates/copperpour-core/src/fab/`](crates/copperpour-core/src/fab/)

| Tool | Description |
|------|-------------|
| `export_manufacturing_package` | Generate Gerbers, drill, fab-house BOM, and pick-and-place. JLCPCB assembly requires the exact board open with IPC enabled: native pad-box midpoints and board exports share a stable live snapshot, then versioned CPL corrections apply. Geometry and correction evidence remain separate; Component Placements preview is required. The whole evidence is written beside the CPL (`placement_orientation.evidence_path`); the response counts its lists and returns up to `limit` applied corrections (default 50). An incomplete package returns `handler_error` with the files written and the warnings to resolve. |
| `validate_for_manufacturing` | Board pre-flight before ordering: checks outline, design rules, footprints, routing evidence, and complete DRC results. Returns the verdict first and up to `limit` issues (default 50) with `issues_count`; optional `output` writes them all. |
| `generate_jlcpcb_order_link` | Upload the JLCPCB package (Gerbers, drills, and for assembly an EasyEDA-format BOM and CPL) to JLCPCB through EasyEDA's order endpoint and return the quote link JLCPCB gives, which opens with the files loaded after a JLCPCB login. DRC checks the exported board before upload unless skipped. An incomplete package, a DRC execution failure, missing unconnected-item evidence, DRC errors, or an unmeasurable outline returns `plan_blocked` with `upload_outcome: not_sent`. Local export and staging can run before the refusal. An upload request that fails before sending returns `handler_error` with `upload_outcome: not_sent`; files sent, or possibly sent, without a usable link return `mutation_outcome_uncertain` with `order_id`: inspect before retrying. Places no order. Needs the `jlcpcb` build feature. |
| `estimate_cost` | Estimate total manufacturing cost from board dimensions, layers, and the parts the BOM lists, with an itemized breakdown. For JLCPCB, parts with an `LCSC` field are priced from the local catalog at the price break for the order's quantity, plus the fee per unique Extended part, and the response lists which parts were priced from data. |

---

## DRC entry points

Use `run_drc` for an interactive summary and `get_drc_violations` in an export
workflow. Both use `tools::drc` for synchronization, refill ordering and source
evidence, and `cli::run_drc` for parsing and item ownership. By default they
check the saved file. Standalone refill waits for completion and leaves saving
to the caller. See [DRC synchronization](docs/DRC_SYNCHRONIZATION.md).

## Regenerating this doc

Update tool rows from the `tool!(...)` definitions in
`crates/copperpour-core/src/tools/`. At release, `cargo xtask fix-doc-counts`
updates the totals from the registry; each table's rows must then match its
toolset's `tools()` list.
