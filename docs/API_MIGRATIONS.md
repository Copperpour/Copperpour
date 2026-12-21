# Copperpour MCP API migrations

Copperpour's tool names, arguments and responses are public API. This file
records intentional changes to them, newest release first, with the supported
replacement workflow.

Changes not yet released are in [`api-migrations/`](api-migrations/), one file
per change. `cargo xtask collect-api-migrations <version>` moves them here when
a release is cut.

Changes from Konnect, up to its last release, v0.13.0, are in
[Konnect's copy of this file](https://github.com/mixelpixx/Konnect/blob/v0.13.0/docs/API_MIGRATIONS.md).

## v0.21.1

### KiCad PCM package no longer caps the KiCad version

The PCM package's version entry drops `kicad_version_max` (`10.99`), so KiCad's
Plugin and Content Manager offers it on KiCad 11 as well. KiCad 11 is not yet
verified end to end (#24); see the release notes for its known limitations.
KiCad 10 installs are unaffected.

### Per-OS KiCad PCM zips replace the merged 3-OS archive

The monolithic 3-OS KiCad PCM release archive (`copperpour-pcm-v<version>.zip`)
and the separate `copperpour-pcm-v<version>-linux-aarch64.zip` release asset
have been retired. Releases now publish one PCM zip per OS
(`copperpour-pcm-v<version>-linux.zip`, `copperpour-pcm-v<version>-macos.zip`,
and `copperpour-pcm-v<version>-windows.zip`), keeping each archive well under
KiCad's 100 MB addon repository download limit.

The published `copperpour-pcm-v<version>-linux.zip` bundles both `x86_64` and
`aarch64` Linux binaries (`plugins/bin-linux-x86_64/copperpour` and
`plugins/bin-linux-aarch64/copperpour`) behind `plugins/bin/copperpour`
(`packaging/pcm-launcher.sh`) and `plugins/settings_launcher.py`. The macOS zip
carries the universal binary at `plugins/bin/copperpour`, and the Windows zip
carries `plugins/bin/copperpour.exe`. Existing installations from the 3-OS
archive (`plugins/bin-macos/copperpour`) remain supported by
`settings_launcher.py`, `pcm-launcher.sh`, and `copperpour init`/`uninstall`.

To satisfy KiCad PCM's unique numeric version rule across per-OS entries, each
OS zip and submission entry stamps `patch * 10 + os` (`1` = Linux, `2` = macOS,
`3` = Windows; for example, `0.22.0` becomes `0.22.1`, `0.22.2`, and `0.22.3`),
while `copperpour --version`, Git tags, release filenames, and `.mcpb` bundles
retain `X.Y.Z`. `packaging/merge-pcm.py` now merges the two Linux architecture
zips into `copperpour-pcm-v<version>-linux.zip`, and
`packaging/pcm-submission-metadata.py` accepts the three per-OS zips and emits
three `versions` entries.

#### What callers and users should do

- Download the per-OS zip for your platform
  (`copperpour-pcm-v<version>-{linux,macos,windows}.zip`). Linux ARM64 users
  install `copperpour-pcm-v<version>-linux.zip` directly instead of a separate
  `linux-aarch64` zip.
- Existing KiCad PCM users on `0.21.0` upgrade cleanly to `0.21.1` and later without
  manual intervention.
- Release or packaging scripts invoking `packaging/merge-pcm.py` must pass the
  Linux `x86_64` and `aarch64` zips, and scripts invoking
  `packaging/pcm-submission-metadata.py` must pass the dual-arch Linux zip
  together with the macOS and Windows zips.

## v0.21.0

### `add_board_outline` runs its outline in one KiCad commit over live IPC (patch release)

Over live KiCad IPC, `add_board_outline` sent its lines and arcs as one `CreateItems`
batch outside a client commit. KiCad then publishes the items it accepted even when it
rejects others, so one rejected primitive left a partial outline on the live board, and
a retry added a second one.

The batch now runs inside one client commit, and Copperpour asks KiCad to drop it when
a primitive is rejected. When KiCad acknowledges the drop, the call fails with
`handler_error` and `recovery.evidence.rollback` is `"confirmed"`, with the
`commit_id`. When the drop is not acknowledged, the call fails with
`ipc_outcome_unknown` instead. When KiCad refuses the whole batch or its publication,
Copperpour likewise asks KiCad to drop the commit, and a publish answered with a reply of
the wrong type is reported as `ipc_outcome_unknown` without a drop. The saved board file
is not modified in any of these cases. After a rejected primitive or an uncertain
outcome, the recovery guidance still says to inspect the live board before retrying.

### `add_power_symbol` and `batch_add_power_symbol` take `lib_id` (minor release)

Issue #854. Both tools take an optional `lib_id`, such as `MyPower:GND`, that names the
power symbol to place. `power_net` stays the rail name and is written as each symbol's
Value. A `lib_id` whose definition has no power flag is refused as `invalid_argument` on
`lib_id` before anything is written. The symbol is not resolved, and `lib_id` not checked,
when `add_power_symbol` finds the pin already on the rail, or when
`batch_add_power_symbol` has nothing to place because every pin is already on the rail or
every stub is blocked; those calls answer as before.

When `lib_id` is omitted, the tools now use the library symbol of the first power
symbol on the sheet being edited whose Value is `power_net`, skipping an instance drawn
from a sheet-local copy of its definition. The definition must have exactly one pin:
a power output for `PWR_FLAG`, or a net-naming power input for other rail names.
Only when the sheet has no such match do they place
`power:<power_net>`, as before. A sheet that already draws `GND` from a project library
therefore gets that library's symbol, where it used to get KiCad's stock `power:GND`.
Pass `lib_id: "power:<power_net>"` to keep the stock symbol.

A reply that places a symbol reports the choice in `lib_id_source`: `argument`,
`existing_symbol` or `default`. `batch_add_power_symbol` also reports each placed
symbol's saved `lib_id` in `groups[].symbol.lib_id`.

An empty `power_net` is now refused as `invalid_argument` before the call runs; it used
to fail as `plan_blocked` when `power:` could not be resolved.
For placement on a named pin, a symbol with the wrong number of pins is refused on
`lib_id` when the caller supplied it, or on `power_net` otherwise.

For a rail whose name no library symbol has, pass a stock symbol with the rail as
`power_net`, for example `lib_id: "power:VCC"` with `power_net: "+24V_ISO"`. This replaces
the earlier advice to use `add_schematic_component`.

### `add_stackup_table` (minor release)

New `pcb_text` tool (`add_stackup_table`) that places KiCad's 7-column physical stackup
table (`Layer Name`, `Type`, `Material`, `Thickness`, `Color`, `Epsilon R`,
`Loss Tangent`) on an enabled board layer using English headers and values matching
`Build_Board_Stackup_Table`.

- **Arguments:** `board` (path to `.kicad_pcb`, required), `layer` (enabled canonical
  KiCad layer name or fixed alias; `Rescue` is refused, required), `x` and `y` (top-left
  coordinates in mm, required), and optional `units` (`"mm"` or `"mils"`, default `"mm"`;
  explicit `null` or any other value is refused with `invalid_argument`).
- **Behavior:** The table is a static snapshot and does not update automatically when the
  stackup changes later. Column widths are estimated from cell character counts (1.5 mm
  glyph width plus margins, rounded up to 0.5 mm) with 4 mm row heights, matching KiCad's
  table values rather than pixel-identical `Autosize()` dimensions. Bounds are checked so
  `x`, `y`, `x + width`, `y + height`, and column widths fit in KiCad's signed 32-bit
  nanometre range.
- **Modes:** On an open board in KiCad 10.0.7+, the table is created live via
  `CreateItems` inside a checked commit (`source: "ipc"`, `saved: false`). If the running
  KiCad does not support PCB table creation (`ISC_INVALID_TYPE`, `AS_UNHANDLED`, or
  `AS_UNIMPLEMENTED`), the empty commit is dropped and the tool returns
  `unsupported_capability` without modifying the saved file. When KiCad does not hold the
  board open (or IPC is unreachable with no lock), the tool appends the `(table ...)`
  S-expression using a revision-checked write (`source: "file"`, `saved: true`, plus
  `fallback_reason` and `warning`).
- **Verification:** Both paths read the placed table back and verify its UUID, layer,
  column count, column widths, row heights, cell count, text, layer, and bounds before
  returning success; a readback failure or mismatch returns `mutation_outcome_uncertain`.
- **Limits:** Older board format versions (`< 20200922`) and irregular copper stacks
  return `plan_blocked`. Expected refusals do not affect existing tools.
- **Call policy:** Classified in `OTHER_TOOLS` in `call_tool_policy.rs`, so `call_tool`
  runs it only when `call_tool_allow_writes = true`.

### `add_wire` and `batch_add_wire` report wire UUIDs and the junctions they add (minor release)

Issue #920. Both responses gain keys; existing keys keep their meaning.

`add_wire`'s `added_wire` now carries the new wire's `uuid` beside `x1`, `y1`, `x2`
and `y2`. A new `junctions_added` lists the junction dots the call wrote, as
`[{x, y}]` in millimetres, the form `add_power_symbol` uses. A dot that was already on
the sheet at that point is not listed.

`batch_add_wire` keeps `added_wires`, the count. A new `wires` lists each added wire
with its `uuid` and endpoints, in input order, and a new `junctions_added` lists the
dots the call wrote, as in `add_wire`.

Callers that read the sheet back to find a new wire's UUID, for
`delete_schematic_wire`, or to learn whether a dot went in, can use these keys
instead.

### `align_components` refuses to land a pad on another net's copper (minor release)

`align_components` now runs the copper check that `set_component_placements`,
`move_component` and `rotate_component` run on a live board
([#261](https://github.com/Copperpour/Copperpour/issues/261)). Before any
change it tests each aligned footprint's pads, at their aligned position,
against the vias, tracks and arcs of other nets, and refuses the whole
alignment as `plan_blocked` if a pad would overlap one: no commit is opened
and nothing moves. As for the other three tools, only overlap counts;
clearance, zones and the pads of other footprints, including others in the
same alignment, are not checked. A check that cannot complete, for example
because KiCad gives no outline for a pad, also refuses the alignment as
`plan_blocked`, whatever `allow_copper_conflicts` says.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` aligns anyway despite conflicts and still
  returns them, with a `warning`.
- `dry_run: true` moves nothing and returns the check, `dry_run: true`,
  `source`, and `count` and `placements`, each footprint's `reference` with
  its `current` and `target` pose (`x`, `y`, `rotation`).

The success response and the conflict refusal now carry `copper_check`, in
the same form as the other three tools. `aligned_count` and `components` are
unchanged.

A reference no footprint carries is now refused in the check, before any
commit, with the reason `footprint <reference> not found on board`
(`footprints <a>, <b> not found on board` when several are missing). The
error kind is unchanged: `invalid_argument`, naming the first missing
reference as `references[i]`.

### `apply_copper` applies a dry-run plan by its revision alone (minor release)

Issue #1018. An `apply_copper` call with `dry_run: false` and
`expected_plan_revision` may now omit both `tracks` and `vias`. It then takes
the plan of the dry run that returned that revision. The server process keeps
the plans of its last 8 dry runs. A kept plan for a different board path is
refused as `stale_target` before contacting KiCad. On the same board path,
the kept plan is checked as an inline plan is: it is resolved against the
live board (a net or layer the board no longer has is `invalid_argument` on
that item), and a revision mismatch is `stale_target`. Nothing is written in
either case. Commit, read-back and the response are unchanged.

If the server does not hold that plan (it restarted, 8 newer dry runs
replaced it, or the dry run went to another server process), the call is
refused as `invalid_argument` on `expected_plan_revision` before anything is
sent to KiCad. Send `tracks` and `vias` with the revision, or dry-run again.

Calls that send `tracks` or `vias` work as before. Before this change, an
apply without either was refused as an empty plan (`invalid_argument` on
`tracks`).

### `plan_specctra_ses_import` and `apply_specctra_ses` import a wire Freerouting marks `protect` (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` refused a session in which a
wire carried `(type protect)`, with "unsupported SES field 'type' inside 'wire'",
though they took the same mark on a via (#1579). Freerouting 2.6 writes it on the
exit stubs it places at fine-pitch pins until it releases them after the
optimizer, on stubs it keeps because releasing them would open a connection, and
on the BGA escapes it commits, which it does not release. Such a wire now imports
as ordinary, unlocked copper, as the via does and as KiCad's own SES import does.
A session refused for such a wire now imports; no call changes. A stub Freerouting
never connected imports as a dangling track, which KiCad's DRC reports. Any other
wire or via type is refused, and the refusal now names the net and the type.

### `apply_template` keeps parts on the page and completes the bundled maps (minor release)

`apply_template` used to place every part in one column below
`position_x`/`position_y`, however far that ran past the page. On default A4,
`stm32_minimal` ran to y=405 (#89). When the sheet's drawing area is known, the
column now continues in new columns to the right. Each new column is level with
the first part's top and starts before the next part would reach the frame's
bottom or the title block. Placement measures symbol bodies, pins, and visible
fields. Clearance grows with the widest planned net label, including generated
names and names changed by `net_mappings`. The layout uses the drawing area
read during preflight. Read the placed positions from `components_placed` as
before; they differ from earlier releases.

When the parts still cannot fit inside the frame, for example from a position
near its edge, the call returns `plan_blocked` with `operation: "apply_template"`
and writes nothing. The message names the part and the frame edge it would come
too close to. Move the template away from that edge; for the right or bottom
edge, a larger page or a sheet of its own also helps. When the drawing area
cannot be read, for example on a `User` page size, placement stays one column as
before, and the new `drawing_area_unavailable` field gives the reason (the same
reason `check_schematic_page_fit` reports).

The bundled `usb_c_5v_sink` and `buck_converter` maps now wire every part.
`usb_c_5v_sink` uses `Power_Protection:PRTR5V0U2X` for its ESD protection
instead of a 2-pin `Device:D_TVS` and wires it and the VBUS capacitor.
`buck_converter` wires EN, the input, output and bootstrap capacitors and the
feedback divider; on a sheet with no conflicting labels it reports no
`connections_unresolved` entries. Its switch node keeps the name it had.

### `batch_connect_to_net` failures are typed refusals (patch release)

When every pin in a `batch_connect_to_net` call failed, it set `isError`
with the per-pin reasons in `errors` but, unless a pin's label anchor was
blocked, no structured `error` — so observers and bug-report capture read
it as the generic `handler_error` (#1417). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_to_net"` and
`reasons` holding the same strings as `errors`, plus a `message`. For a
blocked anchor mixed with other failures, `reasons` now lists every pin's
reason; before, it listed only the blocked anchors. Read `reasons` (or
`errors`), correct the reference, pin number or stub obstacle it names,
and retry. Nothing was written before and nothing is written now.

A schematic that cannot be found now returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path
and retry. A directory given as the schematic now returns
`invalid_argument` naming the `schematic` field; pass a file instead. A
schematic that is not valid UTF-8, does not parse, or is not a
`(kicad_sch ...)` document now returns `malformed_file` with the bounded
parse reason instead of `handler_error`; restore a good copy of the sheet
(for example from version control or a backup), or pass a schematic file,
and retry. Partial success is unchanged: when at least one pin connects
the call is not an error and failed pins stay in `errors`. Successful
responses are unchanged.

### `batch_place_components` all-fail batches are typed refusals (patch release)

When every entry in a `batch_place_components` call was refused and at
least one entry failed for a reason other than an invalid argument — an
unresolvable symbol, a blocked reference check, a refused placement —
the call set `isError` with the per-entry reasons in `errors` and
`failures` but no structured top-level `error`, so observers and
bug-report capture read it as the generic `handler_error` (#1653). It
now returns `error.kind: "plan_blocked"` with
`operation: "batch_place_components"` and `reasons` holding the same
strings as `errors`, plus a `message`. Read `reasons` (or `errors`, or
the per-entry `failures` with their own `kind` fields), correct what the
entry's reason names, and retry. A batch whose every entry is refused as
an invalid argument still returns `error.kind: "invalid_argument"` on
`components`, unchanged. Nothing was written before and nothing is
written now. Partial success is unchanged: when at least one entry
places, the call is not an error and failed entries stay in `errors`.

### Footprint copper with solder mask on the board (minor release)

A footprint whose copper graphics have their solder mask open (`(layers "F.Cu" "F.Mask")`,
or `B.Cu` / `B.Mask`, as `set_footprint_graphics` writes them) could not be put on a
board before: placing it, refreshing it from its library and flipping it on a closed
board refused the whole footprint, because such copper has no single `(layer …)`.

Now:

- `place_component`, `place_component_array`, `add_mounting_hole`, `duplicate_component`
  (which builds the copy from the library), `repair_corrupted_footprints` and
  `update_pcb_from_schematic` (for the footprints it adds) send each such shape with its
  mask, and with its own margin when it has one. KiCad's API carries the mask from KiCad
  10.0.7. On an older KiCad the footprint is placed with that copper but without the mask,
  and `not_carried` says so: "the solder mask openings on N copper graphics require KiCad
  10.0.7 or newer (connected KiCad is …)", or "the solder mask opening on 1 copper graphic
  requires …". A footprint that `update_pcb_from_schematic` added so keeps its library id,
  so a later sync does not restore the mask; on KiCad 10.0.7 or newer,
  `update_footprints_from_library` (or KiCad's Update Footprints from Library) does, as
  the sync's `not_carried` says.
- `place_component` on a closed board writes such copper with its mask and margin; on
  `B.Cu` each shape moves to the other side with its mask, as KiCad's flip does.
- `update_pcb_from_schematic` replaces a footprint with one that has such copper on
  KiCad 10.0.7 or newer. On an older KiCad the replacement is refused as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `update_footprints_from_library` takes such a footprint on KiCad 10.0.7 or newer. A
  changed mask or margin is a `graphics` change, and the update keeps the mask on the side
  the footprint is on. On an older KiCad the footprint is skipped as
  `unsupported_library_footprint`, naming copper with its solder mask open.
- `flip_component` on a closed board flips such copper with its mask and margin, as
  KiCad's flip does. A copper graphic with any other layer list is refused by name.
- `list_board_footprint_graphics` reports `solder_mask: true` on such copper, and
  `solder_mask_margin_mm` when it sets its own margin. KiCad reports the mask from 10.0.7,
  so an older KiCad lists the copper without it. A shape moved off F.Cu or B.Cu keeps
  KiCad's mask flag but opens no mask, and lists neither key.
- A library graphic that repeats its `layer`, `layers` or `solder_mask_margin` clause is
  refused by name by the tools above that read the library and by
  `set_footprint_graphics`, and `flip_component` on a closed board refuses a board
  graphic that repeats its `layer` or `layers`. KiCad never writes a repeat, and its
  parser would read the last clause where these tools read the first.

### `check_board_page_fit` checks the saved board against its drawing sheet (minor release)

Pass `board`, the path to a `.kicad_pcb`, to this read-only `pcb_export` tool.
Save first: `sources` and `source_evidence` describe the saved board and exclude
unsaved editor changes. `get_board_extents` and `set_board_page` keep their
existing behaviour.

`drawing_sheet` identifies the built-in sheet or the worksheet selected by
`pcbnew.page_layout_descr_file` in the sibling `.kicad_pro`. The built-in
sheet has 10 mm margins and a 2 mm band. For a custom sheet the check reads
the setup margins, repeated frame and rectangle marked `rect around the title
block`. See `drawing_area_unavailable` if it cannot establish that geometry.
An absent project selects the built-in sheet. A project path that does not
resolve to a regular file leaves the drawing sheet unknown.

`findings` lists the Edge.Cuts box and individual item boxes that extend past
the inner frame or enter the title block. Touching a boundary is allowed.
`outline_bbox_mm` includes the stroke of board and footprint Edge.Cuts shapes.
`measured_items_bbox_mm` encloses all measured items, including overhangs.
Boxes use `[left, top, right, bottom]` in mm. `plotted_paper_mm` gives the plotted
dimensions, rounded to whole mils. A box can overlap even when the ink does not.
Bézier boxes include the control points and can extend beyond the curve.

- `fits: false` means at least one measured box conflicts, even if other
  measurements are missing.
- `fits: true` requires complete coverage and no conflict.
- `fits: null` means no known conflict, but the check is incomplete. Inspect
  `outline_bbox_mm`, `drawing_area_unavailable`, `skipped_item_count` and
  `unmeasured_item_counts`. Unmeasured items include free text and visible
  footprint fields, footprint tables and board reference points. The check
  uses saved `get_board_extents` boxes and also measures public footprint
  graphics and text boxes on the four user annotation layers that KiCad
  excludes from the footprint box. Visible Reference and Value fields count
  as gaps even on private layers.

For `legacy_page` or `legacy_modules`, resave the project and board in KiCad
10. The check cannot verify a legacy drawing sheet or measure old modules.

For a complete non-fit, `suggestion` tries landscape ISO sizes A5 through A0
whose long and short sides are each at least the current length. It returns
the smallest one on which the combined items box clears the inner frame and
title block by at least 5 mm. `translation_mm` centres that box on the sheet,
rounded to whole millimetres for Move Exactly, positive right and down. The
check uses the rounded move. `suggestion` is `null` when the board fits,
coverage is incomplete or no such move was verified.

### `check_freerouting` gives the JAR `-help` probe 30 seconds (patch release)

`check_freerouting` previously timed out its `-help` JAR check after 10 seconds even
though its MCP bridge startup check already allowed 30 seconds. On slow runners or cold
JVMs, Freerouting startup could exceed 10 seconds and report `available: false` and
`version_checked: false` for a working installation.

The `-help` probe now waits up to 30 seconds before timing out (reporting
`"Java command timed out after 30 seconds"` in `version_output`), matching the MCP bridge
startup budget. The `java -version` check keeps its 10-second timeout. Callers need no
changes.

### `compare_schematic_layout` accepts a redundant variant Value override (patch release)

For `${R1:Value:Lite}`, callers can add or remove a `Lite` override equal to
R1's placed literal Value. This check requires the spelling `Value`, a single
root instance with the matching saved reference and no competing variant on
that instance. Unresolved expressions can still block comparison.

### Project config tools return `invalid_argument` for invalid `project_dir` and refuse broken symlinks (minor release)

`save_project_config`, `load_project_config`, and `add_design_rule` (when `scope` is
not `"user"`, after validating the required `rule` argument) used to return a generic
`handler_error` when `project_dir` was omitted and no default `project_dir` was
configured on the server. They now return `invalid_argument` with `error.field` set
to `"project_dir"`, before reading or writing any project config file.

`save_project_config`, `load_project_config`, `add_design_rule` (when `scope` is not
`"user"`), `get_effective_config`, and `list_design_rules` also now refuse a blank or
whitespace-only `project_dir` (and, on direct handler calls, a non-string or `null`
`project_dir`) with `invalid_argument` on `project_dir` instead of resolving relative
to the server's working directory or falling back to the server default. On
`get_effective_config` and `list_design_rules`, this validation runs before resolving
the per-user config path, so a blank `project_dir` returns `invalid_argument` even
when the per-user path cannot be resolved. When `project_dir` is omitted on
`get_effective_config` and `list_design_rules` with no server default, they still
resolve and read the user configuration and, on success, report `"not_configured"`
for the project half.

A broken symbolic link at the user or project configuration path (`load_user_config`,
`save_user_config`, `load_project_config`, `save_project_config`,
`get_effective_config`, `add_design_rule`, `list_design_rules`) is now refused with
`invalid_configuration` (`unreadable: broken symbolic link (...)`) before writing,
instead of being treated as absent on read or returning a `conflict` on save.

Pass a non-empty `project_dir`, or omit `project_dir` when relying on a configured
server default, and branch on `error.kind == "invalid_argument"` with
`error.field == "project_dir"`. For `invalid_configuration`, repair or move the
config file or broken symbolic link before retrying.

### `connect_pins` sheet-read failures are typed refusals (patch release)

`connect_pins` now classifies its sheet read as `batch_connect_pins`,
`connect_to_net`, `connect_passthrough` and `add_schematic_connection` do
(#1516). A schematic that cannot be found returns `file_not_found` (with
`path` and `absolute_path`) instead of `handler_error`; check the path and
retry. A directory given as the schematic returns `invalid_argument` naming
the `schematic` field instead of `handler_error`; pass a file instead. A
schematic that is not valid UTF-8 or does not parse returns `malformed_file`
with the bounded parse reason instead of `handler_error`. A file that parses
but is not a `(kicad_sch ...)` document also returns `malformed_file` now;
before, it reached pin lookup (a board, for example, returned `stale_target`
with `outcome.source: "saved_file"`). For `malformed_file`, restore a good
copy of the sheet (for example from version control or a backup), or pass a
schematic file, and retry.

Each of these refusals keeps the `outcome` that `handler_error` carried here:
`status: "failed"`, `source: "preflight"`, `completed: 0` and a
`whole_request` retry. Nothing is written. Successful responses are
unchanged.

### Connect tool failures are typed refusals (patch release)

When every pair in a `batch_connect_pins` call failed, the call set
`isError` with the per-pair reasons in `errors` but no structured
`error`, so observers and bug-report capture read it as the generic
`handler_error` (#1459). It now always returns
`error.kind: "plan_blocked"` with `operation: "batch_connect_pins"` and
`reasons` holding the same strings as `errors`, plus a `message`. Read
`reasons` (or `errors`), correct the reference or pin it names, and
retry. Nothing was written before and nothing is written now. Partial
success is unchanged: when at least one pair connects or was already
connected, the call is not an error and failed pairs stay in `errors`.

In `batch_connect_pins`, `connect_to_net`, `connect_passthrough` and
`add_schematic_connection`, a schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`) instead of
`handler_error`; check the path and retry. A directory given as the
schematic now returns `invalid_argument` naming the `schematic` field;
pass a file instead. A schematic that is not valid UTF-8, does not
parse, or is not a `(kicad_sch ...)` document now returns
`malformed_file` with the bounded parse reason instead of
`handler_error`; restore a good copy of the sheet (for example from
version control or a backup), or pass a schematic file, and retry.
Successful responses are unchanged.

### `create_footprint` adds a fabrication reference by default (minor release)

With pads, `create_footprint` now centres one `${REFERENCE}` user text on the
fabrication outline. It follows the outline's layer, with mirrored text on B.Fab.
The Reference field stays on silkscreen. A footprint without pads gets no fabrication
outline or user text.

If you already add a fabrication reference, pass `fab_reference: false` to keep the
previous output. The default text is 1 × 1 mm with a 0.15 mm stroke and may extend
beyond a small outline. To resize it, get its `item_id` from `get_footprint_info`
with `include_graphics: true` and use `set_footprint_graphics` in `replace` mode.

### `create_footprint` takes `pin1_mark` to leave out the pin-1 marks (minor release)

Issue #1189. `create_footprint` takes an optional boolean `pin1_mark`, default `true`.
Calls that omit it, or pass `true`, write what they wrote before. For a footprint with
pads, that is a fabrication outline with its corner nearest pin 1 cut and, when
`silkscreen` is `outline` or `pin1_only` and a position clears the pads, a pin-1 dot on
the silkscreen.

With `pin1_mark: false`, for parts without polarity such as resistors and capacitors,
no dot is drawn and the fabrication outline (F.Fab, or B.Fab for back-only copper) is a
plain `fp_rect`, as in KiCad's stock `C_0805_2012Metric`. The silkscreen outline follows
`silkscreen` as before, and the result reports `pin1_marked: false`.

`pin1_mark: false` with `silkscreen: pin1_only` is refused as `invalid_argument` on
`pin1_mark` before anything is written. Use `silkscreen: none` for no silkscreen
graphics.

### `create_symbol` escapes pin names and numbers (patch release)

A double quote in a pin `name` or `number` could break the library, and a
literal `\n` could be read back as a newline. Pass the intended pin text
as a JSON string. Remove any extra S-expression escaping you added to work
around this.

### New tool `delete_footprint` (minor release)

`delete_footprint` (toolset `library_maintenance`) removes a footprint from its `.pretty`
library, as KiCad's footprint editor does: `library_path` and `footprint_name`, as
`rename_footprint` takes them. The name must match the file name exactly, case included.
It refuses a folder that is not a `.pretty` library (`invalid_argument` on
`library_path`), a library the system will not remove from and, on Windows, a read-only
footprint file, which KiCad does not remove there (`plan_blocked`), a footprint file that
went away after the library was listed (`file_not_found`), and one that changed or went
away after it was read (`conflict`). Only regular `*.kicad_mod` files are footprints, the
extension matched case-sensitively except on Windows, as KiCad lists them. A directory
sync that fails once the file is removed returns `mutation_outcome_uncertain`. The answer
gives the `removed_path` and a `kept_references` note: symbols and placed footprints that
name the footprint keep that library id, which no longer resolves, as after a delete in
KiCad.

`rename_footprint` and `delete_footprint` hold a lock on the library folder for the whole
call, so a call on a library waits while the other works on it; a delete can no longer
remove a rename's new file before the rename has removed the old one. Their arguments and
answers do not change.

### Live `delete_graphics` matches exact IPC graphic type names (patch release)

Live `delete_graphics` skips IPC messages whose declared type only ends in
the expected qualified name. This can change the match and deletion counts
when using a custom IPC peer. KiCad replies and saved-board deletion are
unchanged.

Custom peers should put the exact `kiapi.board.types.<Message>` name in the
last component of each graphic's protobuf `Any` type URL. The URL prefix can
vary, and a bare exact name also works.

### `delete_graphics` types unreadable-board and unnamed-graphic refusals (minor release)

`delete_graphics` returned the generic `handler_error` for these failures, which
stop it before it deletes anything (#1575). When it reads the saved board, with or
without `dry_run`, a board file that cannot be found now returns `file_not_found`
(with `path` and `absolute_path`); check the path and retry. A directory or an
empty path given as the board now returns `invalid_argument` naming the `board`
field; pass the `.kicad_pcb` file instead. A board file that is not valid UTF-8
now returns `malformed_file` (with `path` and the read error); restore a good copy
of the board and retry. Each message starts with "Nothing was deleted".

When KiCad holds the board, a deletion whose filter matches a graphic that KiCad
lists without an identifier now returns `plan_blocked`, worded as Copperpour's own
refusal. No matching graphics are deleted. Delete that graphic in KiCad, or narrow
`layer`, `types` or `uuids` so it no longer matches, and retry. This refusal no
longer carries the `recovery` object of a failed KiCad call (`cause: "unknown"`,
`mutation_outcome: "unknown"`): nothing was applied. A `dry_run` still lists such
a graphic with an empty `uuid`.

Successful responses are unchanged.

### `export_manufacturing_package` refuses a missing board or a file as `output_dir` before exporting (patch release)

When `export_manufacturing_package` exports from the saved board (any package
but a JLCPCB assembly package) and the board file does not exist, it now returns
`file_not_found` with the board path (`error.path`). It returned a reportable
`handler_error`, and with a non-empty `gerber_layers` it first created
`output_dir` and returned an incomplete package. When `output_dir` is a file,
lies under one, or holds a file named `gerbers` where the package's Gerber
folder goes, it now returns `invalid_argument` with `error.field` `output_dir`
instead of `handler_error`. In both cases nothing is exported or written, and
the refusal is not reported as an issue.
`generate_jlcpcb_order_link` builds the same package, so a PCB-only order of a
missing board returns the same `file_not_found`.

An incomplete package still returns `handler_error` with the files it wrote.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `file_not_found`, pass the path of a
saved `.kicad_pcb` file; for `invalid_argument` with `error.field` `output_dir`,
choose another `output_dir` where the `gerbers` folder can be created, or move
the file the message names.

### `export_schematic_pdf` types its expected refusals (patch release)

Issue #1595. `export_schematic_pdf` now returns typed errors for the following
failures, without publishing a PDF, replacing an existing PDF, or capturing a
report. Parent directories created while preparing an export may remain.

- A `schematic` that does not exist or cannot be reached because a regular
  file blocks its path: `file_not_found`, with `path`, `absolute_path`, and
  the operating system's diagnostic in the message. An empty path, a path
  with a NUL byte, or a target such as a directory that is not a regular file
  returns `invalid_argument` on `schematic`. Permission denied when looking up or opening it
  returns `plan_blocked` with `operation: "export_schematic_pdf"`. Check the
  path and the server account's access.
- An `output` without a filename, with a NUL or trailing slash or backslash,
  or naming an existing directory returns `invalid_argument` on `output`.
  The same kind is returned when a file, permissions, a read-only filesystem,
  or a missing output root prevents preparing the staging directory, or
  kicad-cli exits with code 4 because it cannot prepare its output directory.
  Choose a file in a writable directory.
- When starting kicad-cli reports that the executable was not found, the tool
  returns `plan_blocked`. Install KiCad 10 or point the Copperpour `kicad_cli`
  setting to the executable.
- When kicad-cli exits with code 3 because it cannot load the schematic, the
  tool returns `malformed_file` with the input path and CLI diagnostic. Open
  the schematic in KiCad to diagnose the load failure.

Unexpected failures such as other exit codes, timeouts, missing artifacts
after a successful CLI exit and rename failures remain reportable.
Unexpected output preparation failures include the destination and the cause
in the caller's diagnostic.
Successful responses keep their existing fields.

### `export_specctra_dsn` exports custom-shape pads through KiCad's native exporter (patch release)

`export_specctra_dsn` used to refuse any board with a custom-shape pad in every
`native_bridge_mode`, with `error.kind: "handler_error"`, before the native
exporter was asked. Custom pads now pass the shared checks, and only KiCad's
native exporter writes them:

- With `native_bridge_mode: "prefer"` or `"require"`, the export succeeds when
  the KiCad 10 native bridge is available and its DSN passes adoption, as for
  any other board. KiCad writes each custom pad as a polygon. Adoption checks a
  custom pad's pin, net and placement as before, and that its copper is one
  polygon on each of the pad's layers. In the manifest, such a padstack has
  `shape: "custom"` and the anchor's size, and `supported_profile.pad_shapes`
  lists `custom`.
- `native_bridge_mode: "disable"`, and `"prefer"` when it falls back to the
  Rust writer, refuses with `error.kind: "plan_blocked"`
  (`operation: "export_specctra_dsn"`) and names the pad, before writing
  anything. To export such a board, install the native bridge and use
  `"prefer"` or `"require"`; a `"prefer"` refusal also lists why the native
  export was not used.

### `export_specctra_dsn` exports locked vias of any size (patch release)

`export_specctra_dsn`'s Rust writer refused a board with a locked via whose diameter or
drill differs from its net class's via, with "locked via on net '<net>' is
<diameter>:<drill> um, but its effective via rule is <diameter>:<drill> um", so a net
whose locked vias come in two sizes could not be exported with any class setting. It now
writes such a via as fixed wiring on a padstack of its own size, one per diameter and
drill (`copperpour_locked_via_0001`, ...), as KiCad's own Specctra exporter registers a
padstack per via size. The structure's via list, each class's `use_via` and the routing
manifest keep the classes' vias alone, so Freerouting places new vias at their class's
size, and `plan_specctra_ses_import` and `apply_specctra_ses` read its session as before,
since Freerouting leaves fixed vias out of the session. No call changes. A locked via on
a net the DSN does not route is still refused.

When `native_bridge_mode` `"prefer"` or `"require"` adopts KiCad's DSN, nothing changes:
KiCad lists such a via's padstack among the structure's vias, Freerouting writes it to the
session's `library_out`, and the import refuses it as an unknown via padstack. Export such
a board with `"disable"`.

### `export_specctra_dsn` adopts KiCad's DSN for rectangular pads of an odd micrometre size (patch release)

KiCad's native exporter writes a rectangular pad's corners as half its size, so a
side of an odd number of micrometres puts them on a half micrometre, for example
`(rect F.Cu -362.5 -261 362.5 261)` for the stock
`Sensor_Audio:Knowles_LGA-5_3.5x2.65mm`'s 0.725 x 0.522 mm pads. Native adoption
used to refuse such a board with
`native correlation requires integer-micrometre rectangle corners`. It now compares
those corners exactly. When the KiCad 10 native bridge is available and its DSN
passes the remaining adoption checks:

- `native_bridge_mode: "require"` exports the board instead of refusing it as
  `plan_blocked`.
- `"prefer"` uses KiCad's DSN (`method: "kicad10_native_actionplugin"`) instead of
  falling back to the Rust writer (`"kicad_ipc_snapshot"`). A board that also has a
  custom-shape pad, which the Rust writer refuses, now exports.

Otherwise `"prefer"` falls back to the Rust writer as before, and `"disable"` is
unchanged.

### `export_specctra_dsn` builds its boundary from every `Edge.Cuts` shape (minor release)

The Rust writer took its boundary only from the board's own `Edge.Cuts` lines and arcs,
so a board whose outline a footprint draws, such as a card edge connector's tongue, a
board outlined by a rectangle, a circle, a polygon or a curve, or a board with a hole in
it, was refused although KiCad exports it. It now builds the boundary as KiCad does
(`BOARD::GetBoardPolygonOutlines` at KiCad 10.0.8): every `Edge.Cuts` line, arc,
rectangle, circle, polygon and Bézier curve of the board and of its footprints, placed
where KiCad places them, is chained end to end. Curves are flattened within the project's
`max_error`, read from the saved `.kicad_pro` only when a curve is drawn; a
polygon's own arcs are walked at 1 µm, as KiCad walks them, whatever `max_error`
is. A footprint's loop that has a pad outside it, or a footprint that draws more
than one outline, is a hole, as in KiCad, and so is a loop inside the outline. Each
hole is written as a `(keepout "" (polygon signal 0 ...))` ahead of the rule-area
keep-outs, as KiCad's exporter writes it; the strict session import is unchanged and takes
a session for such a board. The manifest's `supported_profile.outline` now reads "one
closed loop of Edge.Cuts shapes, with curves flattened within board max_error, and the
loops inside it as keep-outs".

A board that was accepted can now export a different DSN, and what to do about it:

- The footprints' `Edge.Cuts` shapes are now read, where they were passed over, and
  chained with the board's own. A footprint's closed loop inside the outline, which was
  ignored, is now a keep-out, whether a pad lies outside it (KiCad's cut-out) or not, and
  a footprint's loop with no pad outside it round the board's own outline is now the
  outline, the board's loop a keep-out. Check that each loop is meant; take a loop off
  `Edge.Cuts` to leave it out.
- Ends 0.01 mm or less apart now join where they were refused. A chain closes on a gap of
  up to and including 0.01 mm, and two shapes link across a gap strictly under it. A
  coordinate that sat on a half micrometre can round to the next micrometre. Nothing to
  do; a board that exported chains the same.
- Which curve vertices are written can differ from KiCad's. Every vertex stays within
  `max_error` of the curve, as before for arcs. Nothing to do.

A board that was exported can now be refused, and what to do about it. Each is a board
whose own `Edge.Cuts` are lines and arcs that close in one loop: any other was refused
before, whatever its footprints draw.

- An outline of the board's own lines and arcs that crosses itself, such as a bow tie of
  four lines, or touches itself away from a vertex, was exported as drawn and is now
  `plan_blocked`: KiCad writes the bounding box for the bow tie. Redraw the outline.
- A footprint's `Edge.Cuts` shapes that do not close, beside a closed board, are now an
  open outline and are refused, where they were ignored. Close them, or take them off
  `Edge.Cuts`: KiCad would draw the board's bounding box for this board.
- A footprint's closed `Edge.Cuts` loop that crosses or touches the board's outline or
  another loop, its own footprint's included, or that holds the footprint's pads and lies
  clear outside the outline, a second outline, was ignored and is now `plan_blocked`. Set
  `native_bridge_mode` to `prefer` or `require` to have KiCad's own exporter write the
  board.
- Every other refusal of this note that a footprint's shapes meet, as they were passed
  over: a footprint's loop that crosses or touches itself, has fewer than three distinct
  points or no area, or has a curve beyond the writer's limits is `plan_blocked`, as is
  a cut-out round the board's whole outline, which leaves no outline; a footprint's loop
  through a vertex twice or with an edge under the DSN's micrometre is `plan_blocked`.
  Fix the footprint. For the last two cases, you can instead set `native_bridge_mode`
  to `prefer` or `require`.
- A footprint that draws `Edge.Cuts` and is placed by `(transform ...)`, which KiCad
  10.0.8 does not write, had its shapes ignored and is now `plan_blocked`, as nothing at
  10.0.8 shows how such a placement turns them. Place the footprint by `(at ...)`, or take
  its shapes off `Edge.Cuts`.
- A footprint's closed `Edge.Cuts` loop with a pad the writer cannot place against it (a
  trapezoid or another shape it does not draw, or a padstack that is not `normal`), and no
  pad outside it, is now `plan_blocked`. A copper pad of these kinds was refused before as
  well; a pad on no copper layer, or the shape of a non-plated hole's pad, was not
  checked, and the loop was ignored.
  Native export cannot bypass shared copper pad checks. If those checks pass and
  the outline diagnostic calls for native export, try `prefer` or `require`.

How to recover from `plan_blocked` depends on what KiCad writes for the board.

- Where KiCad writes only the bounding box of the `Edge.Cuts` shapes in place of the
  board, fix the geometry: an outline that is open (as it was) or crosses or
  touches itself, a loop of fewer than three points or of no area. The native exporter
  (`native_bridge_mode` `prefer` or `require`) would write that box, not the board, so fix
  the outline. A footprint that draws `Edge.Cuts` with a `(transform ...)` placement,
  which KiCad 10.0.8 does not write, or a rectangle in a footprint turned off the right
  angles, which KiCad never saves, also needs correction.
- If the board passes the shared checks and the Rust outline diagnostic calls for
  native export, set `native_bridge_mode` to `prefer` or `require`. Examples include
  more than one outline
  (KiCad writes a boundary path for each; the writer's boundary holds one), a loop that
  crosses or touches another (KiCad cuts them with polygon boolean operations the writer
  lacks), an outline through one vertex twice, an edge shorter than the DSN's micrometre,
  and a footprint's closed loop with a pad it cannot place against the loop (a trapezoid
  or another shape it does not draw, or a padstack that is not `normal`).

Outline refusals that were `handler_error` now return `plan_blocked`. Use the
diagnostic to distinguish the two cases above.
A line of no length in a chain was refused and is now dropped, as KiCad drops it.
`native_bridge_mode` is unchanged: only the Rust writer reads the outline.

### `export_specctra_dsn` identifies blocked exports before writing (minor release)

For unsupported boards, custom rules the router cannot carry, incomplete routing
settings and Rust writer limits, match `plan_blocked` with `operation` set to
`export_specctra_dsn`. Read `error.reasons` instead of `handler_error`'s
`error.reason`. The message includes the cause and what to do next. If `prefer`
falls back to Rust, the diagnostic includes the native bridge's answer too.

Check the reason before switching exporters. Fix an open or self-crossing
`Edge.Cuts` outline. Use the KiCad 10 native bridge for a native-only feature
such as a custom pad. Neither exporter bypasses the shared board and rule checks.
Fix any custom rule parse errors before routing in KiCad.

- A missing board gives `file_not_found`. Save it and open that board in KiCad.
  An empty `manifest_output_path` gives `invalid_argument`; omit it to use the
  default beside the DSN.
- Non-UTF-8 custom rules or an invalid project setting read by the Rust writer
  give `malformed_file`. Correct the named file and save it before retrying.
- During board discovery or the check after native export, follow `recovery`
  when supplied. If `plan_blocked` identifies a busy or starting editor, wait for
  KiCad. If several editors might hold the board, resolve the target first.
  A board change during routing rule capture gives `conflict`, as does a change
  during native export. Retry from a stable revision.

These refusals create neither output. Unexpected failures still trigger issue
capture when enabled. The supported routing profile and output formats are unchanged.

### `field_placements` sets a field's text size, justification, bold and italic (minor release)

Each `field_placements` entry of `edit_schematic_component` and
`batch_edit_schematic_components` now also takes `size` (text height in mm, also the
width unless `width` is given), `width`, `justify` (`{"horizontal": "left" | "center" |
"right", "vertical": "top" | "center" | "bottom"}`), `bold` and `italic`. Each is
optional and left as the file has it when omitted. They are written into the field's
`(effects …)` in KiCad 10's order and layout; everything else the block holds is kept
(#919). A size is rounded to KiCad's 0.0001 mm, and `justify` is stored relative to the
symbol as KiCad stores it. A value of the wrong type, a size outside the 0.001 to 250 mm
KiCad allows, or an unknown justification is refused as `invalid_argument` for that field
and nothing of it is written.

The readback's `field_placements` entries now also report `size`, `width`, `justify`,
`bold` and `italic`, and the requested values are checked after the write like the
position.

### `find_tools` returns input schemas with `include_schema` (minor release)

`find_tools` accepts an optional `include_schema` boolean (default `false`).
When it is `true`, each match also carries `input_schema`: the tool's input
schema as `tools/list` advertises it, for every match whether or not its
toolset is loaded. A client that cannot refresh `tools/list` can then learn a
tool's arguments before running it through `call_tool`. A search without the
argument returns the same matches as before.

### `flip_component` refuses to land a pad on another net's copper (minor release)

KiCad gives a via or track the net of a pad that lands on it when it flips a footprint,
as it does when it moves one, and reports nothing
([#261](https://github.com/Copperpour/Copperpour/issues/261)). On a live board,
`flip_component` now runs the copper check that `set_component_placements`,
`move_component`, `rotate_component` and `align_components` run. Before the flip it
mirrors each pad's outline top to bottom about the footprint's anchor, as KiCad's flip
does, and tests it on the layer the flip moves it to (F.Cu and B.Cu swap, `In<k>.Cu` goes
to `In<N-1-k>.Cu`) against the vias, tracks and arcs of other nets. If a pad would overlap
one, the flip is refused as `plan_blocked` and nothing is flipped. As for the other tools,
only overlap counts; clearance, zones and the pads of other footprints are not checked. A
check that cannot complete also refuses the flip as `plan_blocked`, whatever
`allow_copper_conflicts` says. A footprint already on the requested side does not move,
and its check tests no pads.

Right after a native flip, KiCad answers a pad's outline as it was before the flip, and,
for a pad with copper on one side only, its padstack presence too. When the check sees
that on a footprint it is about to flip again, presence that contradicts a pad's layers or
an outline that misses a pad centred on its copper, it cannot complete: the flip is
refused as `plan_blocked` naming that cause, until the board is saved and reopened in
KiCad. A pad with copper on every layer gives no such sign when its stale outline still
covers it (it moved less than half its size, close to the anchor's line) or when its
copper is drawn off its centre; a second flip of it before then is tested where it is
rather than where it lands. The check runs before the native flip, so on a KiCad older
than 10.0.6 a refusal of the check comes before the `unsupported_capability` error.

It takes the same two optional booleans, both default `false`:

- `allow_copper_conflicts: true` flips anyway despite conflicts and still returns them,
  with a `warning`.
- `dry_run: true` flips nothing and returns the check, `dry_run: true`, `source`, and
  `count` and `placements`, the footprint's `reference` with its `current` and `target`
  pose (`x`, `y`, `rotation`, and here `layer`).

The success response and the conflict refusal now carry `copper_check`, in the same form
as the other tools. With no live KiCad holding the board, the file is flipped as before
and `copper_check.status` is `not_run`; a dry run there writes nothing and returns `dry_run`,
`reference`, `layer`, `changed`, `source`, `fallback_reason` and `copper_check`.

`duplicate_component` and `place_component_array` are unchanged: the pads they add carry
no net, and KiCad 10.0.9 leaves the net of copper under such a pad as it was.

### Typed placement and the library refresh carry custom pad stacks (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array`, `duplicate_component` and `repair_corrupted_footprints` now
carry a library pad's `(padstack (mode custom) …)`: each named copper layer's shape,
size, offset, trapezoid delta, rounding and chamfer.
Placement used to refuse such a footprint as `malformed_file`, and the refresh and the
sync's replacement with `pad stack mode 'custom' is not supported by typed library
refresh`. The refresh now plans it, and a changed layer plans `pads`.

A layer's `(zone_connect -1)`, which KiCad writes on most layers of a custom pad stack, is
an inherited connection and is no longer refused, in either pad stack mode.

A layer the library leaves out gets the pad's own copper, as KiCad reads it. A front-side
placement sends every copper layer, as KiCad keeps the library's for a footprint it
places. A back-side placement and the refresh send only the board's copper layers, as
KiCad writes them when it saves the board, and the refresh compares only those. On a
footprint flipped to the back, each layer's copper moves to its flipped layer (on 4
copper layers, In1.Cu to In2.Cu), and the pad gets no clearance, an inherited zone
connection and the pad stack's default spoke angle for its new front shape, as for a
front/inner/back pad stack. KiCad's own flip, in its Update Footprints from Library and
its DRC library check, folds the layers a board lacks onto In1.Cu in no set order, so for
a library whose In2.Cu differs from those layers KiCad's check can report a back-side
footprint as different from the library.

A layer may also be custom-shaped, in either pad stack mode, and a custom pad may have a
pad stack: placement and the refresh carry each layer's `(options (anchor …))` and
`(primitives …)`, and the refresh compares and verifies them. A custom-shaped layer is
refused, naming the pad and the layer, for what a custom pad's own shape is refused for,
such as a `gr_curve` primitive or, now for both, a primitive outside KiCad's coordinate
range. On a footprint on the back, the refresh and the sync's
replacement now mirror each custom primitive, of a custom pad as of a custom-shaped layer,
as KiCad's flip does; they used to send a back-side custom pad's primitives unmirrored.
The refresh no longer compares a primitive's layer, which KiCad's flip moves to B.Cu and
its library check ignores.

Still refused by the refresh, with the reason named, and by placement, naming the pad: a
layer's own `clearance`, `thermal_gap`, `thermal_bridge_width` or any other
`zone_connect`. A refresh plan revision from an earlier version is refused as stale: rerun
the dry run to obtain a new one.

### `set_footprint_graphics` explains blocked file access (patch release)

If permissions or a Windows sharing violation prevent inspection of the footprint,
`set_footprint_graphics` now returns `file_not_found` instead of `handler_error`.
Check the message before creating a file. Failed inspection does not prove absence.

If those errors, a read-only filesystem, a full disk or a quota prevent replacement,
the tool returns `plan_blocked` instead of `handler_error`. The footprint was not
replaced. Follow the diagnostic and retry. For `mutation_outcome_uncertain`, inspect
the saved footprint first to avoid repeating an edit.

### Footprint graphics: copper with solder mask is read, selected and written (minor release)

KiCad writes a copper graphic whose "Solder mask" is on as `(layers "F.Cu" "F.Mask")` (or
`B.Cu` / `B.Mask`), with `(solder_mask_margin …)` for a local margin. Before,
`get_footprint_info` with `include_graphics` refused the whole footprint ("graphic layer
is missing"), `set_footprint_graphics` refused such a graphic by `item_id`, a `layer:
"F.Cu"` selector skipped it while reporting success, and no new shape could open the mask.

Now:

- `get_footprint_info` lists it on its copper layer with `solder_mask: true`, plus
  `solder_mask_margin_mm` when the graphic sets its own margin. Other graphics have
  neither key.
- `set_footprint_graphics`: `selector.layer: "F.Cu"` and `selector.item_id` find it, and
  `delete` removes it. An `F.Mask` selector does not select it.
- A shape (not a text) on `F.Cu` or `B.Cu` takes `solder_mask` (default `false`) and, with
  `solder_mask: true`, `solder_mask_margin_mm`: a length, rounded to the nanometre and within
  the about 2147 mm KiCad keeps, or `inherited` for no margin of the shape's own. They are
  written as KiCad writes them: `(layers "F.Cu" "F.Mask")`, then `(solder_mask_margin …)`.
  On any other layer `solder_mask: true` is `invalid_argument`; so is a margin without
  `solder_mask: true`, a margin out of range, and either key on a text.
- A `replace` that selects copper whose mask is open takes shapes only (a text takes
  no `solder_mask`), each with `solder_mask`: `true` keeps an opening over it, `false`
  closes it. Without it the call is `invalid_argument` and nothing is written. When that
  copper has its own margin, each replacement with `solder_mask: true` also needs
  `solder_mask_margin_mm` (the same value keeps it, `inherited` drops it), or the call is
  `invalid_argument`. Replacing other copper needs neither key.
- `get_footprint_info` lists a graphic's own margin as KiCad reads it: rounded to the
  nanometre and clamped to about ±2147 mm. A margin that is not a number is refused, by
  the inspection and by a selector that reaches the graphic.
- Any other layer list, such as `(layers "F.Cu" "B.Mask")`, is refused by name, and so is
  a graphic with both `(layer …)` and `(layers …)`. KiCad never writes either. Such a
  graphic refuses the inspection, and every `set_footprint_graphics` call on its footprint,
  whatever the selector, until it is fixed in KiCad (open and save the footprint).
- The masked syntax is written whatever the footprint's `(version …)`. KiCad 10 reads it in
  any version; KiCad releases older than the 20241010 format refuse it.

### `create_footprint` and `edit_footprint_pad` chamfer pad corners (minor release)

Issue #107. A `create_footprint` pad and an `edit_footprint_pad` call take two optional
fields: `chamfer_ratio`, the chamfer size as a fraction of the pad's smaller side (0
through 0.5, as KiCad's `chamfer_ratio`), and `chamfered_corners`, a list of
`top_left`, `top_right`, `bottom_left` and `bottom_right` in the pad's unrotated axes.
Calls that leave both out write what they wrote before.

The pad is written as KiCad writes a chamfered pad: a `roundrect` with
`roundrect_rratio`, `chamfer_ratio` and `(chamfer …)`, the corners in KiCad's order. A
`rect` becomes a roundrect with `roundrect_rratio 0`, which is KiCad's "Chamfered
rectangle". Omit `roundrect_rratio` when specifying a `rect` with chamfers. A roundrect
keeps its rounding ratio, or gets KiCad's default 0.25 when it has none.
When editing a chamfer, pass `roundrect_rratio` to replace invalid or duplicate saved
rounding. The edit refuses before writing if it cannot keep the saved rounding.
`create_footprint` needs both fields together. `edit_footprint_pad` needs both for a pad
that is not chamfered yet, and can keep the omitted value from the saved pad if it is
valid. If KiCad saved an empty `(chamfer)` list, supply a nonempty `chamfered_corners`
list to set the ratio. The edit reports `chamfer_ratio` and `chamfered_corners` with
their previous and current values, and `shape` as written. As before, setting `shape`
without either chamfer field removes the pad's base chamfer.

A chamfer on a pad that is not `rect` or `roundrect`, or only one of the two fields on
a pad that is not chamfered yet, is refused as `invalid_argument` naming the field, and
nothing is written.

`get_footprint_info` with `include_pads` adds `chamfer_ratio` and `chamfered_corners` to
the chamfered pad itself, including on pads with no copper. These fields describe the
pad's base shape. The chamfer arguments and these readback fields do not edit or inspect
per-layer padstack overrides.

### `update_footprints_from_library` ignores the inherited pad lock flag on library refresh (patch release)

In KiCad 10, a pad inside a locked footprint inherits its parent footprint's lock state,
so KiCad's IPC `GetItems` response reports `LS_LOCKED` on every pad of a locked footprint
even though the saved `.kicad_pcb` locks only the footprint itself. Before,
`update_footprints_from_library` normalized child lock flags only on `BoardGraphicShape`
and `ReferencePoint`, so refreshing any locked footprint planned a spurious `pads` change
and failed post-commit readback with `mutation_outcome_uncertain`.

Now `update_footprints_from_library` also normalizes the inherited child lock flag on
`Pad` when comparing library definitions and verifying readback.
`FootprintInstance.locked` is still preserved across the refresh and verified in
post-commit readback.

The `plan_revision` tag advances from `v4` to `v5`, so any `plan_revision` from an
earlier build is rejected as `stale_plan_revision` (`status: "conflict"`). Re-run a dry
run to obtain a fresh `plan_revision`.

Validation note: inherited `Pad.locked = LS_LOCKED` on locked footprints and clean apply
+ convergence + DRC parity were observed on KiCad 10.0.8 (Linux). KiCad 10.0.9 and Windows
remain unobserved.

### `update_footprints_from_library` skips a footprint it can't build and refreshes the rest (minor release)

Before, a dry run or apply returned `status: "conflict"` with no changes planned when any
one selected footprint got `footprint_library_resolution_failed`,
`footprint_library_read_failed`, `unsupported_library_footprint` or `invalid_library_id`,
or owned a group (`footprint_children_not_carried`).

Now each such footprint is skipped whole and the others are planned and applied, as
KiCad's Update Footprints from Library does and as `update_pcb_from_schematic` skips
parts. The response lists the skipped footprints in `skipped_footprints` (`code`,
`message`, `reference`) and counts them in `coverage.skipped_footprint`; `status` is
`ready`, or `noop` when nothing else changes. A footprint named in `references` is skipped
the same way.

Still a whole-run conflict in `diagnostics`: a reference that is missing or duplicated, a
named footprint without a library link, a footprint whose groups can't be read from the
live board, and `footprint_update_conflict` (an update the board cannot take as built,
such as one that would drop a connected pad the library no longer has, or a library item
on a copper layer the board does not have). A footprint that owns a group is found once
the rest of the plan is ready, so it is listed among the skips only then.

A skipped footprint is part of the plan revision, so an apply whose skips differ from its
dry run's returns `stale_plan_revision`. An apply that skipped footprints reports
`outcome.status` `partial` (the skips count as failed), and one that skipped all it would
have refreshed reports `failed`, as `update_pcb_from_schematic` reports its skipped parts;
a dry run's outcome stays `complete`. An apply whose commit KiCad refuses or whose outcome is
uncertain lists the skips in `skipped_footprints` too, and counts them as requested and not
completed. Its `coverage` holds the plan's counts. A refused commit applies none and its
`coverage.conflicts` counts the refusal; in an uncertain reply `coverage.changed.applied`
counts the footprints the readback verified, as `outcome.completed` does (zero when none
did). A refusal before the board was planned (`preflight_conflict`) carries
`coverage.skipped_footprint` and an empty `skipped_footprints`. Callers that
treated `conflict` as "a footprint can't be refreshed" should read `skipped_footprints`
instead.

### Freerouting discovery compares JARs across installations (patch release)

Without `jar_path`, `check_freerouting` and `route_specctra_dsn` now search
all `KICAD<N>_3RD_PARTY` directories and KiCad `major.minor` plugin folders,
including nightlies such as `10.99`. On macOS they also search
`/Applications/freerouting.app/Contents/app`.

Discovery compares file-name versions across all locations. For the macOS
app's `freerouting-executable.jar`, it reads the version from `freerouting.cfg`
when available. The highest version wins, starting with 2.3.0, which
introduced the stdio MCP server. If none qualifies,
an unversioned JAR takes priority over an older release. Discovery does not
probe each candidate. Use `check_freerouting` to check the selected JAR or
pass `jar_path` to pin one.

### New tool `get_3d_model_info` and `rotate` sign clarification (minor release)

Added read-only tool `get_3d_model_info` to the `model_3d` toolset (permitted through
`call_tool` without write permission). It parses an ISO-10303-21 STEP (`.step`/`.stp`)
file offline, converts source length units to millimetres, traverses assembly graphs, and
reports topology counts and bounding boxes in three coordinate frames:

- `model_bounds_mm`: raw model axes in millimetres after assembly transforms.
- `footprint_3d_bounds_mm`: KiCad footprint 3D frame (X right, Y up, Z above PCB) after
  applying optional `offset`, `scale`, and `rotate` in KiCad's verified order
  `translate(offset) * rotate_z(-rotate.z) * rotate_y(-rotate.y) * rotate_x(-rotate.x) *
  scale`.
- `footprint_2d_bounds_mm`: KiCad footprint-local 2D frame (X right, Y down), derived via
  `y_2d = -y_3d`.

Each bounds object contains `min`, `max`, `size`, and `center`. Curves and surfaces that
cannot be bounded analytically set `exact: false` and list specific entries in
`approximation_reasons`.

Parameter schemas for `set_footprint_models` (`rotate`), `create_footprint`
(`model.rotate`), and `set_placed_footprint_models` (`model.rotation_degrees`) now
clarify that values are stored in the `.kicad_mod` / API sign convention, opposite to the
sign shown and edited in KiCad's 3D model dialog. No parameter names, types, or runtime
behavior changed for those tools.

### `get_installation_info` inspects installed guidance on each call (patch release)

When the server carries the guidance probe (`guidance.probe_status` is `"ok"`),
`get_installation_info` now inspects the installed skills, agents and hooks
again on every call, so a change made while the server runs, such as
`copperpour init`, shows in the same session. Its `guidance.<client>` entries
always carry per-file `files` and `hooks` detail, and `checked` is always
`"now"`; `"earlier"` is no longer returned. The `initialize` notice, the
`guidance_notice` a session keeps attaching after its first non-`get_guidance`
tool call, and the record that keeps later starts quiet are unchanged, so a
session still carries its startup notice after such a fix; read `guidance` for
the current state. Callers that read `checked: "earlier"` as "no per-file
detail" can drop that case.

### Hiding a schematic field with an inline position (patch release)

`edit_schematic_component` and `batch_edit_schematic_components` now insert
`(hide yes)` on its own line even when `(at …)` shares the property's line.
Keep using `hide: true` in `field_placements`. If another token followed the
position on that line, showing the field again leaves a line break before
that token.

### `import_svg_logo` keeps compound-path holes and refuses fills it cannot keep (patch release)

`import_svg_logo` used to write every contour of an SVG path as its own solid
polygon, so letter counters and cutouts came out filled. It now paints each
path by its `fill-rule` (`nonzero` by default, or `evenodd`), on both the saved
file and live KiCad. Separate paths never cut into each other.

- A `nonzero` path whose contours all wind the same way paints their union, so
  its contours are written as before, one polygon each.
- Otherwise contours nest: a contour that ends the fill is a hole, and a
  contour inside a hole is painted again. Each painted region becomes one
  polygon, its holes joined to its outline by zero-width cuts, the way KiCad's
  own graphics import writes them. `polygon_count` counts these polygons, so a
  square with a hole is now one polygon, not two.

Contours that enclose no area (a line, for example) paint nothing and are no
longer written; an SVG with nothing else is refused as having no fillable
paths, with a message that now says only paths enclosing an area are imported.

These paths are now refused with `invalid_argument` on `svg`, naming the path,
before anything is written to the file or sent to KiCad: a path with a contour
that crosses itself or has touching lobes that do not form an outline and an
opposite-winding hole, and,
outside the same-winding `nonzero` case, a path whose contours cross, overlap
along touching edges, or coincide. Union such a path
in the SVG editor (Path > Union in Inkscape, Pathfinder > Unite in
Illustrator), which removes the overlaps and keeps the holes, and import again.

### `import_svg_logo` creates one board polygon per SVG polygon over live IPC (patch release)

Over live KiCad IPC, `import_svg_logo` previously packed every flattened SVG polygon into
a single `BoardGraphicShape` `PolySet`. KiCad's `PCB_SHAPE` only keeps the first outline
of a `PolySet` (observed on KiCad 10.0.8), so multi-polygon SVGs silently dropped every
polygon after the first while still reporting the full `polygon_count`.

`import_svg_logo` now sends one `BoardGraphicShape` per polygon in a single
`CreateItems` batch inside one KiCad commit, matching the file fallback's one
`gr_poly` per polygon. All parsed polygons are created on the live board, and if
KiCad rejects or omits any item in the batch, the whole commit is dropped: the
call fails with `handler_error` reporting how many items KiCad's reply created,
no polygon from that call stays on the live board, and the saved board file is
not modified. Callers can remove single-polygon SVG splitting workarounds.

### `import_svg_logo` types SVG and saved-board read refusals (patch release)

`import_svg_logo` returned a generic `handler_error`, captured as an issue
report when issue reporting was on, when its `svg` file could not be read or
did not parse as SVG, and, when it edits the saved board file, when that board
was missing, a directory or not UTF-8 (#1573). These are now typed refusals,
and nothing is written:

- An SVG file that cannot be read, for example because it does not exist,
  returns `file_not_found` with the path (`error.path`, `error.absolute_path`)
  and the operating system's reason in the message; check the path and retry.
- An SVG file that is not UTF-8 text or does not parse as SVG returns
  `invalid_argument` on `svg` with the decoding or parsing error; pass a plain
  SVG file and retry. These SVG refusals come before KiCad is contacted.
- On the saved-file path, a missing board returns `file_not_found` with its
  path, a directory given as the board returns `invalid_argument` on `board`,
  and a board that is not UTF-8 returns `malformed_file`; pass the `.kicad_pcb`
  file and retry.

Successful responses and the other refusals are unchanged.

### KiCad 10.99 boards: footprint zones, points and placements read where KiCad puts them (patch release)

From board version 20260616, KiCad 10.99 writes the outline of a zone a
footprint owns, and a footprint's `(point …)`, in the footprint's frame;
KiCad 10 wrote them in board coordinates. Three readers still read them, or
the footprint's `(at …)`, the KiCad 10 way:

- `get_board_extents` measured those points and zone outlines near the board
  origin, so the extents of a 10.99 board grew to take them in;
- `plan_zone_stitching` lost every pad of a footprint placed by
  `(transform …)`, and a footprint rule area kept vias out of the wrong place;
- `replace_board_outline` did not see the Edge.Cuts of a footprint placed by
  `(transform …)`, in a saved board or in the board text a KiCad 10.99 editor
  sends, so it refused a contour such a footprint closes as open.

They now read both versions. A footprint placement they cannot follow (a
`(transform …)` with a `(scale …)` other than `1 1`, a `(flip …)`, or a
position beyond the board's range) is no longer passed over in silence:

- `replace_board_outline` refuses with `plan_blocked`, naming the footprint
  and the reason, when such a footprint owns Edge.Cuts shapes, instead of
  checking contours without them;
- `plan_zone_stitching` counts the footprint's pads, Edge.Cuts and copper
  shapes it skips (`pad`, `board edge`, `copper shape`) and, on a KiCad 10.99
  board, the footprint rule areas (`footprint rule area`), so coverage is
  `partial`; the fills of the footprint's zones, in board coordinates, are
  still read.

KiCad 10 boards read as before. KiCad 10.99 writes a non-unit `(scale …)` for a
footprint scaled in the editor, so a scaled footprint that owns Edge.Cuts causes
`replace_board_outline` to refuse with `plan_blocked` and causes `plan_zone_stitching`
to report `partial` coverage while skipping its pads, shapes, and rule areas; reset the
footprint's scale to `1` in KiCad to clear the refusal or restore full coverage.

### Library tools name a non-UTF-8 library or table as `malformed_file` (patch release)

Seven library tools read a file they then edit or append to, and a file
holding non-UTF-8 bytes escaped as a generic `handler_error` from some of
them (#1452). Each now returns `malformed_file` (`error.path`,
`error.reason`) before any write, leaving the file on disk untouched,
and is no longer captured as an issue report. Successful responses are
unchanged.

- `delete_symbol`: a `.kicad_sym` library holding non-UTF-8 bytes now
  returns `malformed_file`, matching `rename_symbol` on the same
  library. A missing library still returns `file_not_found`, and a
  library that does not parse or is not a `(kicad_symbol_lib ...)` file
  still returns `malformed_file`, as before.
- `create_symbol`: a `library_path` that exists but holds non-UTF-8
  bytes, or does not parse, now returns `malformed_file` instead of
  `handler_error`. An absent `library_path` still creates a new
  library, and a name the library already defines still returns
  `invalid_argument`.
- `create_footprint`: with `replace_existing`, an existing output
  holding non-UTF-8 bytes now returns `malformed_file` and is not
  replaced. Without `replace_existing`, an existing output still
  returns `conflict`, and an absent output is still created.
- `register_footprint_library`, `register_symbol_library`,
  `unregister_footprint_library` and `unregister_symbol_library`: a
  library table holding non-UTF-8 bytes now returns `malformed_file`
  naming the table, instead of `handler_error`. An absent table keeps
  its meaning — registration creates it, unregistration reports the
  nickname `unchanged` — and a table whose contents do not parse, hold
  more than one entry with the requested nickname, or carry a root that
  is neither the expected table kind nor the other table kind (which is
  repaired instead) still returns `invalid_argument`. The one
  absent-table edge that changes: when Copperpour's own lock directory
  cannot be prepared, the optional read refuses as `conflict` naming
  it — the behavior every lock-reading tool has shared since #1395 —
  instead of reporting the table absent; fix the lock directory or
  `COPPERPOUR_STATE_DIR` and retry.

Callers should branch on `error.kind`: for `malformed_file`, restore a
good copy of the library or table (for example from version control or
a backup), or find and re-encode the invalid bytes as UTF-8, and retry.
Do not resave a non-UTF-8 file in KiCad without checking the diff:
KiCad 10.0.8 loads it and silently drops the text holding the invalid
byte. Denied document reads and Windows sharing violations return
`file_not_found`; check access before retrying.

### Releases add Linux aarch64 builds (minor release)

Releases now carry a Linux aarch64 server, built by `release.yml` on GitHub's
arm64 runners: the archive
`copperpour-v<version>-aarch64-unknown-linux-gnu.tar.gz`, the KiCad PCM package
`copperpour-pcm-v<version>-linux-aarch64.zip` and the Claude Desktop extension
`copperpour-v<version>-linux-aarch64.mcpb`. Every existing asset keeps its
name; the only content change to an existing asset is the merged package's
launcher message below.

The all-platforms PCM package `copperpour-pcm-v<version>.zip` still carries
Windows, macOS and Linux x86_64 only, because a fourth server would push it
past the download cap. On an aarch64 machine its `bin/copperpour` launcher
still exits with status 126, and its message now names the Linux aarch64 zip.
On 64-bit Arm Linux, install that zip with **Install from File**. It puts the
server at the documented `bin/copperpour` path. Neither PCM nor MCPB has a CPU
field, so both new packages declare `linux`: choose them by file name.

`packaging/build-pcm.sh` and `packaging/build-mcpb.py` accept
`--platform linux-aarch64`. `packaging/merge-pcm.py` refuses the aarch64 zip as
a second Linux package, so name the three zips it merges.

### `list_drc_exclusions` (minor release)

A new `verification` tool reads a board's DRC exclusions
([#33](https://github.com/Copperpour/Copperpour/issues/33)):
`list_drc_exclusions(board)`. It reads the exclusions stored under
`board.design_settings.drc_exclusions` in the saved `.kicad_pro` beside the board, then runs
kicad-cli DRC on the saved board with `--severity-exclusions`, which reports only the
excluded findings.

The response gives `count` and `exclusions`. Each exclusion has:

- `exclusion`: KiCad's key, verbatim;
- `comment`: the stored comment, null for a key an older KiCad stored without one;
- `finding_indexes`: the positions in `excluded_findings` of the findings it can be;
- `matches_current_finding`, which is:
  - false when this DRC excluded no finding the key can be. The finding may be gone, its
    check may not have run (an ignored check, listed in `ignored_checks`, or schematic
    parity without a schematic), or KiCad may have stopped recording that check at its
    per-check limit first.
  - true when that is provable.
  - null when KiCad's report does not show which key, or which custom rule of severity
    `exclusion` in the board's `.kicad_dru`, excluded a finding.

It also gives `excluded_findings` (each with its `comment`), `ignored_checks`, `sources` and
`source_evidence`.

These are refused, and no result is given:

- a board without a `.kicad_pro`: `file_not_found`, and no DRC runs;
- a `.kicad_pro` that is not JSON or holds an exclusion KiCad does not write:
  `malformed_file`, and no DRC runs;
- a project or `.kicad_dru` that changes while DRC runs: `conflict`.

KiCad 10 has no supported way to add or remove an exclusion outside its DRC dialog, so
this tool does not change exclusions. It runs kicad-cli DRC, as `run_drc` does, so
`call_tool` runs it only with `call_tool_allow_writes`. No existing tool's arguments or
responses change.
`verification` rises from 18 to 19 tools.

### `list_schematic_components` refuses unreadable sheets by kind (patch release)

`list_schematic_components` returned the generic `handler_error` when it could
not find or parse the sheet (#1419). A schematic that cannot be found now
returns `file_not_found` (with `path` and `absolute_path`); check the path and
retry. A directory given as the schematic now returns `invalid_argument`
naming the `schematic` field; pass a file instead. A schematic that is not
valid UTF-8 or does not parse now returns `malformed_file` with the reason;
restore a good copy of the sheet and retry. A parseable file that is not a
`(kicad_sch ...)` document, such as a board, also returns `malformed_file`;
before, it was listed as a sheet with no components. When Copperpour's
document lock directory cannot be prepared, the call now returns `conflict`
naming that directory, as `list_schematic_wires` and the component placers
do; fix the directory or `COPPERPOUR_STATE_DIR` and retry. Denied sheet reads
and Windows sharing violations return `file_not_found`; check access before
retrying. Responses for valid schematics are unchanged.

### Typed unserved-editor and teardrop unready refusals (minor release)

Issue #1567. When KiCad answers board discovery (`GetOpenDocuments`) without serving a
PCB editor (`AS_UNHANDLED` — for example, only the project manager or schematic editor
is running) or without implementing board discovery (`AS_UNIMPLEMENTED`), the live
board tools below now return `editor_unavailable` (`error.editor: "pcb"`) with
`recovery.mutation_outcome: "none"` and `recovery.retry_safe: false`, without capturing
an issue report. Previously, these tools returned `handler_error`.

- `pcb_components`: `get_component_list`, `find_component`,
  `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`,
  `duplicate_component`, `edit_component`, `place_component_array`, and
  `align_components`.
- `pcb_routing`: `delete_trace`, `modify_trace`, `plan_specctra_ses_import`, and
  `apply_specctra_ses`.

On `AS_UNHANDLED`, `recovery.cause` is `"no_pcb_editor_at_endpoint"` (the
`place_component_array`, `align_components`, `plan_specctra_ses_import`, and
`apply_specctra_ses` tools previously flattened this to `"unknown"`). Open the
requested board in KiCad's PCB Editor (or call `open_board`) before retrying. On
`AS_UNIMPLEMENTED`, `recovery.cause` is `"unknown"`; verify the running KiCad version
and open editors at the IPC endpoint before retrying.

Additionally, `get_teardrop_settings` and `set_teardrop_settings` now return
`plan_blocked` (`recovery.mutation_outcome: "none"`, `recovery.retry_safe: true`, no
issue report) instead of `unsupported_capability` when KiCad answers `AS_BUSY` or
`AS_NOT_READY` to the version check (`GetVersion`). When `set_teardrop_settings` has
no settings changes to commit and `refill_zones` is `true`, an `AS_BUSY` or
`AS_NOT_READY` refusal of `RefillZones` now also returns `plan_blocked` instead of
`mutation_outcome_uncertain`. Wait for the dialog, interactive tool, zone fill, or
starting editor to finish before retrying.

### Live board tools refuse a busy or not-ready KiCad as `plan_blocked` (minor release)

Issue #1282. When KiCad answers `AS_BUSY` (a dialog, an interactive tool or a
zone fill holds the PCB editor) or `AS_NOT_READY` (KiCad is still starting)
before it accepted any change in the call, the paths below return
`plan_blocked` without capturing an issue report. Previously these paths
could return a generic or uncertain IPC error, or `editor_unavailable`
during board lookup.

- The board write gate's callers, such as `move_component`,
  `set_component_placements` and `add_board_text`, including the gate's board
  lookup. The message starts with `The <item> was not written:` and ends with
  `The board file was not modified.` `error.operation` is the tool for callers
  that name it and the item (such as `zone`) for the others.
- Tools whose failures use the shared IPC result, such as `move_via`,
  `delete_via`, `add_via` and `route_trace`, and reads through it.
  `error.operation` is `live_board_request`. This also covers `edit_component`,
  `find_component`, `get_component_list`, `list_board_footprint_graphics`,
  `edit_board_footprint_graphic`, `delete_component` and `duplicate_component`.
- `edit_board_text`, `edit_footprint_field`, `plan_specctra_ses_import` and
  `apply_specctra_ses` use their tool names as `error.operation`.
  `set_footprint_field_style` uses its tool name for live edit refusals and
  `live_only` board lookup. When saved-file fallback is allowed, its board
  lookup goes through the write gate and uses `footprint field style`.
- `list_board_texts` and `list_footprint_fields` use their tool names for
  refusals of reads after binding. They still return `editor_unavailable`
  if KiCad refuses the board lookup.
- `refill_zones` uses `refill_zones`; `run_drc` and `get_drc_violations` with
  `sync_live_board` use `synchronize_drc_source`.
- Text writes, `edit_component`, `set_pad_net` and `set_teardrop_settings`
  keep an explicit refusal of the transaction if the readback also fails,
  provided no commit opened or KiCad confirmed the drop. When rollback
  cannot be confirmed, inspect the board before retrying.
- `update_pcb_from_schematic` when KiCad refuses a command of its commit and
  acknowledges the drop. Its message starts with `KiCad is busy (AS_BUSY), so
  the sync was not applied:`, and the plan revision stays current.

For tools that use the shared IPC refusal, the reason starts
with `KiCad is busy (AS_BUSY), so nothing was applied:` or the `AS_NOT_READY`
equivalent and ends with what to do before retrying. `recovery` has
`mutation_outcome: "none"`, `retry_safe: true`, and `evidence` with KiCad's
`status` and `message`.

A busy or not-ready answer after KiCad accepted a change in the call (a command
outside a commit, or a published commit) is still reported, mostly as
`handler_error`. Its message now ends by naming the command KiCad refused and the
change it had accepted. KiCad's status moves from `recovery.evidence.status`
into that message, `recovery.cause` is `unknown` instead of
`kicad_api_rejection`, and the board write gate words it `The live <item>
failed:` instead of `KiCAD rejected the <item> over IPC:`. Inspect the board
before retrying.

Existing typed refusals keep their kind and wording: `add_zone` and its alias
`add_copper_pour` after board lookup, `update_footprints_from_library`,
`update_pcb_from_schematic`'s board lookup and planning reads, `query_traces`,
`query_vias`, and refusals of checks Copperpour could not complete inside the
board write gate. `add_zone` and `add_copper_pour` now also return
`plan_blocked` if the starting editor refuses board lookup with `AS_NOT_READY`.

`save_project` (#1539) and `set_placed_footprint_models` (#1530) already type
these refusals on `main`. Both retain `editor_unavailable` for busy or not-ready
refusals; clients should handle them separately from `plan_blocked`.

If `move_via` cannot verify an acknowledged move, the existing
`ipc_outcome_unknown` response still identifies the via and directs the caller
to inspect the board before retrying. Copperpour now captures it for issue
reporting when capture is enabled.

### The live copper check requires typed inventories (patch release)

The copper check in `move_component`, `rotate_component`, `set_component_placements`,
`align_components`, `flip_component`, `repeat_layout` and `transform_pcb_items` now
refuses a missing, mistyped or unreadable `GetItems` payload for footprints, vias,
tracks or arcs. Each requested inventory must contain items of the requested type
with readable, distinct IDs. A typed, successful reply with no items is still valid.

These failures return `plan_blocked` before any write, even on a preview or with
`allow_copper_conflicts`. A bad footprint payload or a rejected inventory request
no longer looks like a missing reference or an uncertain write. Check the reported
cause and any KiCad status, then preview again when the live board can be read.

### `find_component`, `get_component_list`, `get_nets_list`, `query_traces`, `query_vias` and `list_board_footprint_graphics` report `sources` and `source_evidence` (minor release)

These six read only the board open in KiCad. Each answer now carries `sources`, naming
its domain as `"ipc"`, and `source_evidence`, whose `board_state` is `"ipc"`, as other
board reads do ([#1692](https://github.com/Copperpour/Copperpour/issues/1692)):

- `find_component`: `sources: { "component": "ipc" }`
- `get_component_list`: `sources: { "components": "ipc" }`
- `get_nets_list`: `sources: { "nets": "ipc" }`
- `query_traces`: `sources: { "traces": "ipc" }`
- `query_vias`: `sources: { "vias": "ipc" }`
- `list_board_footprint_graphics`: `sources: { "graphics": "ipc" }`

No existing key changes.

### Live text tools type their pre-change refusals (minor release)

Issue #1566. `list_footprint_fields`, `edit_footprint_field`,
`list_board_texts`, `edit_board_text` and `set_footprint_field_style`
share one mapping for live-board failures after the board lookup.
Three refusals that returned a reported `handler_error` now return a
typed kind and capture no issue report:

- A check Copperpour could not complete before changing anything — a
  footprint inventory it cannot read, a footprint sent without a KIID —
  returns `plan_blocked` with `error.operation` naming the tool, the
  refusal in `error.reasons`, and `recovery.mutation_outcome` of `none`.
  This is the board write gate's typing for the same refusal.
- A field or board text that lacks the parts needed to describe it —
  in KiCad's message, or in the saved board for a named
  `set_footprint_field_style` field — returns `stale_target` naming the
  field or text, with the missing part in `error.reason`. Nothing was
  attempted. A whole-board `set_footprint_field_style` run still lists
  such fields under `skipped` instead of refusing.
- KiCad answering `AS_UNHANDLED` or `AS_UNIMPLEMENTED` after the board
  lookup returns `unsupported_capability` with `error.capability`
  naming the tool and `error.kicad_version` null. The message names
  the status and says to update KiCad; nothing was applied.

Other KiCad rejections of a well-formed request, such as
`AS_BAD_REQUEST`, a busy answer after KiCad accepted a change, and
refusals of the board lookup itself stay as they were. Clients that
branch on `handler_error` for these tools should handle the three
kinds above for refusals that apply nothing.

### `load_toolset` hint names `call_tool` and the process to restart (minor release)

`load_toolset` replies that add tools still carry `hint`, but its text now
names the same-session `find_tools` + `call_tool` route (read-only tools
only by default) and says to restart the process that owns the MCP
connection instead of the client session. It also points at "Which clients
see a loaded toolset" in `docs/TROUBLESHOOTING.md`. The `hint` key, the
arguments and the loading behavior are unchanged; update any check that
matches the exact hint text.

### `modify_trace` puts back copper KiCad moves to another net (patch release)

Issue #1698. When KiCad commits an edit, it gives each connected run of tracks, arcs and
vias the net of the pads it reaches, or with none the net of one of its items. A segment
moved onto copper of another net could so take its whole run onto that net. `modify_trace`
read back the segment alone: it failed with `ipc_outcome_unknown` and left the run on the
other net, and when the segment kept its net but copper it reached was moved to it, the
call succeeded.

`modify_trace` now reads the nets of the board's tracks, arcs and vias inside its commit,
before the update, and again after it. When KiCad stored the segment on another net than
asked, or any other item on another net than before, the segment and each changed item are
put back as they were in a second commit, and the call fails with `plan_blocked`, one
reason per item naming its net and the net KiCad chose. When one of them changed again
before it could be put back, nothing is put back; when putting them back cannot be
confirmed, or was not done, the call fails with `ipc_outcome_unknown` naming the items to
inspect. KiCad's undo history holds both commits.

So a run's net is no longer changed through one of its segments: KiCad moving the rest of
the run with it is refused. A read of the board's copper that fails before the update now
refuses the edit, and one that fails after it gives `ipc_outcome_unknown`.

### Netclass wildcards match net names that contain `*` (patch release)

A `*` in a wildcard pattern now stands for any run of characters even where the
net name has a `*` at the same position, so `CS*` matches `CS*_FLASH`.
Previously, the matcher could miss these nets. No argument changes are needed.
The corrected matcher is used by:

- `get_netclasses`, for `matched_nets` and `unmatched_patterns` of patterns
  assigned to an existing class, when the board's nets are readable.
- `get_placement_overview`, for project netclass groups and caller-supplied
  `net_groups` and `skip_nets` patterns.
- `plan_zone_stitching`, when resolving clearances, track widths and default via
  sizes.
- `move_schematic_objects_between_sheets` and `apply_schematic_split`, when
  checking whether a net rename keeps the project's netclass patterns.
- `list_net_lengths`, which now returns `invalid_argument` for
  `nets: ["CS*"]` if the saved board also names `CS*_FLASH`.
- `set_custom_rule`, `delete_custom_rule` and `list_custom_rules`, when checking
  a rule's layer clause against the board's layer names, so a layer pattern
  `SIG*` now names a user layer `SIG*_TOP`.

Patterns match names without a `*` as before.

### New `plan_edge_stitching` proposes a via fence along the board edge (minor release)

Load `pcb_copper` for the new read-only `plan_edge_stitching` tool (#1600). Give
`board` and `spacing_mm`, and optionally `net` (default `GND`), `inset_mm`,
`via_diameter_mm` and `via_drill_mm` (default: the net's net class, as in
`plan_zone_stitching`), `max_shift_mm` (default 2), `max_gap_mm` (default twice
`spacing_mm`), `skip_existing` (default true) and `board_source` (`auto`, `live` or
`saved`).

The path runs `inset_mm` inside the board outline. The least accepted inset is the
board's copper to edge clearance plus the via radius plus 0.001 mm, since arcs are
drawn as chords within that; the default is that value rounded up to 0.01 mm. A
smaller inset is refused as `invalid_argument`, as is a `spacing_mm` below the least
distance planned vias keep apart: the via diameter plus the net's clearance (at least
the board's minimum), or the drill plus hole to hole if that is more. A neck narrower
than twice the inset splits the path into several `loops`; cut-outs get no fence of
their own. When any Edge.Cuts chain does not close or a ring
crosses itself, KiCad builds no board outline, so nothing is planned and `status` is
`no_outline`. When KiCad builds an outline this tool cannot model, from an Edge.Cuts
piece it cannot read (a Bézier curve) or with a cut-out across or touching the outline
(at a vertex or along a side; KiCad cuts it out of the board's edge), nothing is
planned either and `status` is `unsupported_outline`. A cut-out with a corner on a
corner of the outline joins the outline's chain of pieces, which then does not close:
`no_outline`.

Each loop gets round(length / `spacing_mm`) evenly spaced positions, at least one.
With `skip_existing` (the default), a through via of the net within half the spacing
of the path covers the position nearest to where it projects onto the path
(`existing`). A site for any other position keeps half the spacing from the planned
vias, and with `skip_existing` from the through vias of the net; it is checked as
`plan_zone_stitching` checks a proposed via, and must lie on the board. A blocked
position moves along the path up to `max_shift_mm` and less than half the step
between positions (each loop's `shift_limit_mm` says how far) (`shifted`, with
`blocked_by`), or is `dropped` with the item in
the way. Each planned via therefore projects back onto its own position: planning
again with `skip_existing: true` on a board with the plan applied adds nothing. With
`skip_existing: false`, existing vias cover no position and are only obstacles, so
planning again over an applied plan shifts the positions its vias block to a clear
site within the shift limit, or drops them, instead of reusing them. `gaps` lists
the stretches between kept vias longer than `max_gap_mm`, measured from where each
via stands along the path.

`status` is `planned`, `already_stitched` (existing vias cover every position that
could take one), `nothing_placed`, `no_path` (no room for a path at the inset),
`no_outline` or `unsupported_outline`. `outline` counts the closed outlines, the
cut-outs, `open_chain_count` (the chains of Edge.Cuts pieces that close no ring),
`self_crossing_count`, `crossing_pair_count` (pairs of rings that cross or touch each
other; the two are counted up to 100 in all) and `unreadable_piece_count`. Straight
pieces touch when they meet; a piece of an arc or circle touches another ring within the
project's `max_error` (KiCad's default 0.005 mm) plus its chords' error, because KiCad's
own polygon of the curve may stray that far: such rings are refused even where KiCad
would accept them. `coverage` is `partial`, with `gaps` naming `open_outline`,
`crossing_outline`, `open_path` (part of
the inset path does not close and is left out), `skipped_items`, `approximated_pads` or
`copper_text`, when those limit the answer. `plan` is `apply_copper`'s `vias` shape:
dry-run it with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, then `refill_zones` and `run_drc` with
`sync_live_board: true`. An empty plan has nothing to apply.

Refusals are those of `plan_zone_stitching`, and: `invalid_argument` for a
`spacing_mm` below that least distance, for one that gives more than 20000 positions
(the reason names a spacing that fits), and for a `via_drill_mm` that rounds to 0 nm;
`plan_blocked` when the net class's drill rounds to 0 nm or its via breaks the board
minimums, when the Edge.Cuts pieces are more than 50 m long in all or more than 20000
(an arc counts as its chords), when checking them for crossings takes more than
4000000 comparisons of nearby pieces, when the path takes more than 200000 pieces before
its loops are found (a smaller `inset_mm` takes fewer), when finding the paths inside all
outlines takes more than 4000000 comparisons of their pieces or more than 200000
crossings, and when the copper to edge
clearance puts the least inset beyond 100 mm (KiCad's Board Setup takes at most
25 mm); `malformed_file` for an Edge.Cuts point outside KiCad's coordinate range
(±2147.483647 mm).

Other nets' zone fills are not obstacles, and `.kicad_dru` custom rules are not
evaluated.

### `preview_block_placement` accepts labelled bypass returns from anchor pin evidence (minor release)

`preview_block_placement` now accepts a labelled bypass return net whose name is not
`GND` or `*_GND` (such as `AGND`, `DGND`, `PGND`, `GNDA`, or `VSS`), provided the
anchor has at least one `power_in` pin on that net and every anchor `power_in` pin on
that net has a return pin name containing `GND` or `VSS` (case-insensitive).

Existing `GND` and `*_GND` return labels still qualify whenever they reach an anchor
`power_in` pin, regardless of the anchor pin name. Ambiguous or insufficient evidence
stays blocked:

- A label outside `GND`/`*_GND` reaching a non-return pin name (such as `V-`), mixed
  return and non-return anchor `power_in` pins on the same net, or a return-named
  non-`power_in` pin blocks with `the bypass needs a labelled ground net reaching an
  anchor power input`.
- A capacitor wired across two qualifying labelled return nets blocks with `the bypass
  needs one supply and one return net`.

The request and response schemas are unchanged. Read the returned `status` and
`blockers`: if a labelled bypass is blocked, correct the anchor library pin metadata,
explicit supply assignment, or saved sheet connectivity and preview again.

### Query saved schematic connectivity across sheets (minor release)

`get_pin_connections`, `get_pin_net_name`, `get_component_nets`, `get_net_connections`,
`get_net_components` and `find_single_pin_nets` now accept `scope: "project"`. Omit
`scope` or pass `"sheet"` to keep the existing behavior and response format.

For project scope, save and annotate the hierarchy and pass its single root as
`schematic`. Each call runs `kicad-cli sch export netlist` afresh. Results identify
`scope`, `schematic` and `source: "saved_kicad_netlist"`. Unsaved edits are invisible.
A missing sheet, unresolved instance, failed export or incomplete sheet or pin
coverage returns an error instead of a partial answer.

Avoid saving while a query runs. Copperpour compares the saved sheets again before
returning the export result. If the contents differ, retry after the save finishes.
This check is not an atomic snapshot. It cannot detect edits reverted before it runs.

Use the annotated `reference` and `pin_number`, or KiCad's exact `net` name. For a
stacked pin such as `[2,5,8]`, query an individual number such as `5`, as in the
export. `/Left/LOCAL` and `/Right/LOCAL` are separate nets. If no exact name
matches, a bare name must identify one net. `ambiguous_target` lists the matching
names. Conflicting records for one sheet path list the projects, references and
units. For duplicate references to the same unit, reannotate the listed placements.
An absent net, component or pin returns `stale_target`.

Pin and net queries return `net` and `pins`. Each pin gives `reference`, `pin` and
`sheet_path`, the UUID path from the root to the sheet instance, or `null` for a pin
shared across sheets. `get_component_nets` gives the `net` on each pin.
`get_net_components` groups pins by reference under `components`. Use sheet scope
for coordinates and drawn labels.

Project `find_single_pin_nets` returns `single_pin_net_count` and `nets` with `net`,
`pin_count` and `pins`. It counts component pins across instances, excluding lone
pins marked `no_connect` by KiCad. Unmarked open pins still count, even when KiCad
generates an `unconnected-…` name. Sheet ports and power symbols do not count as
component pins. Label-only stubs have no exported pins and need a sheet query.

### `query_pcb_items` reports groups and takes `expand_groups` (minor release)

Groups leave `not_covered`: each row names its group, and `groups` reports the groups.
Read those instead of `not_covered`'s `groups` count. `complete` now also needs every
group in `groups` whole. With `kinds`, the groups are read too, so a KiCad that will not
list them fails the read, as does one that answers without its `GetItemsResponse`, with
`kinds` or without.

Every row has `group`: the UUID of the group that holds the item directly, or null. It
is read from the group's `items`; an item's own `parent` is its container, the board or
a footprint, never a group.

`groups` has an entry, by UUID, for each group that holds a shown row, directly or
through the groups inside it, and for each group inside one of those: `uuid`, `name`,
`locked` (null on KiCad before 10.0.7, which added it to `Group`), `group` (the group
that holds it, or null), `whole`, `missing_count`, `missing_shown`, `missing_truncated`
and `missing`. A group is `whole` when none of its direct member items is missing and
every group inside it is whole.

`missing` names the member items that are not shown rows, at most 20 by UUID, each as
`uuid`, `class` and `reason`. `reason` is `outside` (read, but outside the region, the
match or a filter), `cut` (left out by `limit`), `not_listed` (a class KiCad lists
that this answer does not: a dimension or a board point, say) or `unread` (in no list
the query read). `class` is the item's `kinds` value for a class this answer lists
(`track`), the key `not_covered` uses for one it does not (`points`), and null when
`unread`.

A group that is not whole is moved whole, or its refusal named, by
`transform_pcb_items` given the top level group's UUID. `expand_groups: true` lists the
rest of it: besides the matches, every other row that passes the filters among the
members of the top level group of each listed row, wherever it lies. Each such row has
`expanded: true` and a `relation` of `crossing` or `outside`, under either match. Rows
come matches first, then the expanded rows, each by the order the rows already take, and
`limit` cuts the expanded rows before any match.

Group entries are not items: `total`, `shown` and `limit` count rows, each item once,
however deeply its groups nest, and `crossing_count` counts what crosses the region's
edge, not rows.

A tuning pattern's members show no group: `GetItems` lists only `board->Groups()`, and
KiCad keeps a tuning pattern apart from them. A track in one has `group` null. When
`kinds` is omitted, the pattern is named `unavailable` as `generators` where the board
holds one; with `kinds`, `unavailable` is null. The answer is not `complete` either
way. A group that holds a tuning pattern is never `whole`; the pattern is
`unread`.

### `query_pcb_items` lists texts, text boxes and graphics (minor release)

`kinds` takes `text`, `text_box` and `graphic`. Without `kinds`, the board's texts, text
boxes and graphics in the region are listed by UUID, in `texts`, `text_boxes` and
`graphics` after the zones, where they were counted in `not_covered` as `text`,
`text_boxes` and `shapes`. Read those lists instead of the counts. Board points are now
counted in `not_covered` as `points`, so an answer with a board point in the region is no
longer `complete`. KiCad before 10.0.7 declines to list points, as it declines tables,
and the answer names `points` in `unavailable`.

A graphic is its own shape widened by half its stroke width: a line, an arc and a Bézier
curve are their stroke; a rectangle, a rounded rectangle, a circle and a polygon are
their outline stroke and, when filled, their area too, so a region inside an unfilled
one does not meet it. A hatched fill counts as filled: KiCad's own shape treats it as
solid, though its API sends it unfilled, so Copperpour reads the hatch from the board
text. It lists as `filled: true`, and `transform_pcb_items` refuses to move it, as
KiCad's API would drop the hatch. A polygon is its outlines alone: KiCad fractures a
polygon with a hole into one outline (`EDA_SHAPE::SetPolyShape`,
`include/eda_shape.h:367-379`, which the API's create calls, `common/eda_shape.cpp:345`,
as does the boolean routine, `pcbnew/tools/item_modification_routine.cpp:534`), so none
arrives with a hole. A rounded rectangle's radius is held to half its shorter side, as
KiCad holds it. A ring that held an arc node or a rounded corner is read as chords, and
every edge of it is widened by the 100 nm chord error, as a zone's ring is; a Bézier
curve is flattened to chords within the same error and each is widened by it, where
KiCad flattens to the board's maximum error, 5 µm by default. A graphic on Edge.Cuts is
listed like any other.

A text and a text box are KiCad's own box of it, by which KiCad selects both: for a
text, the box of the text turned, for a text box, the box of its border. A region holds
a turned box exactly when it holds that box's axis-aligned box, so under `contained`
this is exact; under `intersecting` an oblique text or text box can be listed for a
region in the corner of its box, as KiCad's own crossing selection lists it.

`layers` takes any layer the board has, where it took copper layers only: a text's, a
text box's or a graphic's own layer, and a graphical zone's. A layer the board does not
have is still refused, as "the board has no layer …: its layers are …". `nets` selects
copper only: a graphic on a copper layer by its net, `""` for none. KiCad's API sends no
net for a text or a text box (`BoardText` and `BoardTextBox` have no net field,
`api/proto/board/board_types.proto:616-645`), and a graphic off copper is not copper, so
any `nets` leaves each out, `""` too. `references` leaves every kind but footprints out.

A text's row holds `layer`, `text` (as written), `x`, `y`, `rotation` and `locked`; a
text box's `layer`, `text`, `top_left`, `bottom_right`, `rotation` and `locked`; a
graphic's `shape`, its defining points (a polygon's `point_count`), `layer`, `locked`
and, on a copper layer, `net`. `geometry: true` adds a text's and a text box's `box`, and
a graphic's `width`, `filled` (a hatch counts), `corner_radius` (a rectangle's), `box`
and, for a polygon, `polygons` in the form zones give. Texts, text boxes and graphics
come after the zones, each list by UUID, so `limit` cuts them first. A board text that
does not parse fails the read when a graphic is read, as its hatch is read from it.

### `rename_footprint` names a non-UTF-8 footprint file as `malformed_file` (patch release)

`rename_footprint` returned a generic `handler_error`, captured as an issue
report, when the footprint file it renames held non-UTF-8 bytes (#1508). It now
returns `malformed_file` with that file's path (`error.path`) and the reason
(`error.reason`), before any rename or write, and leaves the library as it was.
This also applies when it finishes an interrupted case-only rename, where that
file already has the new name. If reading the footprint file fails because it
is not found, the tool now returns `file_not_found` instead of `handler_error`.
Successful responses are unchanged.

Callers should branch on `error.kind`: for `malformed_file`, restore a good copy
of the footprint (for example from version control or a backup), or re-encode
the invalid bytes as UTF-8, and retry.

### `render_schematic_png` types its expected refusals (patch release)

Issue #1681. `render_schematic_png` now returns typed errors for the following failures,
capturing no report. Every refusal but a failed write comes before the PNG is written; a
failed write may leave `output` partly written, as the write truncates it first.

- A `schematic` that does not exist, is not a regular file or cannot be read returns the
  refusals `export_schematic_pdf` returns for it: `file_not_found`, `invalid_argument` on
  `schematic`, or `plan_blocked` with `operation: "render_schematic_png"`; a name too long
  for the filesystem returns `invalid_argument` on `schematic`, as in `run_erc`. These are
  checked before kicad-cli starts.
- An `output` without a filename, with a NUL or a trailing path separator, or naming an
  existing directory returns `invalid_argument` on `output`, before kicad-cli starts. A
  PNG that cannot be written because of permissions, a read-only filesystem, a file where
  a directory is needed, a missing root or an invalid filename returns the same kind.
  Choose a file in a writable directory.
- When kicad-cli cannot be started because the executable was not found, the tool returns
  `plan_blocked`; when it exits with code 3 because it cannot load the schematic,
  `malformed_file` with the input path and CLI diagnostic. `set_visual_baseline` and
  `compare_visual_baseline` render through the same path and return the same two
  refusals; their `plan_blocked` names their own `operation`.

Other kicad-cli exits, timeouts, temporary-directory failures and other write failures
remain reportable. Successful responses keep their existing fields.

### `repair_corrupted_footprints` mirrors back-side repairs (patch release)

`repair_corrupted_footprints` previously rebuilt a back-side (`B.Cu`) footprint with its
library pads and drawing shapes left on front layers, and refused back-side footprints
whose library pads carried extra metadata such as drill offsets or custom pad stacks.

It now mirrors back-side library pads (including pad metadata and custom pad stacks
trimmed and remapped to the board's copper layer stack) and drawing shapes onto back
layers inside one checked KiCad undo commit, reusing the same mirroring helpers as
`update_footprints_from_library`. Both prior back-side refusals (pad metadata and copper
graphics with an open solder mask) are removed.
A back-side library pad layer list or drawing shape referencing an inner copper layer
that the board lacks (outside a custom pad stack, which is trimmed to the board's
copper layers) now returns `status: "conflict"` with `unsupported_library_footprint`.

Post-commit readback now checks that the footprint stays on its original layer as well as
phantom-pad and drawing-shape counts, returning `mutation_outcome_uncertain` on readback
failure or mismatch. Plan revisions change for back-side repairs because their repaired
items now carry mirrored back-side pads and shapes; rerun the dry run before applying.

### `repair_corrupted_footprints` repairs footprints that share a reference (minor release)

Before, the repair looked up each corrupted footprint's library entry, position
and rotation by its reference. When two footprints on the board shared a
reference (`REF**` before annotation, or after a copy), it could rebuild one with
the other's data: its pads and drawing shapes at the other's place, or a
`signature_mismatch` against the other's library entry. After an apply, a
footprint that shared the reference could also fail the read-back check, so a
repair that had worked was reported as `mutation_outcome_uncertain`.

Each footprint is now rebuilt from its own placement and library entry, and the
read-back checks it by its KIID. The `live_summary_missing` diagnostic is gone:
the repair no longer reads footprint summaries separately. The `references`
argument still selects every footprint with a listed reference. The check for
groups the repair would drop now goes by KIID too: a corrupted footprint is
refused with `footprint_children_not_carried` when it owns a group itself, no
longer when another footprint with its reference does. When the board KiCad
writes cannot tell which footprint owns what (two footprints with one UUID, or
one without), every repair is refused with that code as before, naming no
`kiid`.

A footprint whose KIID another item on the board also has (another footprint,
a group, a track or any other item), or that KiCad lists without one or with
the nil KIID (a legacy `(tstamp 0)`), is now refused before anything is
written, with the new diagnostic `ambiguous_footprint_kiid`. KiCad writes a
repair to the item its KIID names, never to the nil one, and a hand-edited
board can load with duplicates. Run Tools > Repair Board in KiCad, which keeps
each footprint's KIID and gives the other items new ones, then retry; repair a
footprint with the nil KIID in KiCad's PCB editor.

Candidates and the diagnostics about one footprint, the note to reopen the board
for DRC included, now carry its `kiid` beside `reference`, so footprints that
share a reference can be told apart. Nothing is
removed; `reference_not_found` and `stale_plan_revision` name no footprint and
carry none.

### `route_specctra_dsn` waits for Freerouting's effective settings up to the overall timeout (patch release)

When the call sends job settings, it reads them back with Freerouting's
`get_effective_settings` before the job starts. Before the job starts, Freerouting reads
the whole board to answer it, and the answer was given 30 seconds, like every other
request: a board that took longer to read failed the call before any routing with
`call Freerouting MCP tool 'get_effective_settings': Freerouting MCP request 'tools/call'
timed out`. The answer is now waited for up to `overall_timeout_seconds`, which bounds
the whole run; if that is reached first, the call ends as it does at the limit with no
board held, `plan_blocked`. Other requests keep the 30-second wait. Callers need no
change.

### `route_specctra_dsn` keeps the board Freerouting has published when the overall timeout is reached (minor release)

A call that reached `overall_timeout_seconds` failed with `Freerouting MCP job exceeded
the overall timeout of N seconds` and kept no board, however far the routing had got. The
call now takes the board Freerouting has last published at every poll while the job runs,
and holds the latest. A job that ends before the limit is reported as before, `COMPLETED`
or `OPTIMIZATION_STOPPED`. If the limit is reached first, the call writes the last board
it took to `ses_output_path`, kills the job and answers `success: false`, `final_state`
`OVERALL_TIMEOUT`, with a `message` saying the call did not get the job's final output.

The board is the one Freerouting last published, which can be older than the router's
latest pass: when the router restores an earlier board (every fourth pass from the
eighth, or on a rejection under `strict_drc`), the published board stops advancing until
that pass loop ends. When a loop stops incomplete, Freerouting's fallback attempts (on by
default; `router_settings` `autorouter.fallback_strategies` set to `none` turns them
off) start again from the input board, so the last board taken can be an early board of
an attempt, worse than one taken before. `unrouted_connections` and `last_activity` come
from Freerouting's log when that board was taken, not from the board, and can differ from
it; they are `null` when the log cannot be read. `poll_count` is the poll that took the
board; `elapsed_seconds` is the time at the limit. The SES may be complete (the
optimizer was still running) or not, and neither field says which: inspect it. A job
that finishes during the last poll interval before the limit, or whose final download
the limit cuts off, is still answered as `OVERALL_TIMEOUT` with the board of an earlier
poll, if one was taken; if none was, the call fails as below.

A download that returns nothing (Freerouting has published no board yet) or fails never
fails the call: the board taken before stands, and the next poll tries again. If no board
was held at the limit, the call now returns `plan_blocked` instead of `handler_error`.
It names the limit and, when known, why the last download gave no board. No SES was
delivered. Check the diagnostics and retry with a new `ses_output_path`, increasing
`overall_timeout_seconds` if needed (up to 86400). A board held that cannot be moved
at the limit stays in `.copperpour-<uuid>.held.tmp.ses` beside `ses_output_path`, and
the error names it.

A child that exits, a job that ends `FAILED` or `TIMED_OUT`, ten missed polls and
a failed download at the `optimize_seconds` bound end the call as before, without
the board held; a download that never returns
makes the polls after it missed polls. The limit is reached at `overall_timeout_seconds`;
the call then waits up to three seconds for Freerouting to exit before it returns, as it
did for the error. `job_timeout_seconds` is unchanged: a job that reaches it ends
`TIMED_OUT` and Freerouting refuses its output.

A caller that read the timeout error as "no board" should check `success` and
`final_state`. On Freerouting 2.6 a board taken while the job still routes carries exit
stubs as protected wires, which `apply_specctra_ses` refuses (#1579); the SES is at
`ses_output_path` either way. To route again with a larger `overall_timeout_seconds`,
name a new `ses_output_path` or delete the existing SES and any `.freerouting.log` beside
it: a path that already exists is refused.

### `route_specctra_dsn` reads Freerouting's log on macOS and Windows (patch release)

Without `FREEROUTING_LOG`, `route_specctra_dsn` looked for Freerouting's log
only where Freerouting writes it on Linux
(`$XDG_STATE_HOME/freerouting/logs/freerouting.log`, by default under
`~/.local/state`). On macOS and Windows it found nothing, so
`unrouted_connections` and `last_activity` were `null` and the routed board
was not checked for completeness, even when every connection was routed.

It now looks where Freerouting 2.5 and 2.6 write the log on each platform:
`~/Library/Logs/freerouting/freerouting.log` on macOS and
`%LOCALAPPDATA%\freerouting\logs\freerouting.log` on Windows. Linux is
unchanged, and `FREEROUTING_LOG` still takes precedence. The default is under
the account's home directory, where Freerouting writes it, even when
`COPPERPOUR_HOME` is set. On macOS and Windows a
routed board can now report a count, and a job that left connections unrouted
now reports `success: false`, as it already did on Linux. Callers that set
`FREEROUTING_LOG` only to work around this can drop it.

### `run_erc` identifies schematic load and setup failures (patch release)

`run_erc` now returns specific errors instead of `handler_error` for these
failures, without writing the requested report:

- `file_not_found`: check the missing schematic path.
- `invalid_argument`: pass a regular schematic file and, if requested, an
  `output` filename in an accessible directory. Neither path may contain NUL.
  If the filesystem rejects a filename as too long, shorten it and retry.
  Direct handler calls also reject non-string `output` and invalid `severity`
  values. Omit `severity` for `warning`, or pass `error`, `warning` or `info`.
- `plan_blocked`: grant read access to the schematic or, if `kicad-cli`
  was not found, install KiCad 10 or set `kicad_cli` to its full path.
- `malformed_file`: `kicad-cli` rejected the schematic with exit code 3.
  Inspect `error.reason` for its diagnostic and open `error.path` in KiCad
  to check why it could not load.

Other CLI exits and unreadable or unrecognized ERC reports remain reportable
failures. They do not mean the schematic passed ERC.

### `save_project` refusals are typed, and an acknowledged save is verified (patch release)

`save_project` returned the generic `handler_error` when KiCad could not be
asked to save the board or refused the save (#1467). These expected refusals now
return a typed error with `recovery` guidance, and no bug report is captured:

- KiCad's IPC endpoint cannot be reached (for example nothing is listening, no
  address is configured, or the operating system refused this account access):
  `editor_unavailable`. Start KiCad with its API enabled, fix the configured
  address, or run Copperpour under the same account as KiCad, and retry.
- KiCad answers that no PCB editor is open at the endpoint, for example with
  only the Project Manager or the Schematic Editor open: `editor_unavailable`
  with `recovery.cause: "no_pcb_editor_at_endpoint"`. Open the board in
  KiCad's PCB Editor and retry. `save_project` saves only the board, not
  schematics.
- The open board has no file name yet (a new board never saved in KiCad):
  `ambiguous_open_board`. Save it once in KiCad under a file name, then retry.
- KiCad answers `AS_BUSY` (a dialog, an interactive tool or a zone fill holds
  the editor) or `AS_NOT_READY` (KiCad is still starting): `editor_unavailable`
  with KiCad's status in `recovery.evidence.status`, and
  `recovery.cause: "kicad_not_ready"` for `AS_NOT_READY`. KiCad gives these
  before it handles the request, so the board was not saved; clear the cause
  and retry. Any other KiCad error status stays a reportable `handler_error`.

KiCad also acknowledges a save whose write failed, for example when the file is
not writable, and shows its own error dialog. `save_project` now checks the
saved file against the open board after an acknowledged save too, as it already
did after a lost reply: the call succeeds only when Copperpour reads back a
saved file that matches the open board. Otherwise it returns
`mutation_outcome_uncertain` with the board's path; compare the board in KiCad
with the file before saving again. This adds a readback of the open board to
every save.

A lost or unreadable reply to the board lookup before the save still returns a
reportable `handler_error`. Successful responses are unchanged.

### Schematic bus tools name all faulty fields and type file read/parse refusals (minor release)

All four `sch_bus` tools (`add_bus`, `batch_add_bus`, `add_bus_entry`, and
`connect_pins_to_bus`) now return typed refusals when the schematic read fails
for a missing or non-UTF-8 file, `add_bus_entry` refuses S-expression parse
errors before writing, and multi-field argument refusals name every involved
field and document their `error.field` contract:

- **Multi-field `invalid_argument` diagnostics:** `add_bus` keeps
  `error.field` set to `x2` (now documented in its tool description for
  segments whose X and Y deltas both exceed `0.01` mm) and names `x1`, `y1`,
  `x2`, and `y2` in `error.reason`. `connect_pins_to_bus` keeps `error.field`
  set to `bus_y` (now documented in its tool description for post-schema
  both/neither checks) and names `bus_y` and `bus_x` in `error.reason`.
- **Missing or non-UTF-8 schematics:** once argument validation reaches the
  schematic read, all four bus tools now return `file_not_found` (with `path`
  and `absolute_path`) when the read fails with `NotFound` and `malformed_file`
  when it fails with `InvalidData` (non-UTF-8 bytes), instead of generic
  `handler_error`. Denied file reads and Windows sharing violations also return
  `file_not_found`. Lock-file I/O errors remain `handler_error`, and an unavailable
  lock directory is `conflict`, as for the other schematic tools. Check the path or
  repair the file before retrying.
- **`add_bus_entry` and `connect_pins_to_bus` use the shared schematic
  loader:** both read and parse the sheet as the other schematic tools do,
  before writing. A sheet that does not parse, or whose root is not
  `(kicad_sch ...)`, returns `malformed_file` and is left untouched; before,
  `add_bus_entry` wrote to it and fell back to default side labels. The
  parse diagnostic is `Cannot parse schematic '<path>': <parser diagnostic>`
  in both `message` and `error.reason`, with the parser diagnostic bounded to
  200 characters and without the duplicated `Parse error:` prefix
  `connect_pins_to_bus` used to give. A directory passed as `schematic`
  returns `invalid_argument` on `schematic` instead of `handler_error`.
  `add_bus` and `batch_add_bus` do not parse the sheet, so a directory still
  returns `handler_error` there.

### Remaining `sch_components` tools and `apply_template` refuse unreadable sheets by kind (minor release)

`delete_schematic_component`, `edit_schematic_component`,
`move_schematic_component`, `rotate_schematic_component`,
`mirror_schematic_component`, `move_region`, `add_component_annotation`,
`group_components`, `replace_component`, `update_symbols_from_library`,
`reset_schematic_field_positions`, `get_schematic_component`,
`get_schematic_pin_locations`, `batch_get_schematic_pin_locations`, and
`apply_template` now refuse unreadable target sheets by error kind before any
write (#1454).

Except for `rotate_schematic_component` with `autoplace_fields: true` (noted
below), all of these tools now load through the shared staged sheet loader
already used by the component placers and `list_schematic_components`:

- A missing schematic returns `file_not_found` (with `error.path` and
  `error.absolute_path`); check the path and retry.
- A directory given as `schematic` returns `invalid_argument` naming the
  `schematic` field; pass a file instead.
- A schematic that is not valid UTF-8, fails S-expression or model parsing
  (with `error.reason` bounded to 200 characters), or is not a `(kicad_sch ...)`
  document returns `malformed_file` naming `error.path` and `error.reason`;
  restore or re-save a valid schematic and retry.
- When Copperpour's document lock directory cannot be prepared, the call
  returns `conflict` naming that directory; fix the directory or
  `COPPERPOUR_STATE_DIR` and retry.
- Permission denial or a Windows sharing violation when reading the sheet
  returns `file_not_found`. Check read permissions or close the program holding
  the file and retry. A non-directory path component still gives `handler_error`.

When `rotate_schematic_component` is called with `autoplace_fields: true`, it
keeps its preview source loader so revision checks still precede decoding. It
now returns `invalid_argument` on `schematic` for a directory; missing
files, permission errors, and non-directory path errors still return
`file_not_found`, preview S-expression parse failures still return
`malformed_file` via the preview parser, and preview calls do not acquire
the document lock.

Behavior changes from prior releases:

- `delete_schematic_component`, `edit_schematic_component`,
  `add_component_annotation`, `group_components`, and `replace_component`
  previously returned `handler_error` for missing, non-UTF-8, or directory
  paths, and `stale_target` for truncated or non-`(kicad_sch ...)` sheets.
  They now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `move_schematic_component`, `rotate_schematic_component` (with
  `autoplace_fields: false`), `mirror_schematic_component`,
  `get_schematic_component`, and `get_schematic_pin_locations` previously
  returned `handler_error` for missing, non-UTF-8, directory, and truncated
  sheets, and `stale_target` for parseable non-`(kicad_sch ...)` sheets. They
  now return `file_not_found`, `invalid_argument`, or `malformed_file`.
- `rotate_schematic_component` with `autoplace_fields: true` previously
  returned `file_not_found` for a directory; it now returns
  `invalid_argument`.
- `move_region`, `reset_schematic_field_positions`,
  `update_symbols_from_library`, `batch_get_schematic_pin_locations`, and
  `apply_template` previously accepted a parseable non-`(kicad_sch ...)` file
  (such as a `.kicad_pcb` board) as an empty schematic, which could cause
  `move_region` or `apply_template` to overwrite it. They now refuse as
  `malformed_file` before any write.
- `apply_template` previously returned `file_not_found` for a directory or a
  permission-denied schematic and `plan_blocked` for lock-stage failures. It now
  returns `invalid_argument` on `schematic` for a directory, `conflict` for an
  unpreparable lock directory, and `handler_error` for other lock failures.

Decode the MCP error JSON and branch on `error.kind` (using `message` for
display). Every refusal happens before any write and leaves the target sheet
byte-identical. Responses for valid schematics are unchanged.

### `check_schematic_page_fit` measures inverted pins (minor release)

At the default pin symbol size (25 mil) and line width (6 mil), the check now
measures the inversion circle and shortened stem of a visible `inverted` pin
unless it has a selected alternate or electrical type `no_connect`. If this
was the only gap, `fits` can change from `null` to `true` or `false`. Check
`findings` for title-block intrusions from the circle's stroke.

Keep checking `unmeasured` for other pin decorations, visible no-connect pins,
selected alternates and inverted pins with a different symbol size or line
width. The arguments and response keys are unchanged.

### Copy a placed symbol's field positions and text style with `style_from` (minor release)

In `edit_schematic_component` or any `batch_edit_schematic_components` edit,
give `"style_from": "R1"` to copy from R1 on the same saved sheet. Omit it to
keep the previous behavior. The source must have one placed unit and at most
one sheet instance. A missing or ambiguous source refuses the whole call before
writing. Batch sources come from the sheet before the first edit. If another
save changes the sheet before a copy commits, reload it and check the source
and target again before retrying.

On a target with several placed units, select one with `unit`. The field offsets
turn and reflect with the body. Fields with the same name copy text rotation
and justification relative to the symbol, height, width, bold and italic.
The copy neither adds fields nor changes values or visibility. As with other
placement edits, a target on a reused sheet changes in every instance.

Explicit `field_placements` settings override the copy, one setting at a time.
For example, `{"reference":"R2","style_from":"R1","field_placements":{"Value":{"x":80,"hide":true}}}`
keeps the copied y coordinate, sets x to 80 mm and hides the Value text.
An explicit `size` sets both dimensions unless you give `width` too.

### New toolset `sch_tables`: `add_schematic_table`, `list_schematic_tables`, `edit_schematic_table` (minor release)

Three new saved-file tools add, list and edit a sheet's tables, what KiCad 8 and later
draw with Place > Add Table
([#1046](https://github.com/Copperpour/Copperpour/issues/1046)). They are a toolset of
their own, `sch_tables`, since `sch_batch` holds 20 tools.

`add_schematic_table(schematic, x, y, column_widths, rows, row_height?, external_border?,
header_separator?, row_separators?, column_separators?, revision?)` writes a table whose
top-left corner is at `x`, `y` (millimetres, rounded to KiCad's 0.0001 mm), with one
column per entry of `column_widths` and one row of `row_height` (default 5.08 mm) per
entry of `rows`, each a list of one string per column. The four line flags default to
`true`, as a new KiCad table draws every line. Cells are a new KiCad table's cells in a
project of default settings: 1.27 mm text at their top left, 0.9525 mm margins, no
fill. The block is written as
KiCad 10 saves it, so a save in KiCad keeps its bytes, before the sheet's first placed
symbol or, on a sheet without one, before KiCad's trailing instance tables.

`list_schematic_tables(schematic)` returns `count`, `tables` and the sheet's `revision`,
with `source: "file"`. Each table has `uuid`, `x` and `y` (its first cell's corner),
`width` and `height`, `column_widths`, `row_heights`, `rows` (the cell texts row by
row, as written) and `display_rows` (the same with each KIID cross-reference shown as a
reference). As in KiCad, the symbol is the one of the path's last uuid, so KiCad 8's
bare `${<uuid>:FIELD}` is shown too, with the reference of the sheet instance the path
names, or else of the first. A merged-away cell is listed with its text, as KiCad keeps
it.

`edit_schematic_table(schematic, uuid, revision, rows)` replaces the rows of the table
`uuid` on a sheet that still has `revision`. The table keeps its uuid, position, column
widths, border and separators. Row `i` keeps the height and the cells of the table's
row `i`: each cell's uuid and every token but its text, position and size, laid out as
KiCad lays it out. Rows past the old last row take the last row's height and cell style
under new uuids; rows past the new last row are removed.

In both writes, a cross-reference `${REF:FIELD}` whose `REF` is the reference
eeschema shows for a placed symbol of the design (with its unit in the project's unit
notation when the symbol has several units) is stored in KIID form,
`${/<sheet path>/<symbol uuid>:FIELD}`, as KiCad's table dialog stores it, so it keeps
naming that symbol when the design is renumbered. Every top-level sheet of the project
is searched, and the first such symbol in hierarchy order is taken. A reference that
names no symbol, an escaped `\${…}` or `\@{…}` expression and a text variable stay as
typed. Line breaks are written as `\n`, carriage returns dropped.

#### Refusals and recovery

- `invalid_argument`: a missing, malformed or non-positive length, a `rows` entry that
  is not one string per column (`rows[i]`), a non-boolean line flag, a directory given
  as `schematic`, or an edit `uuid` that names an item other than a table. Nothing is
  written.
- `file_not_found`: the sheet, or a sheet file of its hierarchy, does not exist,
  or access to the target sheet was denied. Check the message before retrying.
- `malformed_file`: the sheet or a sheet of its hierarchy is not UTF-8, cannot be parsed
  or walked, or holds a table without cells, a cell without its text, position, size or
  uuid, or column widths and row heights that do not match its cells.
- `stale_target`: a `revision` the sheet no longer has, a `uuid` that names no item of
  the sheet, or a prepared sheet that changes anything but the table. Nothing is written;
  list again and pass the new `revision` (and `uuid`).
- `plan_blocked`: `edit_schematic_table` on a table with a merged or rotated cell.
  Edit that table in KiCad.
- `conflict`: KiCad holds the sheet or its project's root schematic open, the sheet
  changed after it was read, or its project cannot be told.
- `mutation_outcome_uncertain`: the file read back is not the text written. Reload and
  inspect before retrying.

### `score_placement` reads legacy capacitor values (patch release)

When a footprint has no `Value` property, the decoupling check now reads
`fp_text value`. On boards saved by KiCad 7 or earlier, previously skipped capacitors
can now affect the score or appear in `unproven_decoupling_caps`. Rerun placement
scoring and review any plans that use it. No argument changes are needed.

### `score_placement` accepts explicit decoupling associations (minor release)

To check a capacitor against a particular IC supply pin, pass for example:

```json
{
  "board": "example.kicad_pcb",
  "decoupling_associations": [
    {"capacitor_reference": "C1", "ic_reference": "U1", "pin_number": "17"}
  ]
}
```

Use the pin's pad number as a string. The caller identifies the supply pin.
The scorer checks that the capacitor has a pad on that pin's non-ground net.
It does not infer a supply pin from its name or proximity.

Each capacitor may appear once. Use unique `C` and `U` references and the
existing capacitor families: 100 nF, 1 µF or 10 µF with limits of 2.5, 5 or
10 mm respectively. An invalid association refuses the whole call, even for
a capacitor outside `references` or `sheet_name`. Resolve duplicate board
references before retrying an `ambiguous_target` refusal.

For each selected, explicitly associated capacitor, the `decoupling_associations`
result adds `pin_number`. `distance_mm` measures between pad anchors on the
shared net, using the shortest distance if a terminal has several pads.
The scorer compares that distance to the inclusive limit at nanometre
precision, then displays it to three decimal places in millimetres.
Neither the eight-reference limit nor the connector exemption applies to these
pairs. Omit the list or pass `[]` for the previous behavior. Unlisted capacitors
keep the automatic checks and result fields.

### `search_symbols` keeps library symbol names between calls (patch release)

`search_symbols` used to read and scan every library in the searched tables on each
call. It now keeps each library's top-level symbol names between calls and reuses them
while the file's modified time and length are unchanged and that time was at least 2 s
older than the read. Results are the same, and a repeated search reads no library that
has not changed.

A library changed between calls, by Copperpour or another program, is read again on
the next search; one changed in the last 2 s is read on every search until it has
settled, so a same-length rewrite within a step of the file system's clock is found.
A file whose modified time is set back, or that becomes unreadable without a new time
or length, is still answered from the names read before. A library that cannot be read
or does not parse is skipped as before and tried again on the next call. Each search
drops the cached libraries its tables do not list.

### New tool `set_board_layer_name` (minor release)

`set_board_layer_name` (toolset `verification`) sets a layer's user name, the name Board
Setup > Board Editor Layers gives it, which KiCad writes in the board's layer table as
`(39 "User.1" user "Fab Drawing")`
([#907](https://github.com/Copperpour/Copperpour/issues/907)). It takes `board`, `layer`,
the layer's KiCad name, and `user_name`. A layer the board lacks is added first with
`add_layer`. `call_tool` runs it only with `call_tool_allow_writes`. The `verification`
toolset's description now names layer names.

It writes the saved board as KiCad writes the entry: the name quoted after the type, and
none when `user_name` is the layer's own name. KiCad shows a technical layer without a
user name under its standard name, `Eco1.User` as `User.Eco1`, so `Eco1.User` named
`Eco1.User` is refused when it has another user name and changes nothing when it has
none. kicad-cli first loads and saves a copy, and nothing is written unless KiCad's save
gives the layer the name; the written board is then read back. The answer gives `layer`,
`user_name` (null for none), `previous_user_name` and `changed`, and after a write
`readback_verified` and a `warning`. A name already in place writes nothing and answers
`changed: false`.

These are refused, and nothing is written:

- a layer not in the board's layer table: `invalid_argument` on `layer`;
- an empty name, or one another layer shows in KiCad's save of the copy, its user name or
  else KiCad's standard name for it, as Board Setup refuses them: `invalid_argument` on
  `user_name`;
- a board that does not exist: `file_not_found`;
- a board KiCad holds open: `conflict`, since KiCad 10's IPC API cannot name a layer; one
  whose KiCad lock file is present while KiCad does not answer: `unsafe_file_fallback`;
- a board saved by something else after it was read: `conflict`, the board left as saved;
- a board with no `(layers …)` table: `malformed_file`;
- a table not written as `(layers`, a kicad-cli that fails, or a name KiCad's save does
  not keep: `plan_blocked`.

A board that does not read back with the name written is `mutation_outcome_uncertain`.

No existing tool's arguments or responses change.

### `set_footprint_graphics` writes user texts, and `get_footprint_info` lists them (minor release)

`set_footprint_graphics` accepts a `text` item beside its shapes:
`{"type": "text", "text": "+", "at": {"x": 1, "y": -2}}`, with optional `rotation`
(degrees), `font_size_mm` (`{"height", "width"}`) and `thickness_mm`; a new text defaults
them to 0, 1 × 1 mm and an eighth of the smaller glyph side. It is written as a user
text (`fp_text user`) with a new UUID, mirrored on a back layer. `append` adds texts on
`selector.layer`.

`selector.item_id` now also selects a user text, and the new `selector.text` selects the
one user text with exactly that text, for a text without an ID as in KiCad's own library
footprints. Both take `replace` and `delete` only, and refuse as `stale_target` when
nothing matches. Several matches by exact text return `ambiguous_target`, with each
candidate named by its item ID or, when it has none, its layer and `(at …)` position.
Duplicate item IDs still return `conflict`. A `replace` of one user text
with one `text` item takes the position and text from the item, and the rotation, glyph
size and thickness when the item gives them; it keeps the others and every other clause
the text had, such as its layer, ID, hide, justification, bold, italic and font face.
The old `render_cache` is dropped so KiCad can rebuild it. A one-for-one text
replacement refuses bare legacy keywords, such as `hide` or `unlocked` in `(at …)`,
as `invalid_argument` on `footprint_path`. Apply `upgrade_library` as below, then
inspect the footprint again. A KiCad 10 library upgrade can convert hidden `%R` user
text to a `Field4` property that `set_footprint_graphics` cannot select.

A layer selector still matches shapes only, so a layer `replace` or `delete` keeps every
text. A layer `replace` that includes a `text` item is now refused as
`invalid_argument` on `graphics`; append the text, or replace an existing text by
`item_id` or `text`. Reference and Value are never selected, in either the `(property …)`
or the older `(fp_text reference …)` / `(fp_text value …)` form. Move them with
`set_footprint_metadata`'s `field_placements`, which needs the `(property …)` form.
For an older footprint, pass its containing `.pretty` directory as `library_path` to
`upgrade_library`. Set `dry_run` to `false` to apply the upgrade (the default only
reports what would change), then retry `field_placements`.

With `include_graphics` or `graphics_layer`, `get_footprint_info` now lists each user
text in `graphics`, and counts it in `graphic_count`, as a `text` item with `layer`,
`text`, `at`, `rotation` (0 when the file gives none), `item_id`, and `font_size_mm` and
`thickness_mm` when the file has them, without `stroke_width_mm`. To write a listed text
back, drop `layer` and `item_id`, and select it by its `item_id`, or by its `text` when
`item_id` is null. If inspection lists an empty string with an ID, select it by that
ID and supply a nonempty `text` value in the replacement. Inspection can list a
whitespace-only text without an ID, but `selector.text` rejects blank text, so it
cannot select that item. A caller that expected only shapes in `graphics` should
filter on `type`. A user text missing its text or position is refused as
`invalid_argument` on `footprint_path` when graphics are requested.

### `set_footprint_metadata` sets net-tie pad groups (minor release)

`set_footprint_metadata` accepts `net_tie_pad_groups`, an array of strings, each the
numbers of the pads one net tie joins, separated by commas, such as `["1, 2"]`. It
replaces the footprint's `(net_tie_pad_groups …)` block, placed after `attr` as KiCad
writes it. Each pad number is trimmed and the numbers joined with `", "`, as KiCad's own
net ties hold them, so `"1,2"` is written as `"1, 2"`. An empty array removes the block.
The groups are then checked as placement and `update_footprints_from_library` check
them: a group naming a pad the footprint does not have, a pad in two groups, or an
empty pad number between commas is refused as `invalid_argument` on
`net_tie_pad_groups` before anything is written. The response reports `previous` and
`current` groups under `changes.net_tie_pad_groups` when they change.

A footprint of format 20220815 or older whose tags start with `net tie` ties every pad
without a block. Setting groups on it is refused as a pad in two groups, and an empty
array leaves that tie in place. Run `upgrade_library` on its `.pretty` directory with
`dry_run: false` first.

`get_footprint_info` now always returns `net_tie_pad_groups`, the groups the file's
`(net_tie_pad_groups …)` block lists, or an empty array.

`set_footprint_graphics`' description now lists the fields each item type takes and says
that an item has no `layer`; its behavior is unchanged.

### New tool `set_footprint_rule_areas` in `library_maintenance`; `get_footprint_info` lists `rule_areas` (minor release)

Issue #105. `set_footprint_rule_areas` (in the `library_maintenance` toolset, since
`library` is at the 20-tool soft cap) authors, replaces, and deletes rule areas
(`(zone ... (keepout ...))`) in `.kicad_mod` library footprints while preserving pads,
graphics, copper zones, groups, and 3D models.

`get_footprint_info` now always includes a `rule_areas` array listing each rule-area
zone's `item_id` (when present), `name`, `layers`, `points`, `point_count`, keepout
flags, `hatch`, `hatch_pitch_mm`, and `priority` (plus `hole_count` or
`placement_enabled` when applicable, or `unreadable` if a zone outline cannot be parsed),
while keeping `has_courtyard` restricted to footprint graphic shapes. Copper zones
without `keepout` or `placement` are excluded.

#### Tool contract and usage

- Load with `load_toolset` (`name: "library_maintenance"`), or invoke directly when
  `call_tool_allow_writes = true`.
- `mode`: `"append"`, `"replace"`, or `"delete"`. Optional `item_id` targets one rule area
  from `get_footprint_info` in `"replace"` or `"delete"` mode (a 1-for-1 `"replace"`
  preserves that ID); un-targeted `"replace"`/`"delete"` affects all rule areas.
- Each entry in `rule_areas` accepts `layers` (canonical KiCad layer names or copper
  wildcards `*.Cu`, `*In.Cu`, `F&B.Cu`), either `points` or `rect` in footprint-local
  millimetres, optional `name`, `keepout_tracks` / `keepout_vias` / `keepout_pads`
  (default `true`), `keepout_copper_pours` / `keepout_footprints` (default `false`),
  `hatch` (`"none"`, `"edge"`, or `"full"`, default `"edge"`), `hatch_pitch_mm` (`0.1` to
  `2.0` mm, default `0.5`), and `priority` (`0` to `2147483647`, default `0`).
- Writes use a revision-checked atomic replacement in KiCad 10's keepout layout
  followed by post-write readback verification.

#### Refusals and recovery

All validation and file-read refusals occur before any write and leave disk untouched:

- `invalid_argument`: non-`.kicad_mod` extension, directory/non-regular file as
  `footprint_path`, `item_id` used with `append` or blank, empty/missing `rule_areas` in
  `append`/`replace`, non-empty `rule_areas` in `delete`, unknown layer, both or neither
  of `points`/`rect`, zero-area or degenerate geometry, invalid `hatch`/`hatch_pitch_mm`,
  negative/fractional `priority`, or NUL in `name`. Fix the flagged argument and retry.
- `file_not_found`: footprint file missing or access denied. Check the `.kicad_mod`
  path and read permissions.
- `malformed_file`: non-UTF-8 bytes, invalid S-expression (reason bounded), or non-
  `(footprint ...)` root (legacy `(module ...)` suggests `kicad-cli fp upgrade`).
- `stale_target`: `item_id` matches no rule area (including when it names a copper zone).
  Re-read `get_footprint_info` to obtain current IDs.
- `ambiguous_target`: `item_id` matches several rule areas. The error carries
  `target` and `candidates` naming each occurrence by name (when present) and
  byte offset. Fix the duplicate `item_id` in the file, or retry without
  `item_id` to replace/delete all rule areas.
- `conflict`: rule area referenced by a footprint `group` on `replace`/`delete`,
  lock directory unavailable, or concurrent external modification before write.
  Reload/ungroup as appropriate and retry.
- `invalid_write_target`: `footprint_path` is a symlink or non-regular write target. Point
  `footprint_path` at the real `.kicad_mod` file.
- `mutation_outcome_uncertain`: post-write readback failed or differed from what was
  written. Re-read with `get_footprint_info` before retrying.

### `set_layer_constraints` starts blank rules files with `(version 1)` and validates before writing (patch release)

When updating constraints (`min_clearance` or `min_trace_width` provided) and the
sibling `.kicad_dru` file is missing, empty, or contains only whitespace,
`set_layer_constraints` now starts it with `(version 1)` in the existing file's
line ending (LF for a new file or one without CRLF-only line breaks), matching
`set_custom_rule`. Before, empty or whitespace-only files got rules with no
header, which KiCad silently ignores.

When updating constraints, `set_layer_constraints` now runs Copperpour's static
KiCad 10 rule-file check before writing (without invoking `kicad-cli`, so
`${...}` text variables are refused and runtime condition property names are not
probed). Any fault (such as a comment-only file or a file missing `(version 1)`,
a faulty existing rule, or an invalid layer name) now returns `plan_blocked`
with `error.operation: "set_layer_constraints"` and `error.reasons`, leaving the
`.kicad_dru` file unchanged.

User layer names are loaded from the requested `.kicad_pcb` when it exists and
constraints are being updated, so existing `.kicad_dru` rules (and `layer`
arguments using `[A-Za-z0-9._]`) referencing board user-named layers are
accepted. If an existing `.kicad_pcb` cannot be read or parsed for layer names,
the call refuses without writing to `.kicad_dru` (`invalid_argument` when `board`
is a directory, `malformed_file` for non-UTF-8 bytes or an unparseable
S-expression, and `file_not_found` for permission denial). Unclosed strings and
unbalanced parentheses in the existing `.kicad_dru` still return `malformed_file`.

When neither `min_clearance` nor `min_trace_width` is passed, no update is made:
the tool neither reads nor writes the `.kicad_pcb` or the `.kicad_dru`.

Callers hitting `plan_blocked` or `malformed_file` should repair the `.kicad_dru`
(for example add `(version 1)` at the top or fix the reported rule/layer) or
the `.kicad_pcb`, then retry. For `file_not_found` on an existing `.kicad_pcb`,
check read permissions and retry.

### `set_layer_constraints` writes `copperpour:*` rule names (minor release)

`set_layer_constraints` now names its generated `.kicad_dru` rules
`copperpour:{layer}:clearance` and `copperpour:{layer}:track_width` instead of
`konnect:{layer}:clearance` and `konnect:{layer}:track_width`.

When a `.kicad_dru` file already contains `konnect:{layer}:clearance` or
`konnect:{layer}:track_width` and does not yet contain the corresponding
`copperpour:{layer}:*` rule, updating that constraint on that layer replaces the legacy
`konnect:` rule in place so existing rule order and KiCad precedence are preserved.
Unrequested constraints and other layers' `konnect:*` rules are left untouched.

If a `.kicad_dru` file already has both `copperpour:{layer}:*` and `konnect:{layer}:*`
for the updated constraint, `set_layer_constraints` updates `copperpour:{layer}:*` in
place and leaves `konnect:{layer}:*` untouched to avoid duplicate rule names.

Arguments and response JSON keys are unchanged. Refusal behavior is unchanged
except that an existing `.kicad_dru` that does not lex (an unclosed quoted
string) or whose parentheses do not balance now returns `malformed_file` and
is left byte-identical, instead of appending a rule to the malformed file.
Repair the quoted string or parentheses in the `.kicad_dru` and retry.
Update any external check or `run_drc` rule filter that matches
`konnect:{layer}:clearance` or `konnect:{layer}:track_width`. Remove a leftover
`konnect:{layer}:{constraint}` rule with `delete_custom_rule` or by editing
the `.kicad_dru` file directly only when the matching
`copperpour:{layer}:{constraint}` rule exists; otherwise run
`set_layer_constraints` for that constraint first, which migrates the rule in
place.

### `set_placed_footprint_models` types busy KiCad and out-of-range indexes (patch release)

After it has identified the board, `set_placed_footprint_models` returned the
generic `handler_error` when KiCad answered `AS_BUSY` (a dialog, interactive tool
or zone fill holds the editor) or `AS_NOT_READY` to one of its board or footprint
reads, or to the edit itself when a fresh readback then showed the footprint
unchanged (#1468). It now returns `error.kind: "editor_unavailable"`, the kind it
already used when KiCad refused the board lookup, with `recovery` naming the
status, `mutation_outcome: "none"` and `retry_safe: true`. Do what
`recovery.retry_prerequisites` says, then retry. An edit whose readback cannot
show either the old or the requested model list is still
`mutation_outcome_uncertain`.

A `replace` or `remove` whose `model_index` is not below the footprint's number
of 3D models now returns `invalid_argument` naming `model_index` instead of
`handler_error`. It is refused after the revision check and before any edit is
sent. Inspect again and pass an index from the returned `models` list, or use
`append`.

Other failures and successful responses are unchanged.

### New tool `set_routing_net` (minor release)

`set_routing_net` (`pcb_copper`) assigns an existing non-empty board net (`net`) to
existing tracks, arcs and vias on the board open in KiCad, selected as
`set_routing_lock` and `delete_routing` select them: by `uuids`, by `nets` or with
`all: true`, optionally narrowed by `item_types` (`track`, `arc`, `via`). It runs as a
dry run by default; applying requires that dry run's `plan_revision` as
`expected_plan_revision`. The apply runs in one checked KiCad commit and undo step, reads
back every selected item by UUID, preserves lock state and all non-net properties, and
never saves or refills zones (`refill_required_before_drc: true` when copper changes).

Items already on `net` are counted in `already_on_net_count` and left out of the update
while still bound into `plan_revision` and post-commit readback; applying when nothing
needs to change checks for an unresolved commit (`check_staged_read`) and returns
`unchanged: true` without opening a commit. Requested source nets with no track, arc or
via of any kind are listed in `nets_without_routing`, and the response summarizes the
changed items' prior nets in `previous_nets` and `locked_changed_count`. UUIDs match in
either case.

It refuses before any change stays applied:

| Condition | Error kind |
| --- | --- |
| `net` is empty, whitespace-only, unknown on the board, or has netcode 0 | `invalid_argument` (`field: "net"`) |
| A selected item whose net would change is locked (or of unknown lock state) and `include_locked` is not true | `plan_blocked` with `reasons` |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, target net (different net requested, or netcode changed / net removed inside the commit), `include_locked`, selector (`uuids`, `nets` or `all`, and `item_types`) or selected items changed since the dry run | `stale_target` |
| KiCad stores changed items on another net while preserving all other properties, and a second verified commit restores the originals | `plan_blocked` naming each overridden item |

If the commit, drop, readback or restoration cannot be confirmed, or if readback shows a
non-net property or an already-on-net item changed, the call returns
`mutation_outcome_uncertain` naming the affected UUIDs to inspect before retrying. An
unresolved prior commit blocks applies (including no-op applies) with
`ipc_outcome_unknown`.

### `set_symbol_graphics` writes texts; `get_symbol_info` lists a text's bold, italic and justify (minor release)

Issue #1042. `set_symbol_graphics` now takes a `text` item in `append` and `replace`,
in the form `get_symbol_info` lists: `text`, `at` (`{x, y}`, millimetres, y up),
`rotation` (degrees), `font_size_mm` (`{height, width}`), and optional `bold`,
`italic` and `justify` (`left` or `right`, `top` or `bottom`, or one of each, such
as `"left top"`). A replace can move, turn, resize or retext a text by its index.
The angle is written in KiCad's whole tenths of a degree and listed so: `22.55`
becomes `22.6`.

An appended text goes after the unit's shapes and texts, before its text boxes and
pins. An append takes shapes or texts, not both: a call with both is refused as
`invalid_argument` on `graphics` before writing; append the others in a second
call. Shapes still go after the unit's shapes, before its texts. A replace writes
the new item where the old one was, whatever its kind, as before.

`get_symbol_info` now lists `bold: true`, `italic: true` and `justify` on a text
item when the file has them, including the bare `bold` and `italic` of KiCad 6 and
7 libraries. `copy_symbol` and `derive_symbol`, which answer with the symbol as
`get_symbol_info` reports it, list them too. A text without them is listed as
before.

A replaced text is written with only what its item says: a font face, thickness,
colour or link it had is not kept, and nor is a private flag, which the
replace's warning names.

`get_symbol_info` now lists a private text or text box (`(text private "…" …)`)
with its own text; it listed `private` as the text before.

### `settings_launcher.py` defers type annotations for KiCad's Python 3.9 (patch release)

The KiCad PCM plugin action **Copperpour Settings** (`plugin/settings_launcher.py`)
previously evaluated the `list[str] | None` annotation on `main` at import time. On
macOS, KiCad 10 bundles Python 3.9, which lacks PEP 604 runtime union syntax and exited
with `TypeError: unsupported operand type(s) for |: 'types.GenericAlias' and 'NoneType'`.

`plugin/settings_launcher.py` now enables `from __future__ import annotations` so the
launcher starts cleanly on Python 3.9 as well as newer Python releases. Users on affected
installations can upgrade the PCM package; no configuration changes are required.

### Denied document reads return `file_not_found` (patch release)

The shared saved-file readers now return `file_not_found` with `error.path`
and `error.absolute_path` instead of a reportable `handler_error` when read
permission is denied or another program blocks read sharing on Windows. This
includes optional reads: only a missing file counts as absent.

Check `message` before creating a file. If the file exists but cannot be read,
fix read permissions or close the program holding it and retry. If access to
the parent directory is denied, check the path and permissions first.

`import_jlcpcb_part` stops if deleting the old symbol fails. A symbol absent
from a readable library still imports normally. If deletion returns
`mutation_outcome_uncertain`, reload the library to see whether the old symbol
remains. If deletion succeeded but the next read is denied, `message` names the
removed symbol and library. Inspect the library before retrying.

A denied read of the footprint to replace can follow a successful symbol
write. Inspect `imported.symbol_path` before retrying.
`imported.footprint_path` is null in this case, `error.path`
names the unreadable file and placement has not started. A denied read
while attaching a model still carries the model recovery details.

If `apply_template` has already placed parts and a net's wiring step cannot
read the sheet, check `connections_unresolved` when final verification
succeeds. Finish the missing connections rather than placing the parts again.

Closed-board placement and mounting-hole insertion now distinguish the
document read from lock and writer errors. A `NotFound` or `InvalidData`
I/O error at those other stages no longer implies a missing or malformed
board. A failed readback after replacement still requires inspection before
retrying.

### The Specctra round trip hands a project's custom rules to Freerouting (minor release)

`export_specctra_dsn` no longer refuses a `.kicad_dru` with a rule a route could break:
`custom DRC rules are not carried to the router, so Copperpour cannot vouch for routes
against them: <path> (rule '<name>' has a '<type>' constraint, which a route can break)`.
The DSN still carries none of its rules. The export lists them in a new
`custom_rules_for_router` array and records them, with the file's SHA-256, under
`custom_rules_for_router` in the reverse manifest. `custom_rules_not_carried` still lists
the rules of a file whose every rule binds only pads, as before. A file that does not
parse is still refused, `plan_blocked`, and its message no longer ends "For valid rules
the router cannot carry, route in KiCad." This holds for every `native_bridge_mode`.

`route_specctra_dsn` uploads the project's rules file, the `.kicad_dru` named like the
`.kicad_pro` it reads, unchanged, when the Freerouting JAR lists `upload_job_kicad_file`;
Freerouting reads it as the job's rules. A file whose every rule binds only pads is
uploaded too. Freerouting 2.6.0 and earlier do not list the tool
(freerouting/freerouting#1278 adds it). With a JAR that does not:

- a file with a rule a route could break is refused before a job is created:
  `plan_blocked`, `this Freerouting cannot take the custom rules file <path> ...`. Route
  with a Freerouting that lists the tool, or route in KiCad. A DSN written by KiCad's own
  exporter for such a project was routed without its rules before; it is now refused too.
- a file whose every rule binds only pads is not sent, as before, and is named in
  `project_rules.not_applied`.

A rules file that does not parse is refused before Freerouting starts, whatever the JAR,
as the export refuses it: `plan_blocked`, `the custom rules file <path> does not parse:
<fault>`; one that is not UTF-8 is `malformed_file`. As in the export, the check knows no
board layer names, so a rule naming a renamed layer, or holding a text variable, is one
that does not parse. With no project read, no rules file is read either. `project_rules`
in the answer gains `custom_rules_path`, the file found, or null. A file Freerouting
cannot read ends the call with Freerouting's answer, before the job starts.

The reverse manifest moves to schema 10, which every export now writes. A Copperpour
release from before this change refuses a schema 10 manifest: export and import with the
same release. A manifest of an earlier schema still imports. `plan_specctra_ses_import`
and `apply_specctra_ses` refuse a session once the recorded file has changed or is gone
(`stale_target`), and the candidate DRC checks every rule under it.

### `plan_specctra_ses_import` and `apply_specctra_ses` type manifest, session and stale-board refusals (patch release)

`plan_specctra_ses_import` and `apply_specctra_ses` returned a generic `handler_error`,
captured as an issue report when issue reporting was on, when they refused the reverse
manifest, the session or the board they were given (#1621). These are now typed refusals,
and nothing is applied:

- A manifest that is malformed or that the import cannot use (an unsupported schema, a
  padstack named twice, recorded custom rules, pins that do not match the board it was
  exported from) returns `malformed_file` with the manifest as `path`.
- A session that does not parse or does not fit its manifest (a moved component, an
  unknown net, a route through a keep-out) returns `malformed_file` with the session as
  `path`.
- A manifest the live board or its project no longer matches (another revision or board,
  changed locked routing or zones, a changed or missing custom rules file) returns
  `stale_target` with the board as `target`.

Each `reason` is the refusal's text as before, and each message is "Specctra SES import
refused: " and that text. A live board whose text does not parse, or one that changes
during the call, still returns `handler_error`. Successful responses are unchanged.

### The Specctra round trip accepts slots, offset copper and shared drills (minor release)

`export_specctra_dsn` no longer refuses a through-hole pad with an oval drill (a slot):
`unsupported through-hole pad <reference>-<number>: oval drill`. The pad's copper is
written as for any other through-hole pad, as KiCad's own Specctra exporter writes it; the
DSN has no drill, round or oval, so the router sees the copper alone. This holds for every
`native_bridge_mode`, and `plan_specctra_ses_import` and `apply_specctra_ses` read such a
board.

- **Offset copper.** A pad whose copper is shifted off its hole (KiCad files the offset
  inside the drill, for a surface-mount pad too) is exported with the copper shifted, as
  KiCad's exporter writes it, and pads that differ only by the offset have padstacks of
  their own. Before, the copper was centred on the hole: export again a board with offset
  pads, and do not route from a DSN written earlier. Native adoption compares the shifted
  copper. A drill, or a slot, that does not lie strictly inside the shifted copper, judged
  against its shape (a circle, an oval, a rounded rectangle or a rectangle; a custom pad
  by its anchor), is refused as one as wide as its copper is: `pad <reference>-<number>
  drill <d> um with its copper offset <x> x <y> um does not lie inside its copper` (`slot
  <x> x <y> um` for a slot).
- **Pads of one copper with different drills.** KiCad names a padstack by its copper, so
  its DSN has one padstack for them; the Rust writer now does the same, and the native
  bridge no longer refuses such a board with `KiCad native DSN gives one padstack '...'
  to pads that the Rust export keeps apart: ...`. This includes custom-shape pads of one
  copper with different drills, which were refused before. The reverse manifest records
  each pad's drill on its pin (`drill_um`: the drill's diameter, or a slot's shorter side;
  nothing in the import reads it) and no longer on a pad's padstack, where only a via's
  remains. A native padstack name that two manifest entries of different geometry would
  share is still refused at adoption.
- **Non-plated slots.** A non-plated oval drill is a keep-out of its oval in the DSN
  image, a `path` as wide as the shorter side plus twice the board's hole clearance, as a
  non-plated round hole is a keep-out circle. KiCad's own DSN covers a slot only as a
  circle of the drill's x size on a circular pad, so native adoption refuses a board with
  one: `KiCad's native DSN has no keep-out for the non-plated slot of <reference>; export
  it with the Rust writer`. `require` is blocked with `plan_blocked`, and `prefer` falls
  back to the Rust writer. The manifest's hole carries `drill_length_um` and
  `drill_direction_degrees` for a slot, and the import checks them against the board.
  Still not covered: a round non-plated hole on a pad that is not circular is adopted with
  no keep-out in KiCad's DSN, as before this change.

The reverse manifest moves to schema 9: `drill_um` on each pin, `offset_x_nm` and
`offset_y_nm` on a padstack, `drill_length_um` and `drill_direction_degrees` on a hole. A
Copperpour release from before this change refuses a schema 9 manifest: export and import
with the same release. A manifest of an earlier schema still imports.

A slot's clearance to other copper is checked by the candidate DRC of `apply_specctra_ses`
under the project's rules, as a round hole's is.

### `set_board_stackup` accepts mask and silkscreen materials (minor release)

Existing calls need no changes. On a closed board, `solder_mask` now accepts
`material`, `epsilon_r` (positive) and `loss_tangent` (zero or positive).
`silkscreen` also accepts `material`. Custom names are allowed.

Each setting applies to both enabled sides. Omitted fields keep each layer's
values. When a mask gains a material and has no electrical values, KiCad's
defaults are 3.3 for εr and 0 for loss tangent.

If you supply either number and any enabled mask layer lacks a material,
the tool returns `invalid_argument` without writing. Supply `solder_mask.material`
in the same call so KiCad keeps the numbers.

### Live placements refuse pad outlines that miss the pad (patch release)

After a flip, KiCad can return a pad's old copper outline even on its new layer.
If the outline misses the live position of a centred pad, `move_component`,
`rotate_component`, `set_component_placements`, `align_components`, `repeat_layout`
and `transform_pcb_items` now return `plan_blocked` before writing. This includes
previews and, where supported, `allow_copper_conflicts: true`. That option only
overrides conflicts the check could identify. Save the board and reopen it in
KiCad before retrying. Saving alone may leave the old outline in use.

This check cannot detect stale outlines for off-centre pads or when the old
outline still covers the pad's position. A second `flip_component` can also
detect stale padstack presence, as before.

### A symbol `lib_id` whose library is a path no longer resolves through the install (patch release)

A `lib_id` library nickname names a library table row. After the library
tables, symbol lookups also tried `<nickname>.kicad_sym` and
`<nickname>.kicad_symdir` in KiCad's installed symbol directories. A nickname
such as `../libs/MyParts` or `/home/me/libs/MyParts` could therefore name a
library anywhere on disk (#1591). The install lookup now requires one normal
path component and rejects `/`, `\`, `:` and NUL on every platform. Exact
library table matches still work. Placement validates units against the
embedded definition when the schematic already has one.

Where such a `lib_id` resolved only through the install, it is now refused as a
library that does not resolve. Without a global `sym-lib-table`,
`add_schematic_component`, `replace_component`, `apply_template`,
`add_power_symbol` and `batch_add_power_symbol` return the existing
`plan_blocked` "Could not resolve or prepare library symbol" refusal before
writing. `batch_place_components` reports that entry as `plan_blocked` in
`failures` and still places the other entries, and
`update_symbols_from_library` lists it under `errors` and still refreshes the
others. With or without a global table, `get_symbol_info` returns
`file_not_found` and `copy_symbol` returns `invalid_argument` on `lib_id`.

Register the library with `register_symbol_library` and use its nickname, or
pass `library_path` and `symbol_name` to `get_symbol_info` or `copy_symbol`.

### `update_pcb_from_schematic` carries exclude from position files (minor release)

`update_pcb_from_schematic` now sets a footprint's exclude from position files
from its symbol, as KiCad's Update PCB from Schematic does, beside DNP and
exclude from BOM. A footprint that differs from its symbol only in this flag is
planned as an update, and each planned `add` and `update` lists
`exclude_from_pos_files` next to `dnp` and `exclude_from_bom`. On a board synced
by an earlier version, the next dry run plans an update for every footprint
whose symbol has `in_pos_files no` but whose footprint lacks the flag, or the
other way round.

A multi-unit symbol whose units disagree on `in_pos_files` is refused like one
whose units disagree on board, BOM or DNP. `edit_component`'s warning about a
linked footprint now names `exclude_from_pos_files` too, since the next sync
sets it from the symbol again.

### `transform_pcb_items` keeps groups through undo on KiCad 10.0.9 and reports a dropped grouped commit as uncertain (minor release)

On KiCad 10.0.9, one undo after a grouped transform dropped footprints and
member groups from their groups. Grouped transforms now keep every group and
member through one undo on KiCad 10.0.9 as on earlier supported versions.

When a commit that sent a group is dropped, for example after KiCad refuses an
item or replies late, the tool now returns `error.kind:
"mutation_outcome_uncertain"` with the target and group UUIDs, instead of
`plan_blocked` or `ipc_batch_recovered`. KiCad's rollback can leave group
members outside their groups even when the board text reads as before. Check
those groups in KiCad before retrying. Transforms that touch no group are
unchanged.

### Live PCB writes wait for unresolved KiCad commits (patch release)

After an uncertain commit, Copperpour remembers the pending transaction across
tool calls in this process. This includes a publish or drop whose reply does
not decode as an `EndCommitResponse`. A later write on the same IPC endpoint
can now return `ipc_outcome_unknown` instead of joining the old commit or
reporting a generic failure. A missing or unreadable `BeginCommit` ID also
leaves the transaction uncertain. Unexpected malformed replies can still
produce a local issue report.

Inspect the live board and reconcile staged or applied changes before deciding
what to repeat. A new commit on the same board retries a drop only if KiCad
explicitly refused the drop as busy. A failed connection before sending that
retry leaves it pending. A lost reply does not authorize another drop.

A successful new `BeginCommit` or a changed KiCad instance token establishes
that the old commit is no longer open. If the `BeginCommit` reply is lost or
lacks a usable token, the first token seen afterwards cannot prove a restart.
Neither a fresh commit nor a restart proves whether the old changes landed.
Copperpour never replays the original batch or tries to drop an uncertain publish.

Reads remain available for inspection. They can show unpublished edits.
If an edit used board data read while a commit was unresolved, the client
refuses it even after cleanup. This includes edits that appear unnecessary
only because the board shows the requested state or hides a target before
rollback. For example, `flip_component` cannot confirm the requested side
from such a read. `update_footprints_from_library` and
`repair_corrupted_footprints` still allow previews but cannot confirm an
empty plan on apply. Tools that read the board before committing cannot send
a fresh `BeginCommit` while a non-busy commit remains unresolved; start a
fresh tool call once the earlier commit is resolved (after busy-drop cleanup
or reconciling unsaved work and restarting KiCad). Embedders should use a
new IPC client.

## v0.20.0

### `add_layer` adds inner copper in pairs and refuses an odd copper count (minor release)

`add_layer` added inner copper one layer at a time, so `In1.Cu` on a two-layer board left
three copper layers (#1426). KiCad 10.0.8 loads that board once and saves all three into
its copper run, and then cannot load what it saved: "3 is not a valid layer count". A call
that adds copper is now refused as `invalid_argument` on `layer_name` (or `layer_names`)
when the board would be left with an odd copper count. The message names the count and,
when one inner layer is all that is missing, that layer. Nothing is written.

The new `layer_names` argument, used instead of `layer_name`, adds several layers in one
write, for example `["In1.Cu", "In2.Cu"]` to go from two copper layers to four. Each name
gets the checks `layer_name` has, `layer_type` applies to each, and they are written
together or not at all. Its answer is `added_layers`, with each layer's `name`, `id` and
`type`. `layer_name`'s answer is unchanged; giving both arguments is refused. The schema
now requires only `board`, since either argument names the layers; a call with neither is
refused as before. A pair takes one `layer_type`, so two inner layers of different types,
such as `In1.Cu` as `power` and `In2.Cu` as `signal`, can no longer be added.

Inner copper must also be `In1.Cu`..`In<N-2>.Cu` without a gap. `In3.Cu` and `In4.Cu` on a
two-layer board are refused: KiCad loads them, but its Board Setup enables `In1.Cu` and
`In2.Cu` in their place when it applies the layers.

New copper is written into the leading copper run before `B.Cu`, where KiCad writes it;
before, it went after the last layer of the table. On a board an earlier `add_layer`
left with three copper layers, adding the missing layer repairs it, and its appended inner
layer moves into the run. A call that adds no copper is checked and written as before,
after the last entry, whatever copper the board has. A call that adds copper to a board
whose table names a copper layer twice is refused as `malformed_file`, and nothing is
written: in the copper run KiCad counts both entries. KiCad loads a repeat past the run,
but saves a repeat in the run once, into a file it cannot open again.

As a last check before it writes copper, `add_layer` reads the copper run of the layer
table it is about to write as KiCad 10.0.8 reads it, by type: the leading entries of a
type KiCad counts as copper. The run must be every copper layer of the table, each once
with a copper type, an even count, `F.Cu`, `In1.Cu`..`In<N-2>.Cu`, `B.Cu`, and must hold
every layer the call adds. A table that fails it is refused as `plan_blocked` and nothing
is written: for example one whose `In1.Cu` is typed `user`, which KiCad cannot load at
all. Other entries of the table are not checked here.

### `add_layer` writes the id and type KiCad gives the layer (patch release)

`add_layer` wrote every layer under the first id from 1 to 30 the board left free, and
typed it `signal` unless told otherwise: on a two-layer KiCad 10 board, `User.1` became
`(4 "User.1" signal)`, where KiCad writes `(39 "User.1" user)`. It now writes the id KiCad
10 gives the name, and `layer_type` defaults to `signal` on copper and `user` on any other
layer. The response's `id` and `type` are what was written.

A type KiCad does not write for the layer is refused as `invalid_argument` on
`layer_type`: copper takes `signal`, `power`, `mixed` or `jumper`, `User.1`..`User.45`
take `user`, `front` or `back`, and the other layers `user`. A layer already in the table
is refused as `invalid_argument` on `layer_name`; it used to be written a second time. So
is `Rescue`, which KiCad loads and drops at its next save. The `plan_blocked` refusal for
ids 1 to 30 all in use is gone.

KiCad does not read the ids in the table, so a board written before loads as it did, and
KiCad's next save gives its layers their ids.

### `add_zone` refuses non-copper layers, invalid arguments, and unusable boards by kind (minor release)

`add_zone` and its alias `add_copper_pour` now validate copper-only layers, zone
arguments, and saved-board reads before writing or calling KiCad, returning typed
errors instead of generic `handler_error` or silently falling back to defaults:

- **Non-copper `layer`:** passing a non-copper board layer such as `F.SilkS` or
  `Edge.Cuts` now returns `invalid_argument` on `layer` before touching KiCad or the
  saved file. On a live board, an absent-layer refusal now lists only enabled copper
  layers. Pass an enabled copper layer such as `F.Cu`, `B.Cu`, or `In1.Cu`.
- **Zone numeric, metadata, and polygon arguments:** invalid `clearance` (negative,
  non-number, or outside KiCad's `±2147 mm` board range; `0` remains valid),
  `min_width` (`<= 0`, non-number, or out of range), `priority` (negative, fractional,
  non-number, or above `u32::MAX`), non-string `pad_connection` or `name`, out-of-range
  `points[i].x`/`points[i].y`, and zero-signed-area (collinear, coincident, or
  self-cancelling) `points` polygons now return `invalid_argument` naming the offending
  field. Correct the argument and retry.
- **Missing or malformed saved board (file fallback):** when no live KiCad holds the
  board, a missing `.kicad_pcb` now returns `file_not_found`, and a non-UTF-8 file,
  malformed S-expression, or non-`kicad_pcb` document returns `malformed_file` instead
  of `handler_error`, leaving the file untouched. Verify the board path or repair the
  saved board file before retrying.

### `add_zone` refuses a busy KiCad and an absent layer by kind (minor release)

On a live board, `add_zone` (and its alias `add_copper_pour`) used to return a generic
`handler_error` in three cases a caller can act on. Each now has its own answer:

- KiCad answers the zone's `CreateItems` with `AS_BUSY` (an interactive tool, a dialog
  or a zone fill holds the PCB editor): `plan_blocked` with `error.operation` `zone`,
  the reason in `error.reasons`, and `recovery.evidence.status` the KiCad status. KiCad
  created nothing. Finish or cancel what holds the editor, then retry. This refusal is
  no longer captured as an issue report.
- KiCad creates the zone but answers the refill after it with `AS_BUSY`: the call
  succeeds with the new `zone_id`, `zones_refilled: false` and a `warning` to run
  `refill_zones` once KiCad is free. Do not add the zone again.
- `layer` is not enabled on the board, such as `In1.Cu` on a two-layer board:
  `invalid_argument` on `layer`, listing the enabled layers, before anything is sent.
  KiCad used to reject the zone as a generic item rejection.

A KiCad that is still starting is unchanged: it answers every request with
`AS_NOT_READY`, including the board lookup before `CreateItems`, so `add_zone` still
returns a reported `handler_error`, as other tools that write to a live board do.

### `apply_specctra_ses` reports schematic parity that did not run as `null` and not clean (minor release)

When the candidate DRC reported that kicad-cli did not run the schematic parity
test, for example because kicad-cli found no root schematic for the board it
checked, `apply_specctra_ses` still reported
`drc.schematic_parity_violations: 0` and could report `drc.clean: true`.

Now `drc.schematic_parity_violations` is `null` in that case, the new
`drc.schematic_parity_diagnostic` says why when the reason is known (it is
`null` when parity ran), and `drc.clean` is `false`. `drc.clean` is `true` only
when there are no DRC errors or reported unconnected items and parity reported
zero findings. Parity that did not run does not on its own fail the import:
`success` stays `true` and the routes and the candidate are kept.

Callers that read `drc.schematic_parity_violations` as a number must accept
`null`.

### `transform_pcb_items` keeps a board polygon's repeated closing point (patch release)

A board-level polygon, outside any footprint, whose last point repeats its first lost that
point when `transform_pcb_items` moved it (#1362). KiCad 10.0.8 sends such a polygon,
loaded from the board file, closed with every point, and drops the point when it receives
the polygon back closed. KiCad still moved the polygon, but the read-back held one point
fewer than the plan, so the tool reported `mutation_outcome_uncertain`, and a board saved
afterwards held the polygon without the point. The shape itself was the same.

`transform_pcb_items`, the only tool that sends a board-level graphic back to KiCad, now
sends each outline or hole whose last point repeats its first marked open, as footprints
are sent since #1326. KiCad keeps the point, and the saved board holds the same points as
before. The plan holds the same open outline, so such a move is `complete`, undoing a
batch after KiCad renets copper is proven rather than uncertain, and a transform that
moves nothing is still `unchanged`.

### `calls.jsonl` honors `COPPERPOUR_STATE_DIR` and rotates at 10 MiB (patch release)

The per-call JSONL log reported by `server_stats` (`log_path`) now honors
`COPPERPOUR_STATE_DIR`:

- When `COPPERPOUR_STATE_DIR` is set to an absolute path, the server writes to
  `<COPPERPOUR_STATE_DIR>/logs/calls.jsonl` instead of the platform user state
  directory (`~/.copperpour/logs/calls.jsonl`,
  `~/Library/Application Support/copperpour/logs/calls.jsonl`, or
  `%APPDATA%\copperpour\logs\calls.jsonl`).
- When `COPPERPOUR_STATE_DIR` is set to a relative path, file logging is disabled
  (`server_stats` omits `log_path` and startup logs a warning) rather than falling
  back to the user's home directory. Set `COPPERPOUR_STATE_DIR` to an absolute path
  or unset it to restore file logging.
- When appending a record would push `calls.jsonl` past 10 MiB, Copperpour rotates
  the file to `calls.jsonl.1` (replacing any prior backup) before writing the new
  record. Tool calls continue normally if rotation fails.

No changes are required for callers that do not set `COPPERPOUR_STATE_DIR`. Tools
or scripts that read `calls.jsonl` directly should check `server_stats.log_path`
and include `calls.jsonl.1` if they need records from before the latest rotation.

### `update_pcb_from_schematic` and `apply_specctra_ses` check the new board under the project's rules and schematic on Windows (minor release)

On Windows, the DRC that `update_pcb_from_schematic` runs after an acknowledged
apply, and the candidate DRC of `apply_specctra_ses`, checked the new board on
its own. The project's rules did not apply (`drc.project_rules_applied: false`),
`skip_creepage` had no effect, and KiCad did not compare the board with the
project's schematic. An acknowledged apply there was therefore always
`isError: true` with `outcome.status: "partial"`.

Now kicad-cli checks a copy of the board in a temporary directory that also
holds copies of the project's `.kicad_pro` and `.kicad_dru` when they exist,
and of its root schematic with every sheet file where KiCad looks for it, as it
does on Linux and macOS through symbolic links. `drc.project_rules_applied` is
`true`, the project's netclasses and custom rules apply, `skip_creepage` leaves
out the project's creepage constraints, and parity runs against the project's
schematic. An acknowledged apply with nothing else wrong no longer reports an
error and its `outcome.status` is `"complete"`. The check writes nothing in the
project directory, and the temporary directory is removed when it ends.

When the schematic hierarchy cannot be copied as KiCad loads it, the schematic
is left out and parity is reported as not run, with a diagnostic that names the
reason. This covers missing, unreadable, or invalid schematic files, unresolved
text variables such as `${KIPRJMOD}`, relative sheet paths outside the project,
and formats older than KiCad 7. A sheet named by an absolute path is read where
it is. The copy holds no footprint library table, so KiCad's library checks
there still use only the global libraries, as before.

### `compare_schematic_layout` checks pin nets of the selected body style (patch release)

When it compares a sheet against a baseline, `compare_schematic_layout` now
takes the pins for its net check from each placed symbol's selected body style
only, as KiCad does. On a symbol with a De Morgan or other alternate body
style, a pin that only the unselected style draws is no longer named as lost
or gained, and can no longer block the comparison on its own. For example,
deleting the wire at one input of a dual op-amp whose De Morgan style swaps
its inputs now reports `would lose [IC1 pin 2]` instead of
`would lose [IC1 pin 2, IC1 pin 3]`. Every tool that checks its result with
the same comparison reads pins the same way, such as `preview_block_placement`,
`preview_block_order`, `move_region` with `include: "all"`,
`rotate_schematic_component` with `autoplace_fields` and
`autoplace_schematic_fields`, so it can accept a change that only such a pin
would have refused. The score terms, arguments and response fields are
unchanged.

### `compare_schematic_layout` blocks a cut in the bus between sheet pins (patch release)

When it compares a sheet against a baseline, `compare_schematic_layout` now
also compares which bus-named hierarchical sheet pins and bus labels (names
such as `D[0..1]`) the sheet's drawn buses join, through bus segments,
junctions and same-named bus labels. A candidate in which two of them are no
longer joined, or newly joined, returns `blocked` with a reason such as `the
bus of [sheet … pin D[0..1], sheet … pin D[0..1]] would lose [sheet … pin
D[0..1]]`. Before, only wires were compared, so none of these were blocked: a
bus cut between two sheet pins, or between a hierarchical label and a sheet
pin, could return `unchanged`. For an edit to be accepted, keep the bus
continuous or join its pieces with same-named bus labels.

The check follows drawn bus geometry, not bus members. KiCad can still join
a cut bus by member name, for example through a sheet pin's own name or a bus
entry to a same-named net on the sheet, so such an edit may be blocked
although KiCad keeps the net. A sheet pin that a bus passes through without
ending on it is not treated as joined to that bus unless a junction marks it.

`plan_schematic_cleanup`, `apply_schematic_cleanup`,
`autoplace_schematic_fields`, and the `autoplace_fields` option of
`add_schematic_component`, `batch_place_components` and
`rotate_schematic_component` check their candidates with the same comparison.
The score terms, arguments and response fields are unchanged.

### `compare_schematic_layout` ignores the saved order of differently named sheet pins (patch release)

The layout comparison now matches a hierarchical sheet pin by its sheet and
name, not by its place in the sheet's saved pin list. A parent sheet whose
differently named pins are only listed in a different order, for example
after a pin was deleted and re-imported, no longer returns `blocked` with
"the move changes which pins the sheet places". Pins that share a name are
still matched in their saved order. When pin connectivity can be compared,
a sheet whose pin names differ between the two snapshots still returns that
reason. The response fields and arguments are unchanged.

### `compare_schematic_layout` names a join between parts of split nets (patch release)

The layout comparison read each baseline net through its first pin. When nets
split and parts without their net's first pin joined, it reported the losses
but not the new connection. It now checks every part of each baseline net and
reports a gain for each part that takes pins from another net. A gain line
lists only the pins of the part that gains, for example
`the net of [R2 pin 1] would gain [R5 pin 1]`, so a gain reported for a part
of a split net names fewer pins than before. A net that gains pins without
splitting is reported as before. Loss and rename lines are unchanged.

The verdict was already `blocked` and does not change. `move_region` with
`include: "all"`, `plan_schematic_cleanup`, `apply_schematic_cleanup` and
`preview_block_placement` share this comparison, so their net-change reasons
and blockers can gain these lines or name fewer pins in a gain line. Which
moves, cleanups and placements they refuse does not change. Arguments and
response fields are unchanged.

### `get_component_list` takes `references` and `sheet_name`, and names each row's sheet (minor release)

Each row of `get_component_list` now carries `sheet_name`: the path of the sheet its
footprint's symbol is on, as `update_pcb_from_schematic` gives it (`/`, `/child/`,
`/child/grandchild/`), or null for a footprint with no symbol. Rows stay in board order.
Two optional arguments narrow the list. `references` lists only the footprints named,
every footprint a shared reference names, and refuses a reference not on the board.
`sheet_name` lists the footprints on that sheet and on every sheet below it, never one
with no symbol; a path given without its closing `/` is read with it, and a sheet no
footprint is on is refused. Given both, a footprint must meet both. Each refusal is
`invalid_argument`.

### `get_component_pads` takes `pad_numbers` and `nets`, and `score_placement` takes `references` and `sheet_name` (minor release)

`get_component_pads` ([#1450](https://github.com/Copperpour/Copperpour/issues/1450)) lists
only the pads that meet `pad_numbers` and `nets`, when given: every pad with a listed
number, those sharing one included, and every pad on a listed net. Given both, a pad must
meet both, and a number and a net that meet on no pad list none. `pad_count` counts the
pads listed. A number no pad of the footprint has, or a net none of its pads is on, is
refused.

`score_placement` scores only the footprints that meet `references` and `sheet_name`,
when given. `sheet_name` takes those whose `sheetname` is that sheet or one below it,
never a footprint with none; a path given without its closing `/` is read with it. A
reference not on the board, or a sheet no footprint is on, is refused. Each footprint
chosen is checked against the whole board: a courtyard overlap counts when either part is
chosen, and a chosen capacitor is judged against any IC. Each finding is about a chosen
part, and `footprints_scored` counts the chosen parts; `footprints_skipped` and the
outline stay the board's, and an `edge_mounted` reference not chosen is not checked. A
saved board that holds a footprint's sheet only as a `Sheetname` property is read with
that footprint on no sheet.

Each refusal is `invalid_argument`. Without the new arguments, both tools answer as
before.

### Copper check follows a footprint flipped on the live board (patch release)

Immediately after `flip_component` flips a footprint on a board open in KiCad
10.0.8, KiCad's padstack-presence answers still name the layer the footprint
came from, until the board is saved and reloaded. The copper check behind
`move_component`, `rotate_component`, `set_component_placements`,
`repeat_layout` and `transform_pcb_items` trusted those answers, so in that
window it tested the flipped pads on their previous side: `copper_check`
reported false conflicts there and could miss real overlaps on the new side
(#1287).

The check now reads each pad's layers from its own padstack, as KiCad reports
them, and distrusts a presence answer that contradicts them. In that window
`copper_check.coverage.layers` and `conflicts` therefore change to the side
the footprint now occupies; on a board whose presence answers agree with the
padstacks, results are unchanged. A layer a pad does not list is no longer
tested on the strength of a missing or unknown presence answer alone. No
arguments or response keys change, and saving and reloading the board between
`flip_component` and a move is no longer needed for a correct check. Nothing
needs to change in calls; a caller that allowed conflicts it saw only in that
window should re-run the check.

### `COPPERPOUR_HOME` overrides the home directory (minor release)

The new environment variable `COPPERPOUR_HOME` names the home directory Copperpour
uses in place of the account's, on every platform (#1217). Client profiles such as
`~/.claude`, their install records, the per-user configuration and state on Linux,
and the KiCad files looked for under the home directory on macOS and Linux then come
from there. On Windows it is the only way to redirect the home directory, since
`HOME` is ignored there. A relative value gives no home directory, so per-user paths
report it as unknown, instead of falling back to the account's. Issue reports scrub the
account's own home as well as the override. Unset or empty, nothing changes. See
[Override the home directory](CONFIGURATION.md#override-the-home-directory).

### Add `copy_symbol` (minor release)

`copy_symbol` (toolset `library_maintenance`) copies a library symbol, drawing, units
and pins included, into a `.kicad_sym` library under a new name, as KiCad's symbol
editor Save As does (#835), by default without flattening. The source is `lib_id`,
resolved through the symbol library tables as `get_symbol_info` resolves it (optional
`project_dir`), or `library_path` plus `symbol_name`; the target is
`target_library_path` and `name`. These field arguments of `set_symbol_properties` are
applied to the copy after it is made: `reference_prefix`, `value`, `footprint`,
`datasheet`, `description`, `keywords`, `fp_filters` and `fields`. So an explicit `value`
wins over a Value that follows the name. Its other arguments, such as `field_placements`
and `field_order`, are not taken.

The copy's unit blocks take the new name, and its Value too when the source's Value is
its name. A derived source keeps its parent within one library; into another library
its parent chain is copied along under the parents' own names. With `flatten: true`,
a derived source is written as one root symbol, as Save As with Flatten writes it:
the root's drawing, with the fields, keywords and footprint filters the chain sets
(`LIB_SYMBOL::Flatten`). Its attributes are those of the source's parent, which are the
defaults (nothing excluded) when that parent is itself derived. Its Value is the one the
chain sets, renamed only when the source's Value is its name. A mandatory field named
in another case, such as `value`, is read as KiCad reads it and written under its
canonical name. A derived symbol in the chain with embedded files or other clauses of
its own, a custom field at a position KiCad's coordinates cannot hold, a symbol with one
mandatory field twice, and a root without KiCad 10's five mandatory fields, are refused
for flattening (`plan_blocked`).

Refused before anything is written: a name the target already has, for the copy or a
parent; a source library of another format version (`plan_blocked`); a source symbol or
parent the library defines twice (`ambiguous_target`); a parent chain that loops, names a
symbol the library lacks or has an `(extends …)` without exactly one parent name, also for
a copy within one library, a library with anything after its root, and one whose header
KiCad does not read: its first item not `(version N)` with one number, or a version stated
twice (`malformed_file`); a source selector that is not a string, a path that does not end
in `.kicad_sym` and a source that is not a regular file (`invalid_argument`); and a target
that is not a regular file or is given as a symbolic link (`invalid_write_target`). None
of these refusals is captured as an issue report. The answer is the copy as
`get_symbol_info` reports it (a derived copy's pins and drawing are its root's), with the
source and target paths, `created_library`, its `parent`, the `copied_parents`, whether it
was `flattened`, and the field `changes`.

### `create_footprint` refuses an unsupported pad layer as `invalid_argument` (minor release)

The `pads[].layers` schema now lists the layers `create_footprint` writes (`F.Cu`,
`B.Cu`, `F.Paste`, `B.Paste`, `F.Mask`, `B.Mask`, `*.Cu`, `*.Mask`), the same names
`edit_footprint_pad` accepts, and needs at least one entry. Another layer, such as
`F.SilkS` or `*.Paste`, or an empty list, used to return a generic `handler_error`; it
now returns `invalid_argument` with `error.field` naming the entry, for example
`pads[0].layers[1]`, or the list, `pads[0].layers`, when it is empty. Nothing is
created. Use the listed names, or omit `layers` for the default set.

### `create_footprint` places the pin-1 dot outside the body when given (patch release)

When `body_width` and `body_height` are supplied, `create_footprint` now places the
pin-1 silk dot outside the component body and its silk outline, clear of all pads, so
the assembled package does not cover it
([#966](https://github.com/Copperpour/Copperpour/issues/966)). In v0.18.0, the default
pin-1 dot moved from outside the silk outline to inside the fabrication outline; when
no body dimensions are supplied, the dot remains inside the pad envelope. If no outward
position clears all pads, the dot is omitted and `pin1_marked` is `false`.

No arguments or response fields changed. Callers regenerating footprints that pass
`body_width` and `body_height` will see the pin-1 dot move outside the body.

### `create_netclass` refuses impossible track, clearance and via sizes (minor release)

`create_netclass` used to save a class with a zero track width, a negative
clearance, or a via drill as large as its via diameter. It now refuses such a
call with `invalid_argument`, naming `trace_width`, `clearance` or `via_drill`,
and writes nothing. A missing project file, KiCad holding the board or the
project, or an unreadable project file is still reported first.

The check covers the class as it would be saved: the values the call names,
the ones an existing class keeps, the defaults a new class takes, and, for a
setting a named class leaves to the Default, the Default's. A class that
already holds an impossible value is refused until the call corrects it. A
new class other than `Default` takes a 0.8 mm via diameter, so a call that
gives it a `via_drill` of 0.8 mm or more must also pass a larger
`via_diameter`.

### Custom pad polygons keep a repeated closing point (patch release)

v0.19.0's
[fix for footprint polygons](API_MIGRATIONS.md#footprint-polygons-keep-a-repeated-closing-point-in-placement-and-refreshes-patch-release)
now covers custom pads too (#1216). A custom pad's polygon primitive whose last point
repeats its first lost that point when the pad was read from the library, so the placed
footprint still differed from its library and KiCad's DRC reported
`lib_footprint_mismatch`. Of KiCad 10.0.8's stock footprints,
`Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm` has four such pads. The primitive is
now read from the library or board with every point and sent open, as footprint graphics
are, by the same tools, and their replies carry the same
`lib_footprint_mismatch_until_reopen` diagnostic. Save the board, reopen it, then run DRC.

`update_footprints_from_library` compares such a pad's outline as one loop, open with
every point as sent or closed with every point after a reopen, and plans no change for
either. Closed without the repeated point, as a pad placed before this release has it, it
is a `pads` change, which the refresh repairs (#1288).

`get_footprint_info` now lists the repeated point in that pad's `custom_shape`. A
`custom_shape` given to `create_footprint` or `edit_footprint_pad` still drops it, as
`set_footprint_graphics` does for footprint graphics.

### New tool `delete_routing` (minor release)

`delete_routing` (`pcb_copper`) deletes existing tracks, arcs and vias on the
board open in KiCad, selected as `set_routing_lock` selects them: by `uuids`,
by `nets` or with `all: true`, optionally narrowed by `item_types`. It runs as
a dry run by default, and applying needs that dry run's `plan_revision` as
`expected_plan_revision`. The apply is one KiCad commit and undo step, every
deleted UUID is read back as absent, and nothing is saved or refilled.

The response gives the deleted copper per net (track, arc and via counts,
length in total and per layer) and `restore_plan`: the deleted tracks and vias
in `apply_copper`'s argument shape, so a caller can put them back. A blind,
buried or micro via keeps its type and span; a via saved before KiCad 10
(`VT_BLIND_BURIED`) is named blind or buried by its ends, as `apply_copper`
checks them. What `apply_copper` can't recreate is listed in `not_restorable`
and left out of the plan: arcs, copper on no net, and any via KiCad sent
without its padstack, of unknown type, or whose copper differs by layer. The
plan doesn't carry lock state: to lock restored copper again, call
`set_routing_lock` after `apply_copper`. Requested nets with no track, arc or
via at all, whatever `item_types` asks for, are listed in
`nets_without_routing`. UUIDs match in either case.

It refuses before any write:

| Condition | Error kind |
| --- | --- |
| A selected item is locked and `include_locked` is not true | `plan_blocked` with `reasons` |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, the request (`uuids`, `nets` or `all`, and `item_types`) or the items it resolves to changed since the dry run | `stale_target` |
| `dry_run: false` without `expected_plan_revision` | `invalid_argument` |
| The board is not open in KiCad | `wrong_document` |

A commit KiCad refuses is dropped and reported as `plan_blocked` once every item
reads back present. A refused commit after which some items are gone, a commit
after which items are still found, or one whose publish or drop KiCad does not
acknowledge, is `mutation_outcome_uncertain`, with the `uuids` to inspect
before retrying. An unacknowledged publish is never rolled back blindly.

A board read inside the commit, before `DeleteItems`, that gets no usable
reply is not treated as a possible write. The commit is dropped, and once KiCad
confirms the drop the request is `plan_blocked` with nothing deleted. An
unconfirmed drop is `mutation_outcome_uncertain`: the commit may still be
open. A lost `BeginCommit` reply leaves no commit to drop, so it is uncertain
too: nothing was deleted, but the commit may still be open. A `nets` or `all`
selection whose `GetItems` reply carries no typed response, or names another
board, is refused, not read as a board without routing. The board text must
name the requested board too: before planning, a reply naming another board is
refused as `handler_error`, since KiCad shouldn't send one; inside the commit,
it drops the commit with nothing deleted.

The revision covers the request itself as well as the items it resolves to: a
reordered list is the same request, but a net added that selects nothing makes
the plan stale.

The request is resolved on the board before the revision is compared. A
previewed UUID that is gone is `plan_blocked`, even if the board also changed,
so a caller that retries on `stale_target` should stop on `plan_blocked`. The
same holds inside the commit: a requested UUID deleted by another edit after
the check drops the commit, with nothing deleted, as `plan_blocked`.

A readback row KiCad sends without an id can't show that a requested item is
gone, so the deletion is `mutation_outcome_uncertain`, not complete.

Before this, copper could be deleted only one item at a time with
`delete_trace` and `delete_via`. With `set_routing_lock`, a caller can now
prepare a board for the Specctra round trip from Copperpour: delete the copper
to re-route, lock the rest, then export. The export keeps locked straight
tracks and through vias as fixed routing. It still refuses routed arcs and
blind, buried or micro vias, locked or not.

### `delete_symbol` refuses an absent symbol or library by kind (minor release)

`delete_symbol` used to return a generic `handler_error` when `library_path` did not
exist, did not parse, or held no symbol named `symbol_name`. A missing library now
returns `file_not_found` (`error.path`, `error.absolute_path`). A library that does not
parse, a file whose root is not `kicad_symbol_lib` (a footprint or schematic named by
mistake), and a library followed by stray content such as an extra `)` return
`malformed_file`. An absent symbol returns `invalid_argument` with `error.field`
`symbol_name` and an `error.reason` naming the library, as `get_symbol_info` does, and
pointing to `list_symbols_in_library`. All three are refused before any write and leave
the library untouched. A missing or malformed `symbol_name` argument is also
`invalid_argument` on that field, so tell the two apart by `error.reason` before
treating the symbol as absent.

### Symbol placement uses only libraries KiCad's configuration enables (patch release)

Placing a symbol (`add_schematic_component`, `add_power_symbol`, `replace_component`, the
batch placements and the templates) now resolves its library as KiCad does. A library
whose row in the project's or the global `sym-lib-table` is `(disabled)` is not used, and
the last row of a nickname decides: the project's over the global one, and within one
table a later row over an earlier one or a nested table's. The winning row replaces the
others, so a symbol the project's library lacks is no longer taken from the library the
global row names. A row of a nested table KiCad cannot write, such as the stock table
under the install, is disabled when KiCad's `kicad.json` says so (`libraries.overrides`,
where KiCad's dialog stores the Active box for such a table). A disabled library is
refused also for a symbol the schematic already embeds; a library no table lists still
lends its embedded definition, as before. When a global table exists, a library neither
table lists is no longer looked up in KiCad's installed libraries; that lookup stays for a
machine without a global table. Before, such a placement succeeded, and KiCad's ERC then
reported the symbol as `lib_symbol_issues` (#918).

The refusal names the reason and the way out. A disabled library (`Library 'power' is
disabled in <path>/sym-lib-table`) is enabled in KiCad's Preferences > Manage Symbol
Libraries; `register_symbol_library` leaves an existing row as it is. A library no table
lists is registered with `register_symbol_library`, or replaced by one the project's
configuration lists. `search_symbols` takes one row per nickname, the project's over the
global one, and lists no symbol from a disabled library; the libraries of a disabled
nested `(type "Table")` row are left out everywhere. `list_footprint_libraries` reports
each library's `disabled` flag. In both library listings (`list_symbol_libraries`,
`list_footprint_libraries`), a row `kicad.json` disables also carries `disabled_by`, the
path of that `kicad.json`. Reading a symbol by `lib_id` (`get_symbol_info`, `copy_symbol`)
still finds it in a library whose row is disabled, and in the installed libraries, as
before: only placing from such a library is refused. When one table lists a nickname more
than once, such a read now tries the last row's file first, the row that decides as above;
before, it tried the first row's. The project's rows still come before the global ones.

### kicad-cli DRC reports schematic parity as not checked without a root schematic, in any KiCad language (patch release)

When the board's project has no root schematic beside the board
(`<board>.kicad_sch`, or a legacy `<board>.sch`), kicad-cli's parity test
compares nothing, exits 0 and writes an empty `schematic_parity` array.
Copperpour read that array as "not checked" only when kicad-cli also printed its
English message. With KiCad set to a language that translates it (German and
French do in KiCad 10.0.8), `run_drc`, `get_drc_violations`,
`validate_for_manufacturing`, `run_design_review` and the DRC that
`update_pcb_from_schematic` runs after an acknowledged apply reported zero
parity findings for a check that never ran.

Now, when kicad-cli writes its DRC report, an empty parity array with no root
schematic is "not checked" whatever language KiCad uses, and parity coverage is
reported as with an English KiCad:

- `run_drc` and `get_drc_violations` return `schematic_parity: null`, list it in
  `categories_not_reported` and fill `schematic_parity_diagnostic`.
- `validate_for_manufacturing` counts "DRC schematic parity was not checked" as
  an error in its verdict and `issues_count`; the listed `issues` are bounded by
  `limit`.
- `run_design_review` returns the `INCOMPLETE` verdict.
- `update_pcb_from_schematic` still applies the commit, and its reply has
  `isError: true`, a `partial` outcome and an `acknowledged_apply_unchecked`
  diagnostic.

`schematic_parity_diagnostic` now begins "kicad-cli did not run the schematic
parity test for …" instead of quoting kicad-cli's English message. Test whether
it is non-null rather than matching its text.

When the root schematic exists, an empty array is still read as "not checked"
only with kicad-cli's English message.

### `run_drc` and `get_drc_violations` name the rules KiCad stopped recording (minor release)

KiCad 10.0.6 and later keep at most 499 violations of `clearance` and of
`unconnected_items` in a DRC run, and 199 of any other rule; before 10.0.6 a run can
record more. Both tools now return `rules_at_kicad_limit`, an object keyed by rule
name, the `rule` of each finding, giving the count in the report of each rule that
reached its limit. Read that count, and every total that includes it, as a floor:
the board may break the rule more often. `{}` means no rule in the report reached
its limit. The counts in the response are unchanged.

KiCad spends the limit on excluded violations too, and its report leaves them out
by default, so a rule with exclusions can stop below its limit without being named.

### `edit_board_footprint_graphic` keeps a repeated closing point and reports the stored count (patch release)

A polygon sent to `edit_board_footprint_graphic` whose last point repeats its first lost
that point: KiCad's API dropped it, yet the reply's `points` still counted it, so the
edit looked applied while the placed footprint kept differing from its library (#1289).
Such an outline now goes out open with every point, as placement has sent footprint
polygons since v0.19.0, and KiCad 10.0.8 keeps the point. When KiCad holds the outline
that way after the edit, the reply carries the `lib_footprint_mismatch_until_reopen`
diagnostic those tools return: save the board, reopen it, then run DRC.

`points` is now the number of points KiCad holds for the graphic, read back after the
edit, rather than the number sent. If that readback fails, the call returns
`mutation_outcome_uncertain` instead of success: KiCad accepted the edit, so call
`list_board_footprint_graphics` before retrying.

### `edit_footprint_pad` names a missing, non-UTF-8 or non-file footprint, and an unusable lock directory refuses as `conflict` (minor release)

`edit_footprint_pad` now returns typed refusals for the footprint file it
cannot read, instead of a generic `handler_error`:

- A footprint path that does not exist (including one whose parent
  directory does not exist either) returns `file_not_found`
  (`error.path`, `error.absolute_path`).
- A footprint holding non-UTF-8 bytes returns `malformed_file`
  (`error.path`, `error.reason`).
- A `footprint_path` naming a directory or another non-regular file
  returns `invalid_argument` with `field: "footprint_path"` and reason
  "must name a regular file".

These refusals happen before any write, leave the file on disk untouched,
and are no longer captured as issue reports. They match what
`set_footprint_graphics`, `set_footprint_metadata` and
`set_footprint_models` already return for the same footprint file.

The shared document lock had the same two holes, and both are closed in
the writer and the shared read helpers, so every tool that reads or
writes a saved KiCad file through the lock benefits (for example
`edit_footprint_pad`, `set_footprint_graphics`,
`set_footprint_metadata` and `set_footprint_models`):

- When Copperpour's lock directory cannot be prepared — a regular file
  sits where the `locks` directory belongs, or the state root cannot be
  created — the tool returns `conflict` with the lock directory as the
  single `error.paths` entry and a message naming the
  `COPPERPOUR_STATE_DIR` remedy, instead of a generic `handler_error`
  (Windows error 183 in #1395). These refusals are likewise not
  captured as issue reports.
- The shared required/optional read helpers now classify only
  document-stage failures, so a lock-stage failure is no longer
  answered as `file_not_found` about an existing document.

Unchanged: a footprint that does not parse, has the wrong root, or holds a
malformed direct child still returns `invalid_argument` naming
`footprint_path`; a file changed between read and write still returns
`conflict`, and a replaced file that cannot be read back still returns
`mutation_outcome_uncertain`; other I/O failures (including lock-file
failures that are not lock-directory preparation) still return
`handler_error`.

Callers should branch on `error.kind`: for `file_not_found`, check the
path against the `.kicad_mod` file in the library directory; for
`malformed_file`, find and re-encode the invalid bytes as UTF-8 and
retry. Do not resave a non-UTF-8 footprint in KiCad without checking the
diff: KiCad 10.0.8 loads it and silently drops the text holding the
invalid byte. For a lock-directory `conflict`, remove the file occupying
the lock directory named in `error.paths`, or point
`COPPERPOUR_STATE_DIR` at a writable directory, then retry unchanged.

### `export_dxf` reports only the files it wrote (patch release)

`export_dxf` used to list every entry in `output_dir` under `files`, so a
folder reused from an earlier export also listed that export's files as new.
It now has KiCad write into a fresh staging folder inside `output_dir`, then
moves only those files into `output_dir` and lists them. Other files in
`output_dir` are left in place and no longer appear in `files`. A file this
call wrote replaces one of the same name. Callers that read `files` to find
this call's output need no change; callers that relied on it to list the
whole folder should list the folder themselves.

If KiCad exits successfully without writing a DXF, `export_dxf` now
returns an `invalid_argument` error on `layers` instead of reporting
success.
KiCad 10 writes nothing for a copper layer the board does not enable, such
as `In1.Cu` on a two-layer board: request only layers the board has.

The `export_ipc2581` and `export_odb` argument descriptions now say what
KiCad 10 writes at `output`: for `export_ipc2581` with `compress`, a zip
archive under the same name (KiCad adds no .zip extension); for
`export_odb` with `compression: "none"`, a directory. The tools' behaviour
is unchanged.

### `export_specctra_dsn` keeps fractional micrometres in net-class rules (patch release)

The Rust DSN writer of `export_specctra_dsn` used to round each net class's
track width and clearance to whole micrometres, so a 6 mil (0.1524 mm) rule
became `(width 152)` and `(clearance 152)` in the DSN's structure rule and
net-class rules ([#1324](https://github.com/Copperpour/Copperpour/issues/1324)).
It now rounds them to the DSN's 0.1 µm resolution: `(width 152.4)` and
`(clearance 152.4)`. Nets whose rules used to round to the same whole
micrometre but differ at 0.1 µm now go in separate DSN classes, so
`routing_class_count` can be higher than before. Via diameters in the Rust
DSN, and via diameters and drills in the manifest, still round to whole
micrometres.

With `native_bridge_mode` `prefer` or `require`, a KiCad native DSN whose
class widths or clearances have a fraction used to be refused as not a whole
number: `require` returned `plan_blocked`, and `prefer` fell back to the
Rust DSN. Copperpour now rounds them to 0.1 µm and compares them with its own
rules, and keeps KiCad's DSN text. KiCad names a via by its size, so classes
with the same via share its name: the adopted manifest now lists that via
once. It used to list it once per class, and `plan_specctra_ses_import` and
`apply_specctra_ses` refused the repeated name. The native DSN's other checks
are unchanged.

### `fab_house` matches in any case, and the generic profile says so (patch release)

`export_manufacturing_package`, `validate_for_manufacturing`, `estimate_cost`
and `audit_manufacturing` now match `fab_house` against the profile ids
`jlcpcb`, `oshpark` and `pcbway` without regard to case, so `"JLCPCB"`,
`"PCBWay"` and `"OSHPark"` select the same profile as the lower case ids.
Before, any other spelling got the generic profile while the response still
named the fab house.

A call that spelled one of these ids in upper or mixed case now gets that fab
house's limits, prices and assembly format. `"JLCPCB"` with assembly now
exports as `"jlcpcb"` does: it needs the exact board open in KiCad with IPC
enabled, `position_units` `mm`, and the saved schematic for the BOM; a complete
package holds `CPL-<board>.csv`, from the open board, and `BOM-<board>.csv`,
where before it held KiCad's `positions.csv` and `bom.csv`.
`jlcpcb_cpl_corrections_path` is accepted with `"JLCPCB"` too.

When `fab_house` has no profile of its own, `generic` included, the `summary`
of a package `export_manufacturing_package` writes, and the `summary` of
`validate_for_manufacturing` and `audit_manufacturing`, end with a sentence
saying it used the generic profile. The two checks attribute their 0.150 mm
minimum track width limit to the generic profile rather than to the named fab
house. `estimate_cost`'s `notes` say it used the generic profile too, and that
it prices bare boards only, in place of the note on the fab house's own prices.
For `oshpark`, which has a profile of its own but no price model,
`estimate_cost`'s `notes` say it prices bare boards only at rough generic
figures rather than citing OSH Park PCB and assembly prices. `estimate_cost` no
longer says component costs are rough averages when its prices include no parts,
as for a generic estimate or `oshpark`.

### Placement, Update PCB and library refresh carry footprint clearance, private layers and stroke styles (patch release)

[#85](https://github.com/Copperpour/Copperpour/issues/85):

- **Now carried:** a library footprint's own `(clearance m)` override, its
  `(private_layers ...)` set, and all KiCad graphic stroke line styles (`default`,
  `solid`, `dash`, `dot`, `dash_dot`, `dash_dot_dot`) by `place_component`,
  `place_component_array`, `duplicate_component`, `add_mounting_hole`,
  `update_pcb_from_schematic` and `update_footprints_from_library` on a live board.
  Before, live placement and `update_pcb_from_schematic` additions listed them in
  `not_carried` (or dropped footprint clearance and private layers), while
  `update_footprints_from_library` and `update_pcb_from_schematic` footprint
  replacements refused the footprint with `unsupported_library_footprint`.
  `repair_corrupted_footprints` keeps the board's existing overrides and private
  layers and no longer lists these clauses in `not_carried`.
- **Reset and diff behavior:** in `update_footprints_from_library`, a footprint's
  existing copper clearance override is preserved unless `reset_clearance_overrides`
  is set, in which case a difference plans `clearance_overrides` and resets to the
  library value (preserving explicit `0` in KiCad 10 files while treating `0` as
  inherited in legacy files up to version `20240201`). Changes to `private_layers`
  plan `metadata`, and changes to graphic stroke line styles plan `graphics`.
- **Readback:** `update_footprints_from_library` verifies updated copper clearance,
  private layers, and graphic stroke styles against post-commit readback (returning
  `mutation_outcome_uncertain` if KiCad did not hold them). `update_pcb_from_schematic`
  compares added/replaced footprints' copper clearance and private layers against
  what was sent and reports a mismatch in `board_readback_differs` (`outcome: partial`).
- **Still refused:** malformed `(clearance ...)` (missing/extra arguments, non-finite
  value, or outside KiCad's 32-bit nanometre range), malformed `(private_layers ...)`
  (non-atom or unknown KiCad layer name), and malformed graphic stroke `(type ...)`
  clauses (missing or extra arguments) refuse the footprint before writing
  (`malformed_file` on placement; `unsupported_library_footprint` on refresh and sync).
  Unknown graphic stroke `(type ...)` tokens refuse with `unsupported_library_footprint`
  on `update_footprints_from_library` and `update_pcb_from_schematic` replacements, and
  are listed in `not_carried` (falling back to `solid`) on live placement and
  `update_pcb_from_schematic` additions. Fix the library `.kicad_mod` clause and retry.
  Remaining unsupported library constructs (footprint groups, copper zones, duplicate
  properties, font faces, hatch fills, `fp_text_box`, dimensions, arc-bearing
  polygons/custom primitives) remain refused before mutation on refresh and sync
  replacements (and listed in `not_carried` on placement and sync additions).
- **Observed versions:** live KiCad IPC round-trip and DRC parity were observed on
  KiCad 10.0.8 on Linux; earlier KiCad 10 patch releases and macOS/Windows editor
  builds were not observed live.

### `list_footprint_courtyards` lists footprints with their courtyards (minor release)

A new tool in `placement`
([#1275](https://github.com/Copperpour/Copperpour/issues/1275)) takes `board` and
`references`, and `board_source` as `score_placement` does. It returns `count` and
`courtyards`, a row per footprint: `reference`, `layer`, `x`, `y`, `rotation` and
`locked`, the box its F.CrtYd and B.CrtYd artwork covers on the board (`bbox`,
`x_min` to `y_max` in mm), and the same box about its anchor at rotation 0
(`local_bbox`), as `score_placement` measures them. A footprint with no courtyard is
measured by its pads, and one with no pads by its anchor; `bbox_source` is
`courtyard`, `pads_fallback` or `anchor_only`. A reference several footprints share
lists each, in board order. A reference not on the board is refused as
`invalid_argument` on `references`. A footprint whose position, side, courtyard or
pads cannot be read is not measured, and its reference is named in
`unreadable_references`. `check_clearance` measures two footprints' drawn
courtyards; this lists any number, with their size.

### `update_footprints_from_library` refuses a busy KiCad after the board gate as `plan_blocked` (minor release)

KiCad 10.0.8 answers the request for its open board (`GetOpenDocuments`) even
while a modal dialog, an interactive tool or a zone fill holds the PCB Editor,
and refuses the footprint read (`GetItems`) that follows. When KiCad answers
`AS_BUSY` or `AS_NOT_READY` to a planning read, to `BeginCommit`, or to
`UpdateItems` or the publishing `EndCommit` when KiCad then acknowledges the
drop, `update_footprints_from_library` now returns an error (`isError: true`)
with `error.kind: "plan_blocked"`, `operation: "update_footprints_from_library"`,
`reasons` holding the diagnostic, and `recovery.mutation_outcome: "none"` with
`recovery.evidence.status` naming KiCad's status, as it already did when KiCad
answered so for its open board and as `update_pcb_from_schematic` does before
its update starts. It used to return `isError: false` with no `error`.

The response keeps `status: "conflict"`, the `preflight_conflict` diagnostic
and `outcome.status: "failed"` with whole-request retry, and it is not queued
as an issue report. KiCad kept no change. Let KiCad finish and run the request
again. Other refusals from these steps keep their current shape, and a commit
whose drop KiCad refuses or does not acknowledge stays `ipc_outcome_unknown`.

### Footprint refresh recognizes saved rotated graphics (patch release)

When planning, `update_footprints_from_library` accepts the coordinates of a
rotated footprint's lines, circles, arcs and polygon vertices when KiCad's
save and reopen produces the exact geometry observed in the editor.
This can turn a graphics-only plan into `noop`. Coordinates that differ
from both the immediate and saved representations still plan a change,
including edits as small as one nanometre. If an apply sends graphics that
the plan treated as save/reopen equivalents, immediate readback still checks
the sent coordinates. A mismatch reports `mutation_outcome_uncertain` with
the commit acknowledged. Inspect the footprint in KiCad before retrying.

Pre-upgrade revisions are refused before a commit with the `stale_plan_revision`
diagnostic. Run a fresh dry run and apply its revision.

### `get_project_info` refuses an unreadable or malformed project file by kind (patch release)

`get_project_info` used to return a generic `handler_error` when the `.kicad_pro`
file could not be read or parsed. A file that is not valid JSON, is not UTF-8, or
whose JSON root is not an object now returns `malformed_file` (`error.path`,
`error.reason` starting `malformed_json:`, `not_a_project:`, or the UTF-8 read
error). A path that exists but cannot be read, for example because permission
is denied, returns `file_not_found` with the read error in the message, as
does a path that does not resolve because it loops through a symbolic link.
A directory passed as `path`, and a `path` containing a NUL byte, return
`invalid_argument` on `path`. A missing file still returns `file_not_found`.
A UTF-8 BOM, which KiCad's own JSON parser skips, is now also accepted and
reports the project version instead of failing. No file is changed in any of
these cases; fix or restore the project file, then retry.

### `get_symbol_info` reports a private field under its own name (patch release)

A library symbol's private field, written `(property private "NAME" "VALUE" …)` as in
KiCad's stock `Device:Crystal_GND24`, was reported in `properties` as a field named
`private` whose text was the field's name, and a second private field replaced the first.
`get_symbol_info` now reports each private field under its own name with its own text, as
KiCad reads it, and so does `derive_symbol`'s answer. `properties` keeps its shape. A
caller that read the `private` key finds the field under its name instead.

### `import_jlcpcb_part` preserves lead artwork and component markings (patch release)

A solid, net-less layer-100 (`LeadShapeLayer`) `SOLIDREGION` that traces one
simple straight-sided contour becomes a filled polygon on KiCad `User.4`,
with no outline stroke. The contour uses absolute `M` and `L` segments and a
closing `Z`, with at most 64 points; repeated points are dropped. Layer-101
(`ComponentPolarityLayer` or `ComponentMarkingLayer`) circles become unfilled
circles on `User.5` with their source radius and stroke.

KiCad's native EasyEDA importer maps layer 100 to `User.4` and layer 101 to
`User.5`
([`LayerToKi`](https://gitlab.com/kicad/code/kicad/-/blob/master/pcbnew/pcb_io/easyeda/pcb_io_easyeda_parser.cpp)).
Copperpour uses the same layers, which keeps the artwork off copper, paste,
mask, silkscreen, fabrication, and board-outline layers. KiCad draws such a
region as a filled zone; Copperpour writes a filled footprint polygon, as for
its other footprint graphics.

Marking circles are not silkscreen, so they do not replace the generated silk
outline. A marking circle with unreadable geometry is skipped and reported as
`malformed_record` in `footprint_coverage` instead of blocking the import.

EasyEDA distinguishes a solid region's fill, the No Solid cutout, and a
physical board cutout. The layer-100 cutouts in the C19189036 socket overlap
lead artwork, and in C6186 they run from the body edge to the solid lead ends,
which they meet or overlap. The EasyEDA documentation does not say how
cutouts on these footprint artwork layers combine with solid regions, so
cutouts are skipped and reported as `unsupported_geometry` in
`footprint_coverage`, as are curved, multi-contour, self-intersecting, and
net-bearing regions. Tracks on either layer and circles on layer 100 are
skipped and reported as `unsupported_record`. See the
[EasyEDA solid region guide](https://docs.easyeda.com/en/PCB/Solid-Region/).

Reimport the part to refresh its library artwork.

### `import_jlcpcb_part` preserves rectangular component-body outlines (patch release)

One solid EasyEDA layer-99 `SOLIDREGION` that traces an axis-aligned rectangle
with absolute `M` and `L` segments and a closing `Z` becomes an unfilled
outline on KiCad `F.Fab` at the source position. Repeated points and points
along an edge are allowed. This replaces the generated pad-based fabrication
outline. As in the generated outline, a chamfer on the corner nearest pin 1
marks pin 1. Pads, drills, silk, and the generated courtyard retain their
existing geometry.

The C2834716 and C6186 bundles name layer 99 `ComponentShapeLayer` and contain
body rectangles measuring 22 × 5 mm and 3.5 × 6.5 mm. KiCad's native EasyEDA
importer maps layer 99 to `User.3`. Copperpour uses `F.Fab` consistently
with its existing layer-99 track and circle mapping and its fabrication
outline convention. This retains the boundary of the source region on a
non-electrical drawing layer.

When such a region is present and the footprint is written,
`footprint_body_outline` reports `converted` with the destination layer, or
`unsupported` with the source record count and a reason. A later partial
failure carries the same report. A failed footprint write does not, because
its error already says whether the file changed. Other body shapes are
`unsupported` and keep the generated outline. When every copper pad is on the
back, the generated outline is on `B.Fab` and the body rectangle is not
written. Layer-99 tracks and circles still map to `F.Fab` there. Layer-100
lead artwork, layer-101 polarity markers, electrical regions, and curved,
rotated, or multi-contour bodies are outside this subset.

### `import_jlcpcb_part` reports footprint conversion coverage (minor release)

Successful imports include `footprint_coverage.omissions`. Each entry groups
actual skipped source records by `record_type`, `source_layer_id`,
`source_layer_name`, `reason`, and `purpose`, with a source-record `count`.
Source layer IDs are strings. A missing ID or an unavailable name is null.
Empty declared layers do not produce entries. A track that writes several
segments still represents one source record. Omissions list records that are
not written. They do not grade written pads. A `PAD` record counts as
converted even when its pad is approximated: a polygon pad is written as a
rectangle, a slot length or a non-plated flag is not kept, and an unparsable
source coordinate or size is read as zero.

`unsupported_record` is a record type the importer does not convert, or a
track on layer 100 or 101 or a circle on layer 100, where only lead regions and
marking circles are written. `unsupported_geometry` is a layer-99 body region
that is not written as the body, or a layer-100 region outside the supported
lead artwork. `unmappable_layer` is a track or circle on a layer with no KiCad
destination. `malformed_record` is a record the importer cannot use: a track
whose points are all equal, a truncated circle, a truncated track on another
layer, a truncated layer-100 region, a layer-101 circle with unreadable
geometry, a pad with too few fields, or a hole without a usable position or
size. A truncated track or
unreadable track or circle geometry on a silkscreen or fabrication layer still
blocks the import with `plan_blocked`. `SVGNODE` 3D-model records
are not counted; `model_3d` reports the 3D model when `include_3d` is true.

The `purpose` field says what the record describes. `electrical` covers pads,
vias, and records on copper, paste, solder-mask, and multi-layer layers.
`mechanical` covers holes, non-plated regions, multi-layer regions (board
cutouts), and records on the board outline and mechanical layers. `artwork`
covers records on silkscreen, document, assembly, component shape, lead
shape, and polarity layers. Any other record is `unknown`.

A layer-99 body region counts as converted only when the footprint writer
reports that it wrote the body. A body region that is not written, including
one on a part whose copper pads are all on the back, is `unsupported_geometry`.

The `fallbacks` list names generated outlines in the saved footprint as the
import last verified it, after the footprint and graphics writes, with their
destination layer and reason. The optional 3D model is attached afterwards and
leaves these outlines alone; a concurrent edit of the file between the two
steps is not reflected. A `silkscreen` fallback is a generated silk outline on
`F.SilkS` or `B.SilkS` that no source silk replaced, with reason
`no_usable_source_silk`. A `fabrication_body` fallback is the generated
pad-based outline on `F.Fab` or `B.Fab`, with reason `no_source_body` when the
source has no layer-99 region and `unsupported_source_body` when its region is
not written. A null value means the saved geometry could not be inspected for
fallback reporting. Graphics write failures continue to report typed partial
or uncertain outcomes through `footprint_graphics`.

### `import_jlcpcb_part` writes supported footprint graphics (patch release)

Supported EasyEDA tracks and circles are written to their mapped front silk,
back silk, or fabrication layers with source coordinates and stroke widths.
A source silk batch atomically replaces the generated outline and pin-one
marker on its layer. Generated silk remains until that layer's source batch
is written. Fabrication graphics are appended and the courtyard is retained.

A failed graphics batch now returns an MCP error with the original error kind.
`imported` identifies the saved symbol and footprint paths.
`footprint_graphics` names the write stage, failed layer, confirmed earlier
layers and unattempted layers. Its `status` is `partial` for a refused graphics
batch or `uncertain` when the replacement could not be verified and the error
kind is `mutation_outcome_uncertain`. Library registration, model import, and
schematic placement have yet to run. Inspect the reported files before retrying.

Invalid geometry in a supported graphics batch, including a track on a mapped
layer that ends before its points, returns `plan_blocked` before library
creation or replacement. Graphics batches advance from the verified
footprint revision, so an intervening save produces a conflict.

### `import_svg_logo` applies SVG transforms and viewBox scaling (patch release)

`import_svg_logo` read each path's coordinates without the transforms that apply to
them. Group and path `transform` attributes and a nonzero viewBox origin were ignored,
and an SVG whose viewBox is scaled to its width and height, as when those are given in
`mm` or `pt`, came out at the wrong size. Each path now goes through its resolved
transform, which includes those transforms and the viewBox mapping, before scaling:
`width_mm` sets the width in millimetres of the SVG's viewport, whatever its units, and
`x` and `y` place the viewport's top-left corner. Outlines are not clipped to the
viewport. A path whose resolved transform is the identity, as in an SVG with no
transforms and either no viewBox or one that starts at 0,0 and matches its pixel size,
is placed as before. The response is unchanged and still echoes the requested
`width_mm`. The tool adds graphics rather than replacing them, so to correct artwork
imported before, delete it with `delete_graphics` and import it again.

### Concurrent live PCB IPC calls serialize commit windows per endpoint (patch release)

Over Streamable HTTP or mixed stdio+HTTP transports, concurrent tool calls against the
same KiCad PCB IPC endpoint previously shared the server's `copperpour-<pid>` client
name with no coordination. Overlapping a commit-based PCB mutation (including
`update_pcb_from_schematic`, `set_via_positions`, `transform_pcb_items`,
`apply_specctra_ses`, `set_routing_lock`, and all other live-IPC commit tools) with
another IPC call could stage writes into the first call's open commit, fail
`BeginCommit` with KiCad's "commit already in progress" error, or read half-staged
commit state.

Copperpour now serializes commit windows per normalized KiCad IPC endpoint within the
server process: while a commit window is open (from pre-commit snapshot or commit begin
through publish, drop, or late-reply recovery), other commits and outside-commit
requests on that same endpoint wait. Bounded probe, layer-name, or standalone save
requests whose deadline expires while waiting for an active commit fail before sending
(never as `mutation_outcome_uncertain` or `editor_unavailable`; `run_drc` with
`refill_zones=true` remains `mutation_outcome_uncertain` if a refill was already sent).

No argument or response schema changes are required. Callers should still await
state-changing calls before dependent reads or applies: a second revision-bound apply
planned before an overlapping commit landed will wait for the first commit to finish and
then refuse with `stale_target`, prompting a fresh dry run.

### `report_issue` and pending reports include dev-build commit in `version` (patch release)

Development builds compiled from a Git checkout now record `<version>+<8-char-sha>`
(matching `copperpour --version` and install markers) instead of bare `<version>` in
`payload.version` on locally captured pending reports and in the Sentry `release` field
(`copperpour@<version>+<8-char-sha>`) sent by `report_issue` and automatic capture. When
a pending report is deduplicated by signature on a newer build, `payload.version` is
updated to the latest build's version.

Release builds (where `COPPERPOUR_BUILD_COMMIT` is supplied by the build environment) and
builds without Git metadata keep the bare `<version>` and `copperpour@<version>`. No
schema or caller changes are required.

### A layer name with a `+` before its number is refused (patch release)

`User.+1` and `In+1.Cu` passed the check for a KiCad layer name, because Rust's integer
parse takes a leading `+` (#1277). `add_layer` wrote them, and KiCad 10.0.8 does not load
the board: "Layer 'User.+1' in file 'board.kicad_pcb' at line 31 is not in fixed layer
hash." They are now refused, as `User.01` and `In01.Cu` already were. `add_layer` returns
`invalid_argument` on `layer_name` and leaves the board as it was; `get_footprint_info`'s
`graphics_layer` and `set_footprint_graphics`' `selector.layer` return `invalid_argument`
on that field. `update_footprints_from_library` refuses a library footprint with an item
on `In+1.Cu`, as it refuses one on `In01.Cu`, an inner layer the board lacks; before, it
took the layer for `In1.Cu`. Write the number without a sign.

### `list_board_footprint_graphics` takes `coordinates` to list points on the board (minor release)

`list_board_footprint_graphics` listed a placed footprint's graphics only in
footprint-local millimetres, so no tool said where one stands on the board, such as where
a card-edge connector's `Edge.Cuts` lines end. It now takes an optional `coordinates`
([#1449](https://github.com/Copperpour/Copperpour/issues/1449)), `footprint` (the
default) or `board`. `board` returns each point as KiCad holds it, in board-absolute
millimetres; `footprint` lists the points as before. The response names the frame used in
`coordinates`, beside `count`, `reference` and `graphics`. Any other value is refused as
`invalid_argument` on `coordinates` before KiCad is asked.
`edit_board_footprint_graphic` still takes footprint-local `points`; do not send it a
point listed with `board`.

### Live footprint updates keep an untouched polygon's repeated closing point (patch release)

A live update that sends a whole footprint back to KiCad, such as `move_component`,
`rotate_component`, `transform_pcb_items` or `set_placed_footprint_models`, dropped the
repeated closing point of a footprint polygon the call never touched (#1326). KiCad 10.0.8
sends such a polygon, loaded from the board file, closed with every point, and drops that
point when it receives it back closed. The saved board then held one point fewer than the
library, and DRC reported `lib_footprint_mismatch` for the footprint.

Every footprint sent through KiCad's `UpdateItems` now goes out with each outline or hole
whose last point repeats its first marked open, in its graphics and in its custom pads'
primitives, as placement sends them since v0.19.0. KiCad keeps the point, and a board
saved afterwards holds the same points as the library. Until the board is saved and
reopened, the PCB Editor's DRC can still report `lib_footprint_mismatch` for that
footprint; `kicad-cli pcb drc` on the saved board is not affected.
`update_pcb_from_schematic`, which already returns the
`lib_footprint_mismatch_until_reopen` diagnostic for the footprints it adds or replaces,
now also returns it for a footprint it resends as KiCad held it. Board-level polygons,
outside any footprint, are covered separately (#1362, `board-polygon-closing-point.md`).

`transform_pcb_items` reported moving such a footprint as `mutation_outcome_uncertain`,
since KiCad then held one point fewer than its plan. Its plan now holds the same open
outline, so the move is `complete`, undoing a batch after KiCad renets copper is proven
rather than uncertain, and a transform that moves nothing is still `unchanged`. A pad edit
on such a footprint through `set_pad_net` or `set_teardrop_settings` is likewise applied
rather than uncertain.

### A malformed reply while choosing between KiCad endpoints is a `handler_error` (minor release)

When several KiCad IPC endpoints are running and Copperpour has to ask them
which one holds the requested board, an endpoint may answer that question with
a reply that is not a KiCad IPC response, or one with no status or an unknown
status code. Board-targeted tools used to refuse that as
`ambiguous_open_board`; `move_schematic_objects_between_sheets` and
`apply_schematic_split` refused it as `plan_blocked`. They now fail with
`handler_error`, which issue-report capture records. `update_pcb_from_schematic`
reports it as its usual `conflict` without an error kind, which capture also
records. Tools that return an `outcome` still return one, with status `failed`.
The message says that no edits were sent and the board file was not modified,
and names the endpoint and the board. As before, Copperpour edits nothing in KiCad or on disk.

Nothing else changes about which endpoints are asked: a selected endpoint that
holds the board is still used without asking the others, and two endpoints
holding the board are still `ambiguous_target`. Replies such as `AS_NOT_READY`
or `AS_BUSY`, an endpoint that cannot be reached and a reply that never
arrives keep their existing results. A single endpoint with no siblings keeps
its error kind; its `error.reason` for a malformed reply now includes "the
reply is not a well-formed KiCad IPC response".

Do not retry this error automatically: check the KiCad instance behind the
named endpoint first.

### `move_labels_by_offset` accepts displayed slash names (patch release)

Pass either `I2C/BUS` or `I2C{slash}BUS` to move labels stored as `I2C{slash}BUS`.
On a sheet holding labels saved with both spellings, a call with either
spelling now moves all of them, where it used to move only those saved with
the spelling given. The move preserves the saved label text. The argument
format is unchanged.

### Navigation preserves dots in project names (patch release)

`resolve_navigation_target`, `resolve_cross_probe_target`, and the saved-target
check for `mutate_editor_selection` now look up `rev1.2.kicad_pro` for project
`rev1.2`. Continue passing the full bare `project_name`, without `.kicad_pro`.

### `list_net_lengths` reports KiCad's routed length of named nets (minor release)

A new tool in `verification`
([#1436](https://github.com/Copperpour/Copperpour/issues/1436)) takes `board`,
`nets`, one to 199 net names, and `net_groups`, an optional object naming two or more of
those nets per group. It returns `count`; `nets`, each with `net` and `length_mm`, the
length KiCad's DRC measures for a `length` rule; `pairs`, each pair of those nets KiCad
couples by name, with `positive`, `negative` and `skew_mm`, the positive net's length
less the negative's; `groups`, each with `name`, `longest`, `shortest` and `spread_mm`;
and `sources` and `source_evidence`. It runs kicad-cli's DRC on a copy of the saved board
and writes nothing to the project. A net a KiCad rule condition cannot name alone, one the
board does not have, or one KiCad gives no length (a net with no track, arc, via or pad,
or one of 2000 mm or more) is refused as `invalid_argument` on `nets`; a group naming a
net outside `nets` as `invalid_argument` on `net_groups`; a board that does not parse or a
project file that is not JSON as `malformed_file`.

### `open_schematic_viewer` refuses to render after a failed project snapshot copy (patch release)

The viewer renders from a snapshot of the project, and the snapshot's copy of
the `.kicad_pro` file supplies text variables and title-block settings. If
copying that file fails — an unreadable project file, a full disk, or a write
limit — the viewer no longer renders from the truncated copy or from default
settings. Starting the viewer fails with `root render failed: project snapshot
copy failed for '<path>': <error>`, and kicad-cli is not run. On a later
refresh, the same error is reported in the viewer state; sheets that had to be
re-rendered (all sheets on a manual refresh) are unavailable until a render
succeeds, and only the other sheets keep their cached render. Fix the cause
(disk space, permissions, a readable project file) and retry. No arguments or
response fields changed; a snapshot copy that succeeds renders exactly as
before.

### Pending issue reports count every capture across processes (patch release)

Copperpour processes that share a state directory, such as one stdio server
per MCP client, now take turns updating the pending issue-report store. A
failure captured by several processes at once is counted in one report, and a
report removed by `discard_pending_reports` or a `report_issue` send stays
removed. Before, `count` could miss occurrences, one failure could appear as two
pending reports, and a discarded report could reappear. Tool calls and responses
are unchanged. The store directory gains an empty `.lock` file.

### `pending_reports` notices move from `initialize` to tool results and track resolved IDs (patch release)

Pending crash and error reports from previous sessions are no longer embedded in static
MCP `initialize` instructions, where they could outlive the report across conversations
on a long-lived connection. Instead:

- When `issue_reporting.automatic = true` (and `enabled = true`, `capture = true`),
  reports already on disk are sent automatically on `initialize` (and on tool dispatch)
  rather than prompting the user.
- Otherwise, pending reports are read live from disk and attached as `pending_reports` to
  the first non-issue-reporting tool result in the session (at most once per session).
- The pending-report store keeps a bounded, 30-day history (`.resolved.json`, `0600` on
  Unix, up to 100 entries) of recently sent (with Sentry `event_id`) and discarded IDs.
- `report_issue` and `discard_pending_reports` now include `already_sent` (entries with
  `pending_id` and `event_id`) and `already_discarded` (ID list) in their JSON responses.
  Calling `report_issue(pending_ids: [...])` with previously sent or discarded IDs now
  returns success with those fields instead of `invalid_argument`, while still returning
  `invalid_argument` when none of the requested IDs exist or appear in resolved history.

### Schematic placement and analysis tools type unreadable sheet refusals (patch release)

`add_schematic_component`, `batch_place_components`, `add_power_symbol`
and `batch_add_power_symbol` now refuse an unreadable target sheet by
kind before writing anything, instead of returning a generic
`handler_error`:

- A missing schematic returns `file_not_found` with `error.path` set to
  the schematic path. Check the `schematic` path and retry.
- A directory passed as `schematic` returns `invalid_argument` on
  `schematic`. Pass the `.kicad_sch` file itself, not its folder.
- A non-UTF-8 sheet, a sheet that does not parse, or a file whose root
  is not `(kicad_sch ...)` returns `malformed_file`; the parse
  diagnostic inside the reason is truncated to 200 characters plus an
  ellipsis. Repair or replace the sheet in KiCad, then retry; the
  file is left untouched.

`add_schematic_component` also attaches its usual failed `outcome`
summary to these refusals. Arguments and successful responses are
unchanged. Before, `add_schematic_component`,
`batch_place_components`, and point-mode `add_power_symbol` accepted
a board file passed as a schematic as an empty sheet and could
rewrite it as one; pin-mode power placement refused it only later,
with a pin error. All four now refuse it up front as
`malformed_file`, like the other damaged-sheet cases. Other I/O and
lock failures while reading still return `handler_error`.

The schematic analysis readers (`list_schematic_wires` and the other
`sch_analysis` tools) load through the same shared loader, so their
missing, directory, and malformed classifications are the placers'
above. One classification changes for them: a lock-stage failure while
reading now propagates as `handler_error` instead of being classified
by the lock error's kind. An unusable lock state root (for example
`COPPERPOUR_STATE_DIR` under `/proc`) previously reported
`file_not_found` for a sheet that exists and stayed out of issue
capture. Fix the lock state root and retry.

### New `plan_zone_stitching` proposes stitching for cut-off pour islands (minor release)

Load `pcb_copper` for the new read-only `plan_zone_stitching` tool. Give
`board` and optionally `net` (default `GND`), `via_diameter_mm` and
`via_drill_mm` (default: the net's net class, or KiCad's Default class when the
board has no `.kicad_pro`) and `board_source` (`auto`, `live` or `saved`).

It reads the net's zone fills on every copper layer and joins the pieces
through the net's pads, vias and tracks, so `group_count` counts conductors,
not polygons. A via joins fill only on layers where KiCad gives it copper: a
via that removes unconnected layers is bare on a layer unless a track, pad or
via of the net joins it there or a zone reaches its hole (KiCad's own rule,
read from the saved file's `zone_layer_connections` or asked of the live
board). The main group has the largest total fill area; every other
group holding fill is reported in `islands`, each with its layers, area,
bounding box, pieces, pads, vias, `isolation` and a `proposal` of kind `via`,
`track_and_via` or `unresolved` (with `reason`). `status` is `connected`,
`islands_found`, `no_zones`, `zones_unfilled` or `no_fill`.

`coverage.status` is `complete`, or `partial` with `coverage.gaps` naming
`unfilled_zones`, `skipped_items`, `approximated_pads` or `copper_text`. Read
`connected` beside it: an unfilled zone was not checked. `copper_text` is
there when the plan adds copper on a board with text, text boxes, dimensions
or visible footprint fields on a copper layer: their extent is KiCad's font
layout, which the plan does not reproduce, so `not_checked` counts them and
`run_drc` checks them.

Proposed vias keep the project's clearances, hole clearance (from the new
drill to other nets' copper, and from the new copper to their drills) and
hole to hole, keep `min_copper_edge_clearance` from the board edge, and stay
out of rule areas that keep vias out, board-level or a footprint's. Copper
graphic shapes of another net or none (lines, arcs, circles, rectangles and
polygons on a copper layer, board-level or a footprint's, saved and live) are
other copper to vias and fallback tracks: the outline at its stroke width, and
a filled shape's inside. Netless copper keeps the Default class's clearance.
A shape that does not read (a Bézier curve) is a skipped item. Clearance
to an existing via uses its diameter on each layer, and to an arc track is
measured to the arc. A pad whose pad stack differs by layer is read per layer.
A fallback track is at least the board's `min_track_width`, starts on the
pad's land on that layer, and keeps `min_copper_edge_clearance` from the board
edge and cutouts (`Edge.Cuts`, footprints' included). `rules` reports
`min_track_width_mm` and `copper_edge_clearance_mm`.

`plan` holds `tracks` and `vias` in `apply_copper`'s argument shape. Nothing
is written. Load `pcb_export` (for `refill_zones`) and `verification` (for
`run_drc`) beside `pcb_copper` before you start. If the layout changed since
the plan, or `board_source: saved` read a file without KiCad's unsaved edits,
plan again with `board_source: live`: the `apply_copper` dry run checks nets
and layers, not that a pad is still where the plan found it. Then dry-run the
plan with `apply_copper`, apply it with `dry_run: false` and that dry run's
`plan_revision` as `expected_plan_revision`, run `refill_zones`, then run
`run_drc` with `sync_live_board: true` to verify that the islands joined. An
empty plan (a connected net, or one whose islands are all `unresolved`) has
nothing to apply, and `apply_copper` refuses it: read `coverage` and each
island's reason instead. `apply_copper` and `refill_zones` change the board
KiCad holds, not the saved file, and without `sync_live_board` `run_drc`
checks the saved file. Other nets' zone fills and `.kicad_dru` custom rules are not
evaluated, and `not_checked` lists what else the proposal did not check.

Refusals, all before any result:

- `file_not_found`: the board path does not resolve.
- `invalid_argument`: the board path is not a regular file, `net` is empty or
  not on the board, a via size is not above 0 and at most 25 mm, a given via
  drill is not smaller than the via on the nanometre, a via is below the
  board's `min_through_hole_diameter`, `min_via_diameter` or
  `min_via_annular_width` (the reason names the rule), or `board_source` is
  unknown.
- `malformed_file`, with `path` and `reason`: the board or its `.kicad_pro` is
  not UTF-8 or does not parse, or the `.kicad_pro` root is not an object.
- `plan_blocked`: the net class's own via size breaks one of those rules.
  Fix the class or the board minimums, or pass both sizes.
- `editor_unavailable`: `board_source` is `live` and KiCad cannot serve the
  board. The saved file is not substituted.

### `query_pcb_items` lists the footprints, vias, tracks, arcs and zones in a rectangle (minor release)

Load `pcb_copper` for the new live-only, read-only `query_pcb_items` tool. Give `board`
and `region` (`{x_min, y_min, x_max, y_max}` in millimetres, edges included). It lists
the footprints, vias, straight tracks, arcs and zones there by UUID, the identities
`transform_pcb_items` takes, in one call. It covers the first three parts of #653;
texts, text boxes, graphics and groups are not listed yet.

`match` is `contained` (default: wholly inside) or `intersecting` (extent meets the
region; each row then carries `relation`, `inside` or `crossing`). A footprint is
KiCad's bounding box of it without its text, the box by which KiCad's window selection
holds it; a via is the disc of its largest copper pad; a track is its copper, width and
round ends included; an arc is its copper, the arc through its start, mid and end
widened by half its width. An arc is tested as chords, each widened by half its width
plus a 100 nm chord error. For an arc whose stored `mid` lies halfway along its sweep,
the chords lie within 100 nm of it, so it is taken to reach up to about 200 nm past its
copper: an arc that close inside an edge can fail to be `contained`, and one that close
outside it can be `intersecting`. Neither KiCad's own box of an arc, which reaches about
a full width past its centreline, nor the box of its three points widened by half its
width, which KiCad's window selection tests and which can miss copper between them, is
used.

A zone, whether a copper zone, a graphical zone (on no copper layer) or a rule area, is
its outline less its cutouts, never the cached fill. An arc in an outline is read as
chords, and every edge of a ring that held an arc is widened by the 100 nm chord error,
its straight sides too. Under `contained` every edge of the outline lies in the region.
KiCad's window selection holds a zone by the box of its outline as KiCad polygonised it,
which can differ slightly at an arc. Under `intersecting` the area meets the region: an
edge of any ring does, its closing edge too, or the region lies wholly inside the zone's
area, clear of every edge. Copperpour lists no zone for a region wholly inside a
cutout. KiCad's own crossing selection walks one chain of vertices through every ring in
turn and tests each with the segment to the next. It tests a ring's own closing edge only
when that ring is the whole zone, and it tests the segments from the last vertex of a
ring to the first of the next, which are no edge of the zone. So a region wholly inside a
zone's area, or crossed only by a closing edge, is listed here and can be missed
there; a region outside the zone crossed only by a joining segment is taken there, not
here. A zone of several outlines meets the region by any of them. A big pour that covers
the region is `crossing`: under `contained` it is not listed and it counts in
`crossing_count`.

Under `intersecting`, a footprint matches when KiCad's box of it (without text) meets
the region, so it can be listed even though none of its copper or graphics lies inside;
KiCad's own crossing selection tests each child. `crossing_count` counts the listed
kinds' items that meet the region without lying inside it, a zone around the region
among them, under either match.

Filters intersect: `kinds` (`footprint`, `via`, `track`, `arc`, `zone`), `nets` (vias,
tracks, arcs and copper zones; `""` is copper on no net. A footprint has no net, and a
graphical zone or a rule area is not copper, so any `nets` leaves each out, `""` too),
`layers` (copper layers of the board, any other refused: a track's or an arc's layer, a
footprint's side, any layer a via's drill spans, any layer of a zone, so a rule area on
all copper layers matches each) and `references` (footprints; it leaves zones out). A
footprint's pads, fields and graphics are never listed apart from it, nor are the
zones of a footprint, which KiCad's board-level list does not hold. A teardrop zone
belongs to the copper it is built on and is never listed or counted: KiCad rebuilds it
for moved copper when it pushes a commit, and saves no UUID for it. A board KiCad marks
with `legacy_teardrops` (a file older than 20230517 that holds a teardrop is) is not
rebuilt, and the query still leaves its teardrops out, a limitation.
`duplicate_references` names any shown reference that another footprint of the board
also holds, wherever it lies; use UUIDs for those.

Rows are compact: a footprint's `reference`, `layer`, `x`, `y`, `rotation` and `locked`;
a via's `net`, `x`, `y` and `locked`; a track's `net`, `layer`, `start`, `end` and
`locked`; an arc's `net`, `layer`, `start`, `mid`, `end` and `locked`, in `arcs`; a
zone's `kind` (`copper`, `graphical` or `rule_area`), `name`, `net` (copper zones only),
`layers` (all of them) and `locked`, in `zones`. A zone's `locked` is read from the board
text because KiCad's API does not send it. It is `null` when the text holds no such
zone or does not parse. `geometry: true` adds a footprint's
`box`, a via's `diameter`, `drill`, `start_layer` and `end_layer`, a track's or an arc's
`width`, and a zone's `polygons`, each `{outline, holes}`, a path of corners `{x, y}` and
arcs `{type: "arc", start, mid, end}` in mm, as KiCad sent them.
`limit` (default 200) bounds the rows: footprints by reference and then UUID, then vias,
tracks, arcs and zones, each by UUID, with `total`, `shown` and `truncated`.

Without `kinds`, `not_covered` counts, by class, the board's other items by their KiCad
box: inside the region under `contained`, as KiCad's window selection holds texts and
graphics other than lines, and meeting it under `intersecting`, which also counts an
outline drawn around the region. A zone of a type KiCad 10.0.8 never sends fails the
read. A group counts when its box meets the region, under either match. `unavailable`
names any class KiCad would not list. KiCad 10 never lists generators, so they are named
only when the board text holds a `(generated …)` block, a tuning pattern. With `kinds`,
both are `null` and no other class is read.
`complete` is true only when no filter is given, nothing is counted or unavailable, and
the list is not cut. `revision` is a hash of the board's source, path and text. The text
is read before and after the items; a board that changes in between is refused as a
`conflict`.

### `query_traces` and `query_vias` type busy and not-ready KiCad refusals (minor release)

When KiCad answers `AS_BUSY` (an interactive tool, modal dialog, or zone refill holds the
PCB editor) or `AS_NOT_READY` (KiCad is still starting or blocked by a startup dialog) to
board binding or item reads, `query_traces` and `query_vias` now return
`editor_unavailable` (`error.editor: "pcb"`) with read-only recovery guidance
(`recovery.mutation_outcome: "none"`, `recovery.retry_safe: true`,
`recovery.evidence.status` set to `"AS_BUSY"` or `"AS_NOT_READY"`, and `recovery.cause`
set to `"kicad_api_rejection"` or `"kicad_not_ready"`), instead of a generic
`handler_error` with `mutation_outcome: "unknown"`. These expected refusals are no longer
captured as issue reports. The typed binding refusal holds when discovery finds a single
candidate editor. When discovery finds several candidate editors and one answers
`AS_BUSY` or `AS_NOT_READY` during binding, the existing `ambiguous_open_board` refusal
remains unchanged, because the busy candidate cannot be ruled out as the board holder.

Unexpected KiCad rejections (such as `AS_BAD_REQUEST`) still return `handler_error` and
continue to be captured for diagnostics.

`query_traces` also now queries tracks against the already-bound open board document
rather than issuing a second `GetOpenDocuments` request, and rejects non-string `net_name`
or `layer` filter arguments with `invalid_argument` on direct calls to match `query_vias`.

Callers should handle `editor_unavailable` on `query_traces` and `query_vias` by waiting
for KiCad to finish starting or completing any active dialog or zone fill, then retrying
the read.

### `validate_for_manufacturing` and `run_design_review` name the DRC checks set to ignore (minor release)

When the tool has a parsed DRC report, its DRC summary (`drc` in
`validate_for_manufacturing`, `design_review.drc` in `run_design_review`) now
carries `ignored_checks` and `ignored_checks_diagnostic`, as `run_drc` reports
them. The summary stays `null` when no report is available.
`ignored_checks` lists the keys of the checks KiCad's DRC report says the run
ignored, in KiCad's order. KiCad does not report a finding for an ignored
check, so read a `READY` or `LOOKS GOOD` verdict beside this list. `[]` means
the report listed no ignored checks. `ignored_checks: null` inside a summary
means the report gave no usable list, not that every check ran;
`ignored_checks_diagnostic` explains a list that could not be decoded. The
verdicts do not change.

### `validate_for_manufacturing` and `audit_manufacturing` read the minimum track width from the project file (patch release)

Both tools compared the board's minimum track width with the fab's by looking
for `(min_trace_width …)` in the `.kicad_pcb`. KiCad 10 writes no such entry; it
keeps the minimum in the project file as
`board.design_settings.rules.min_track_width`. So on a KiCad-saved board the
comparison never ran, and neither tool said so.

They now read the minimum from the `.kicad_pro` beside the board (same file
stem), where `get_design_rules` and `set_design_rules` read and write it, and
report that domain as `sources.project_settings`: `project_file`, or
`unavailable` when the minimum could not be read. A minimum below the fab's is
an `error`, as before. When the project file is missing, unreadable, not valid
JSON or has no numeric minimum:

- `validate_for_manufacturing` adds a `warning` issue saying the comparison did
  not run and why, so a board that passes every other check gets `NEEDS REVIEW`
  where it got `READY`. Like every issue, it is counted in `issues_count` and
  listed only within `limit`;
- `audit_manufacturing`, once it has read the board, adds an entry with code
  `min_track_width_not_compared` to a new `diagnostics` list;
- `run_design_review`, which runs `audit_manufacturing` when given a board,
  carries that diagnostic and `sources.project_settings` into its own response,
  so its status is `partial` and its verdict `INCOMPLETE`.

The comparison checks the rule setting, not the width of routed tracks. The
legacy board-wide `(trace_min …)` entry of KiCad 5 boards is not read.

Keep the `.kicad_pro` KiCad saves beside the board. Callers that compare
`sources` exactly should accept `project_settings`, and callers of
`audit_manufacturing` should read `diagnostics`.

### `update_footprints_from_library` plans a polygon that lost its repeated closing point (patch release)

`update_footprints_from_library` compared footprint polygons without their repeated
closing point, so a board polygon of 3 points equalled a library polygon of 4 whose last
point repeats its first (#1288). It planned such a footprint as unchanged, while KiCad
10.0.8's library parity check counts every vertex first and reports
`lib_footprint_mismatch` for it. A board can hold such polygons when its footprints were
placed or refreshed by v0.18.0 or earlier (graphics, like a silkscreen pin-1 triangle), by
v0.19.0 or earlier (custom pad primitives), or moved live before #1326.

The refresh now counts the repeated point, as KiCad does, and still ignores where the loop
starts. A footprint whose graphic or custom pad polygon lost the point is planned as a
`graphics` or `pads` change; applying the plan sends the library outline with every point,
and KiCad keeps it. As after placement, the reply carries
`lib_footprint_mismatch_until_reopen`: KiCad holds the outline open until the board is
saved and reopened, so the PCB Editor's DRC can report the footprint until then. A dry run
on a board that has not changed can therefore report changes it did not report before.
Outlines of zones inside a footprint are compared as before.

A plan revision from an earlier dry run is refused before a commit with the
`stale_plan_revision` diagnostic, even where the board and libraries have not changed, so
an approval of the earlier plan cannot apply the new one. Run a fresh dry run and apply
its revision.

### Wire tools refuse coincident snapped endpoints (patch release)

`add_wire` and `batch_add_wire` return `invalid_argument` when a segment's endpoints
snap to the same point on the 1.27 mm grid. No schematic changes are written, even if
other segments in the batch are valid. Adjust the endpoints so they snap to different
points. For `batch_add_wire`, the error names the segment by its zero-based index
in `wires`.

### Schematic placement refuses invalid `fields` entries (patch release)

`add_schematic_component` and `batch_place_components` refuse a placement with
`invalid_argument` if `fields` contains `Reference`, `Value`, `Footprint` or
`DNP` in any case (KiCad reads `value` as the Value field), or a non-string
value.
Previously a reserved property could be written or a non-string value silently dropped.
Use the placement's `reference`, `value` and `footprint` arguments and send
other field values as strings (for example, `"MPN": "12345"`). To set DNP on a
placed symbol, use the `dnp` argument to `edit_schematic_component`.

A string-valued `Datasheet` or `Description` in `fields` still overrides the
library default. In any other case, such as `datasheet`, it now replaces that
field. Before, it was saved as a second property that KiCad also reads as the
field.

In a batch, valid siblings can still be saved. In a partial result, `failures`
lists the refused entries; correct and retry only those. If every entry is
refused as an invalid argument, `batch_place_components` now returns
`invalid_argument` with `error.field` set to `components`, and still lists each
entry in `failures`. Before, a batch refused entirely for an existing reason,
such as a rotation that is not a multiple of 90° or a numbered reference already
held, had no top-level `error.kind` and was classified as a handler error.

### Remove Konnect migration and compatibility fallbacks (minor release)

Copperpour no longer carries the temporary migration and compatibility shims from
the Konnect rename:

- **Environment variables:** `KONNECT_STATE_DIR`, `KONNECT_BRIDGE_DIR`,
  `KONNECT_BUILD_COMMIT`, and other `KONNECT_*` fallbacks are no longer read. Use
  the `COPPERPOUR_*` names instead.
- **Directories, design hashes, and document locks:** `~/.konnect`,
  `~/Library/Application Support/konnect`, `%APPDATA%\konnect`,
  `~/.config/konnect`, and `<project>/.konnect` are no longer renamed to their
  `copperpour` / `.copperpour` equivalents on first use, and `.konnect` is no
  longer excluded from the project design-state hash. Rename or remove any
  remaining `.konnect` directory before upgrading so legacy copies of KiCad files
  do not shift the design hash or invalidate persisted gate/baseline results.
  Cooperative document locks now default to `<local-data-dir>/copperpour/locks`
  and use a new lock-name hash domain (`copperpour-document-lock-v1`), even when
  `COPPERPOUR_STATE_DIR` is set explicitly. Stop all older Copperpour instances
  (standalone and embedded) and upgrade all MCP clients before resuming writes so
  mixed-version writers do not edit the same document concurrently without sharing
  a lock.
- **Config file discovery:** `konnect.toml` in the working directory is no longer
  discovered automatically. Rename it to `copperpour.toml` or pass `--config`.
- **Transaction journals:** `copperpour transaction status | recover | abandon`
  and pre-write recovery no longer read `.konnect-transaction-*.json` journals.
  Recover or abandon any pending `.konnect-transaction-*` journal with an earlier
  release before upgrading.
- **CLI guidance, hooks, and agents:** `copperpour skill konnect` is no longer an
  alias for `copperpour`, `copperpour init` / `uninstall` no longer remove a
  legacy `konnect/` skill directory or replace/remove hooks naming a `konnect`
  executable, Claude `PreToolUse` hook matchers match only
  `mcp__(copperpour|Copperpour)__(...)`, and bundled Claude agents allowlist only
  `mcp__copperpour__*` and `mcp__Copperpour__*`. If you previously installed
  hooks through the `konnect` alias, remove any remaining `konnect` hook entries
  from `~/.claude/settings.json` (or run `copperpour init` / `uninstall` on an
  earlier release before upgrading), rename the MCP server entry to `copperpour`,
  and re-run `copperpour init`.
- **Binary version probes (`get_installation_info`, `reload_server`):** version
  probes now accept only `copperpour <version>`, not `konnect <version>`.
- **Migration guide:** `docs/MIGRATING_FROM_KONNECT.md` has been removed.

### `rename_project` refuses a dangling link at the new name (patch release)

`rename_project` used to rename a project file onto a symbolic link that points
at nothing, replacing the link, and report success. It now returns the same
`conflict` it returns for any other file at the new name, with the link in
`error.paths`, and nothing is renamed. Remove or rename the link and retry.
Arguments and result keys are unchanged.

### `rename_project` checks the folders it will rename before renaming files (patch release)

`rename_project` used to rename and rewrite the project files first, and only
then rename the `<old>-backups` folder, when there is one, and the project
folder, when `rename_directory` is set and the folder carries the old name.
When `<new>-backups` already existed, it skipped that rename and still returned
`backups_folder: "<new>-backups"`; when the new folder name was taken, it
skipped that rename and returned `directory: null`. A link to a missing path at
either name could fail with `handler_error` after the files had moved.

The destination of each folder it will rename is now checked with the project
files: anything there when the rename starts, including a link to a missing
path, returns `conflict` with the path in `error.paths`, and nothing is
renamed. Move or remove what is at that path, or choose another name, and
retry. A folder rename that still fails after the files have moved returns
`mutation_outcome_uncertain`. Its `reason` names each rename already made,
each file whose project references were rewritten, including child sheets that
keep their names, and the project folder rename when it was not attempted;
inspect those paths before retrying. Arguments and result keys are unchanged.

### `rename_symbol` renames a private Value that equals the old name (patch release)

A Value field marked private, written `(property private "Value" "R" …)`, kept the old
name when `rename_symbol` renamed its symbol, and the answer had no `value`. A private
Value that equals the old name now takes the new name, as a public one does, and stays
private; the answer reports it under `value` with `previous` and `current`.

### `replace_board_outline` closes a contour through footprints' Edge.Cuts (minor release)

A contour whose last end is not its first start was refused as not closing. It is now
drawn ([#1448](https://github.com/Copperpour/Copperpour/issues/1448)) when its end
meets an Edge.Cuts line or arc a footprint owns, as a card edge's does, and footprints'
Edge.Cuts lines and arcs lead on from there, end to end, to its start or to the start of
another such contour, which goes on in turn. Those lines and arcs are checked with the
contour, for size as its own are and for crossings and nesting, and left as they are. A
contour that still does not close is refused as before, now naming the nearest end of a
footprint's Edge.Cuts line or arc; one whose way on forks, stops, or meets the end of a
footprint's Edge.Cuts curve, which KiCad chains too, is refused naming the point.

Each row of `contours` in the answer lists under `references` the footprints in the loop
that closes it, and has no `references` when the contour closes by itself. `x_min` to
`y_max` take in those footprints' lines and arcs. A plan for a contour that footprints
close goes stale when any footprint's Edge.Cuts line or arc, or a curve's end, changes,
or is refused as not closing if the change leaves it open. Whether each contour closes,
and the crossing and nesting checks, now come once the board has been read, so a board
that cannot be read is reported before them.

### `validate_for_manufacturing` and `update_pcb_from_schematic` refuse an `output` over the board's project files (patch release)

`output` is now checked as `run_drc` checks it: in `validate_for_manufacturing`
before the board is read, and in `update_pcb_from_schematic` after the saved
schematic hierarchy is read and before the netlist export or any read of the
live board. Both tools return `invalid_argument` on `output` when it names the
board's same-stem `.kicad_pro`, `.kicad_dru`, `.kicad_sch` or `.sch`, a path
with a `.kicad_sch` or `.sch` extension, or an existing file that starts with
a schematic header, and when the destination or one of those same-stem files
cannot be resolved safely, such as a dangling link. Before, a report could
replace the board's project or custom-rules file, and in
`validate_for_manufacturing` a schematic too. Choose a separate report file,
for example a `.json` path beside the board; if it is still refused, check the
board's same-stem files for a dangling link.

When the destination cannot be inspected, for example because a parent
directory cannot be searched, the tool fails with `handler_error` naming the
cause before the check completes, and the sync plans and applies nothing.

### Revision-checked file replacement refuses symbolic links and late saves (patch release)

The tools that replace an existing file only while it still holds the text they read,
among them the bus tools (`add_bus`, `batch_add_bus`, `add_bus_entry`,
`connect_pins_to_bus`), `set_layer_constraints`, `replace_board_outline` and the tools
that edit a symbol library, answer differently in three cases (#1238, #1319):

- When there is something to write, a symbolic link or another non-regular entry as the
  file is refused as `invalid_write_target`, as `add_wire` already refused it, and nothing
  is written. Before, the tool read the file the link names, then renamed its new file
  over the link itself, so the link became a regular file, the original stayed unchanged,
  and the call reported success. Pass the actual file path.
- A save by another program while the new file is being written, after the first
  comparison, is refused as `conflict`, and that save is kept. Before, the rename replaced
  it. Reload the file and retry.
- A failure after the new file has replaced the old one, such as a failed directory sync,
  is `mutation_outcome_uncertain` instead of a handler error. Read the file back before
  retrying.

### `route_specctra_dsn` reports a blocked Java prerequisite by kind (minor release)

`route_specctra_dsn` returns `error.kind: plan_blocked` with
`error.operation: route_specctra_dsn` when the selected Java executable cannot be
found at launch or its reported release is older than the Freerouting JAR's entry
class requires. Read `error.reasons` for the executable and, for an older runtime,
the installed and required releases. These refusals leave the SES, diagnostics
log, and output directory untouched.

Install a compatible JDK or set `JAVA_HOME` in the Copperpour server's environment,
then restart the server if you changed its environment. Use `check_freerouting`
with the same JAR to verify `available` and `bridge_available`, then retry the
routing call with the same output path.

`check_freerouting` and the routing probe read the Java release from the JVM's
version banner. A launcher preamble such as `JAVA_TOOL_OPTIONS` can no longer be
mistaken for the version. The routing probe has a ten-second limit before the job
timer starts. An inconclusive version check still allows the normal Freerouting
launch. Other startup and routing failures retain their diagnostics and remain
reportable.

### `route_specctra_dsn` refuses bad paths and a missing engine by kind (minor release)

`route_specctra_dsn` used to return a generic `handler_error` for these refusals, which
all happen before Freerouting starts and write nothing:

- `dsn_path` does not exist: `file_not_found`.
- `dsn_path` is not a `.dsn` file, or `ses_output_path` lacks the `.ses` extension:
  `invalid_argument` on that field.
- `ses_output_path`, or the Freerouting diagnostics log beside it, already exists, for
  example from an earlier run: `conflict` with the existing file in `error.paths`.
  Choose a new SES path, or move the old files away.
- No Freerouting JAR was found and `jar_path` was not given: `plan_blocked` with
  `error.operation` `route_specctra_dsn`. Install Freerouting or pass `jar_path`;
  `check_freerouting` lists every location searched.

The messages are unchanged, except that a refused path now ends with
`Nothing was routed.` Failures after Freerouting starts keep `handler_error`.

### Custom rule expressions nested deeper than 256 levels are a rule fault (patch release)

The custom rule tools read every condition and constraint value with their own copy of
KiCad's expression grammar. That reader now stops at an expression nested deeper than 256
levels and reports "the expression is nested deeper than 256 levels" as a fault of that
rule, the way it reports a syntax error: for example, `set_custom_rule` refuses with
`plan_blocked`, and `list_custom_rules` lists it under `faults`. Before, the reader had no
limit: it read an expression a few hundred levels deep, and one some thousands of levels
deep overflowed the stack and ended the server (#1399). So did a long chain such as
`A.Type == 'Via' && A.Type == 'Via' && ...` past about 10,000 terms; it is now read, as
KiCad's parser reads it. kicad-cli 10.0.8 itself drops a rules file whose condition nests
97 parentheses, and stops on a stack overflow at a 10,000-term chain.

A rules file that already holds a rule nested deeper than 256 levels was read before and
now has a fault. The tools check the whole file before they write it, so `set_custom_rule`
refuses to change any other rule in that file until that rule is simplified: drop pairs
of `!`, which cancel out, and parentheses that group nothing. In a file kicad-cli 10.0.8
loads, only a long run of `!` or signs can reach the limit, because it drops a rules file
whose condition nests 97 parentheses.

### `run_erc` refuses unknown severities and missing output directories (patch release)

Use the lowercase `severity` values `error`, `warning`, or `info`. Omit the
argument to use `warning`. Unknown strings now return `invalid_argument` instead
of being treated like `info`.

If you provide `output`, create its parent directory before calling `run_erc`.
A missing parent returns `file_not_found`, and a parent that is a file returns
`invalid_argument`. None of these refusals starts `kicad-cli`.

### `save_project` waits up to 120 s for KiCad to write the board (minor release)

KiCad answers a save only once the board file is written. `save_project`, and the save
`run_drc` and `get_drc_violations` make with `sync_live_board`, used to give up on that
answer after 30 s like every other KiCad request, and reported the save's outcome as
unknown even when KiCad went on to write the file. They now wait up to 120 s for the
save's answer; other requests keep the 30 s wait. A save still unanswered after 120 s
keeps the unknown outcome. A client that bounds its own tool calls should allow the
whole call more than 120 s, since the board lookup comes before the save and the DRC
tools check the board after it, and should not take its own timeout as a sign that the
save did not happen.

### `save_project` checks the saved board when KiCad's reply is lost (minor release)

When KiCad's reply to the save did not arrive, `save_project` used to return a generic
`handler_error` even if KiCad had written the board. It now waits for the board to
accept requests (up to 60 s while KiCad reports it busy), then compares the saved file
with KiCad's snapshot of the open board. If they match, the call succeeds and its text
says the reply did not arrive. If they differ or cannot be compared, it returns
`mutation_outcome_uncertain` with `error.path` naming the board: compare the board in
KiCad with the file before saving again. Other failures are unchanged.

### `connect_pins` and dispatch schematic editor-lock refusals match other schematic tools (patch release)

When KiCad's `~<name>.kicad_sch.lck` editor lock blocks a schematic write,
`connect_pins` and the schematic tools whose lock refusal is formatted at dispatch (for
example `add_schematic_connection`, `connect_to_net`, `add_wire`,
`add_schematic_net_label`, `move_schematic_component`, `edit_schematic_component`,
`set_schematic_title_block`, `rename_schematic_net_label`, `edit_sheet`,
`apply_schematic_cleanup` and `rename_project` when it hits a schematic lock) now use
the same `conflict` refusal formatter as `add_schematic_component`,
`batch_place_components`, `apply_template`, `batch_add_schematic_net_label` and
`annotate_schematic`'s writer path (#1310):

- `error.kind` stays `conflict` and `error.paths` stays a single-element array naming
  the locked schematic path, now formatted with `display_path` so ordinary Windows drive
  and UNC paths omit the `\\?\` verbatim prefix (paths Windows would reparse
  differently, such as over-`MAX_PATH` or reserved-device paths, keep their prefix).
- `message` now names both the KiCad lock file path and the refused tool, and
  distinguishes a lock path that could not be checked from one that is present.

Tools that report schematic locks under another contract (`delete_schematic_component`,
`fix_connectivity`, datasheet enrichment, `move_schematic_objects_between_sheets` and
hierarchy-scope `annotate_schematic` preflight) and board (`.kicad_pcb`)
`unsafe_file_fallback` refusals are unchanged. Callers handling `conflict` refusals can
keep matching `error.kind == "conflict"`; callers that detect KiCad editor locks
specifically from the message text (since `conflict` also covers revision and
transaction conflicts) should update from `"Schematic '...' has a KiCad editor lock."`
to `"KiCad's editor lock"`.

### `list_schematic_junctions` lists junction dots, and `find_orphan_items` reports one on no wire (minor release)

A new tool in `sch_analysis`
([#1446](https://github.com/Copperpour/Copperpour/issues/1446)) takes `schematic` and
returns `count` and `junctions`, each with `x`, `y` and `uuid`, the identifier
`batch_delete` takes. `find_orphan_items` also reports a junction dot that no wire or bus
reaches, as `floating_junction` with its `x`, `y` and `uuid`, and counts it in
`orphan_count`. A caller that reads `orphans` by `type` sees the new type; a sheet that
carries such a dot no longer comes back with no orphans.

### Library searches read the project's libraries first (minor release)

`search_symbols` and `search_footprints` now search the project's library table before the
global one, in the project table's order. Before, `search_symbols` searched the global
libraries first and stopped at `limit`, so for a common query KiCad's stock libraries
filled the result and the project's symbols never appeared. `search_footprints` read only
the global `fp-lib-table` and never found a footprint in a project library (#1311).

`search_footprints` takes `project_dir`, as `search_symbols` does, defaulting to the
configured project. Both searches take one row per nickname, the project's over the global
one, and leave out a library whose winning row is `(disabled)`; for `search_footprints`
both are new. Callers that relied on the global libraries coming first should read the
`library` of each result instead of its position. KiCad's own library list still keeps
the global rows first; only the search order changes. Reading or placing a footprint by
`Library:Footprint` resolves its library as before, a disabled one included.

The project's or the global library table, when it exists but cannot be read, is now
refused by both searches, as `list_symbol_libraries` and `list_footprint_libraries` refuse
it. Before, it was searched as a table without libraries, and the answer could be no
matches. A table that does not exist still holds no libraries. A table nested in one of
the two that cannot be read is still left out, as before and as KiCad leaves it out.

### New tool `set_routing_lock` (minor release)

`set_routing_lock` (`pcb_copper`) locks or unlocks existing tracks, arcs and
vias on the board open in KiCad. Select them by `uuids`, by `nets` (every
routing item on those nets) or with `all: true`, optionally narrowed by
`item_types` (`track`, `arc`, `via`), and set `locked` to true or false. Like
`set_via_positions`, it runs as a dry run by default, and applying needs that
dry run's `plan_revision` as `expected_plan_revision`. The apply is one KiCad
commit and undo step, every changed item is read back, and nothing is saved.

Items already in the requested state are counted in `already_in_state_count`
and not sent. Requested nets with no track, arc or via at all, whatever
`item_types` asks for, are listed in `nets_without_routing`. UUIDs match in
either case. The revision covers the request itself as well as the items it
resolves to: a reordered list or the default `item_types` spelt out is the
same request, but a net added that selects nothing makes the plan stale.

It refuses before any write:

| Condition | Error kind |
| --- | --- |
| A requested UUID is not a track, arc or via, or not of `item_types` | `plan_blocked` with `reasons` |
| KiCad's reply to a `uuids` selection holds an item that wasn't requested | `plan_blocked` naming it |
| A read before any commit gets no usable reply | `plan_blocked`; nothing was sent |
| The board, the request (`uuids`, `nets` or `all`, and `item_types`), the items it resolves to, or `locked` changed since the dry run | `stale_target` |
| `dry_run: false` without `expected_plan_revision` | `invalid_argument` |
| The board is not open in KiCad | `wrong_document` |

The request is resolved on the board before the revision is compared. So a
UUID from the dry run that is no longer a track, arc or via on the board is
`plan_blocked`, even though the board also changed (`stale_target`). A caller
that retries on `stale_target` should stop on `plan_blocked`.

A commit KiCad refuses is dropped and reported as `plan_blocked` once the
original lock states read back. After a commit, every selected item is read
back, those already in the requested state included. A readback that does not
match the plan, or a publish or drop KiCad does not acknowledge, is
`mutation_outcome_uncertain`, with the `uuids` to inspect before retrying. An
unacknowledged publish is never rolled back blindly. A read inside the commit
that gets no reply drops the commit, and is uncertain only if KiCad doesn't
confirm the drop. A lost `BeginCommit` reply leaves no commit to drop, so it is
uncertain too: no update was sent, but the commit may still be open. A missing
`GetItems` reply, or one naming another board, is refused, not read as a board
without routing. A `GetItemsById` reply naming another board is refused too,
and the board text must name the requested board. These refusals come before
anything is planned, as `handler_error`: KiCad shouldn't send such a reply.

A reply that arrives late inside the commit is recovered as
`set_via_positions` recovers one:
Copperpour drops the commit, KiCad confirms the drop, and the board text
reads back as it was before the commit. That is `ipc_batch_recovered`, with
the board unchanged and `retry_safe: false`. Run a fresh dry run rather than
repeating the apply. `plan_blocked` is kept for a refused commit whose original
lock states read back through the ordinary drop.

`export_specctra_dsn` keeps locked straight tracks and through vias as fixed
routing and refuses any unlocked one, so lock the copper to keep and remove the
copper to re-route before exporting. It refuses routed arcs and blind, buried
or micro vias whether locked or not: locking one does not make a board
exportable. Before this tool, locking needed KiCad's GUI.

### Settings can register MCP clients and update native guidance (minor release)

Copperpour Settings reports user-level Codex, Claude Code, and Antigravity MCP
registration. Select **Install Copperpour MCP** to add the current executable
to a detected profile, then restart the client. The generated command uses the
new `--stdio` server flag to select standard input/output for that launch,
including when the base configuration selects HTTP or both transports.
Settings recognizes existing stdio or dual-transport entries with an absolute
server config path, including a symlink to a readable regular file. It checks
the configuration without opening the client or binding its HTTP address.
Client profile files still need to be regular files for automatic edits.
Setup actions are disabled while the Settings session is closing.
Close the client or finish saving settings before registering. A client can
save between Copperpour's final profile revision check and replacement.
Before restarting after a downgrade to a binary without `--stdio`, disable
the generated entry or restore a manual entry that serves stdio. Keep the
flag for any entry that still points to a supporting binary.
For conflicting entries or unsupported profiles, inspect the client configuration
and follow the
[manual setup instructions](../README.md#step-2-register-the-mcp-server).

Antigravity detection checks for its CLI on PATH or an existing
`~/.gemini/config` directory. Registration writes `mcp_config.json` with
a stdio command and preserves unrelated entries. A disabled Copperpour entry
or one using `serverUrl` is a conflict. Review the entry in Antigravity before
retrying.

**Update guidance** uses the install manifest (for Claude Code and Codex) or
the `.copperpour-skills.json` ownership marker (for Antigravity under
`~/.gemini/config/skills`) to preserve local edits.
Guidance refreshes, including those checked by `get_installation_info`, use
revision-checked replacements for unmodified files and Claude hooks. If a target
changes during the update, that item can remain out of sync. Antigravity checks
a retired skill's contents before deleting it. An external edit can land between
that check and deletion. Wait for edits to finish before starting a guidance
update.

The Settings updates share a per-home lock with `copperpour init` and
`copperpour uninstall` for the same guidance target. Retry after the other
operation finishes if the lock is busy. Antigravity reports confirmed file
changes if an update stops partway through and reports uncertain verification
after a failed readback. Inspect the files and status before retrying.

Copperpour stages newly bundled files on the same filesystem and keeps
publication evidence until it verifies the updated ownership record. On Unix,
it syncs the record's directory before removing the evidence. A retry checks
file identity and digest before recovering ownership for files still in the
bundle. Identical files supplied outside Copperpour stay untracked. If an
existing file was replaced just before its ownership record failed to save,
retry with the same bundle to repair its record. A subsequent bundle can
leave that file for manual review. If a staged file's target is missing, a
Settings retry leaves it missing for manual review. Use an explicit install to
restore it. When the guidance filesystem cannot create hard links, explicitly
install new guidance with `copperpour init --client codex`, `--client claude`, or
`--client antigravity`. Save local edits first. Codex and Claude Code init can
replace differing files. Antigravity init refuses edited or unowned files.

For Claude Code and Codex, the next server session retries failed updates
and repairs stale ownership for files that match the bundle. If an update
stopped after saving the current manifest, startup or **Update guidance**
finishes advancing the install marker once the guidance is current.

### KiCad files nested deeper than 256 lists are refused (patch release)

`parse_sexp` and the schematic editor's parser, which read whole KiCad files for the
tools, now stop at a list nested deeper than 256 levels with a parse error at the
offset of its `(`. Each tool reports it as it reports any other file it cannot parse.
`get_symbol_info` and `list_symbols_in_library` now report a library they cannot
parse, too deep or otherwise, as `malformed_file` instead of `handler_error`, so they
no longer file a bug report. Before,
such a file parsed up to about 1,500 levels on a 1 MiB stack and, past that,
overflowed the stack and ended the server (#1291). KiCad 10.0's own files nest at most
9 levels, so no file KiCad writes is affected; callers need not change anything.

### `create_symbol`, `rename_symbol` and the save order read `{slash}` in symbol names as `/` (patch release)

KiCad reads `{slash}` as `/` in a library symbol's name, so `D{slash}1` and `D/1` name one
symbol.

- `create_symbol` refuses a name the library already has in the other spelling
  (`invalid_argument`, field `name`), and the refusal names the spelling the library
  stores, as `delete_symbol` takes it. Before, it appended a second symbol of that name.
- `rename_symbol` changes the Value when it equals the old name as KiCad reads it, as
  KiCad's symbol editor does. Of a symbol stored as `D{slash}1`, a Value `D/1` now follows
  the rename and a Value `D{slash}1` is now kept. When the Value changes, the answer's
  `value.previous` is its text before the rename.
- Symbols of one inheritance depth sort by their name as KiCad reads it: a `B{slash}1`
  sorts as `B/1`, before `B0`. This decides where `derive_symbol` and `copy_symbol`
  insert a new symbol, and whether `rename_symbol` finds the library in KiCad's order,
  moves the renamed symbol and answers with `moved`. `rename_symbol` also counts a
  parent named in the other spelling towards the depth, as `derive_symbol` already
  does.

### `rename_symbol` and `derive_symbol` read `{slash}` in symbol names as `/` (patch release)

KiCad reads `{slash}` as `/` in a library symbol's name and in its `(extends …)`, so
`R{slash}1` and `R/1` name one symbol, and of two such symbols only the later survives
when KiCad loads the library.

- `rename_symbol` and `derive_symbol` refuse a new name that another symbol of the
  library has in the other spelling, and the refusal names the spelling the library
  stores, as selectors such as `symbol_name` take it. Before, they wrote a second
  symbol under that name.
- `rename_symbol` refuses a new name that only respells the symbol's own name, as there
  is nothing to rename. A symbol whose `(extends …)` names the old name in the other
  spelling now extends the new name too. `symbol_name` still takes the name as the
  library writes it.
- `derive_symbol` finds a `parent` written in the other spelling, and writes the new
  symbol's `(extends …)` and the answer's `parent` as the library spells the parent. A
  parent the library lacks is refused with the error field `parent` instead of
  `symbol_name`.
- A symbol to rename, or a parent to derive from, that the library holds in both
  spellings is refused as `ambiguous_target`, as `copy_symbol` already refuses one.
- Where a derived symbol's chain of `(extends …)` names a parent in the other spelling,
  and the library holds that parent once, `get_symbol_info` and `derive_symbol` now
  follow it: the answer has the root's pins and `graphics`, and the `attributes` of an
  immediate parent written that way. `derive_symbol` counts the inheritance depth
  through it to choose where a new symbol goes in KiCad's save order, and finds a loop,
  a power root, keywords and footprint filters through it.

### `update_pcb_from_schematic` adds footprints with their rule areas and reads them back (minor release)

The v0.19.0 note
[Typed placement and the library refresh carry rule areas inside footprints](API_MIGRATIONS.md#typed-placement-and-the-library-refresh-carry-rule-areas-inside-footprints-minor-release)
listed `update_pcb_from_schematic`, but a footprint the sync added had no rule areas, and
the answer did not say so. An addition now carries them, on the front and unrotated.
Unlike placement, which sends every copper layer the library names, the sync keeps only
the library's copper layers that the board has, as the library refresh does; a front-only
keepout stays on the front. An apply that adds a footprint with a rule area reads the
board's copper layer count first.

Staging now counts each added footprint's rule areas as part of its box, so a keepout that
reaches past the courtyard, such as an antenna keepout, is staged clear of the board and of
the other staged parts. Such a footprint takes more room in the staging columns than
before, and a plan can now be refused with `staging_out_of_range` because of its rule
areas.

After an apply, the sync compares the rule areas of each footprint it added, updated or
replaced with those it sent. A footprint whose rule areas KiCad did not keep gets a
`board_readback_differs` diagnostic and is left out of the applied counts, so the outcome
is `partial`, or `uncertain` when another part of the readback could not be checked;
inspect the footprint before relying on it. A footprint whose rule areas cannot be read
back is left unverified, as one with an unreadable pad is.

KiCad drops the repeated last point of a library rule-area outline that ends where it
starts. Outlines are compared without that point, so a repeated closing point alone gives
the sync no `board_readback_differs` diagnostic, and `update_footprints_from_library` no
longer plans a rule-area change for it or reports an uncertain readback.

### `update_pcb_from_schematic` sets each pad's pin function and type (patch release)

The sync now gives each pad of a footprint it adds or updates the pin function and
electrical type of its schematic pin, from the exported netlist, as KiCad's Update PCB
does ([#895](https://github.com/Copperpour/Copperpour/issues/895)). A pad no pin has
gets neither.

- A footprint whose pads' pins are missing or differ from the netlist's is planned as an
  update. Footprints an earlier sync placed have none, so the next sync of such a board
  plans an update for each of them.
- Each planned `add` change has a `pad_pins` object, by pad number, of every pin its pads
  receive, each `{pin_function, pin_type}`; `pin_type` is spelled as the netlist spells
  it, such as `input` or `passive+no_connect`. Each `update` lists only the pads whose
  pin changes; an empty pin clears one.
- A replaced footprint's pads take the netlist's pins, not the old pads'.
- A footprint that owns groups, reference points or variants and differs only in its
  pads' pins is left out with a `footprint_sheet_not_updated` note, as one that differs
  only in its sheet is.

### `transform_pcb_items` and `set_teardrop_settings` match UUID-bearing children by UUID in board-text readback (patch release)

When KiCad serializes a footprint after a rotation or update, it may reorder
UUID-bearing children such as `fp_line`, `fp_rect`, `fp_poly`, `pad`, and
`property` entries. Previously, post-commit board-text readback paired children
inside a block by position, causing `transform_pcb_items` to report a false
`mutation_outcome_uncertain` (`fp_line[…]/uuid: value changed`) on valid turns.

Both `transform_pcb_items` and `set_teardrop_settings` now pair direct
UUID-bearing children by UUID (while continuing to compare non-UUID children in
order). Pure serialization reorders no longer fail readback, and genuine
additions, removals, or duplicate UUIDs inside a block report the specific child
UUID (`appeared`, `is gone`, or `changed count`) under
`mutation_outcome_uncertain`. No caller action is required.

### `update_pcb_from_schematic` names copper left on a reassigned pad's old net (minor release)

The `routed_pad_net_change_acknowledged` note said KiCad's commit carries the
tracks joined to the pad. KiCad moves the copper connected to a pad only when
it reaches no pad keeping another net, and the note now says so.

After an acknowledged apply, the response names two kinds of copper left on a
reassigned pad's old net. It is not a list of all copper on that net: zones, and
tracks, arcs and vias not connected to the pad on an old net still in the
schematic, are not named. The counts and the outcome are unchanged:

- `connected_copper_on_old_net`: a track, arc or via connected to the pad
  stays on the pad's old net. It carries `reference`, `net_change` and `kiid`.
  The item can still connect a pad that keeps that net, so reroute it rather
  than delete it. When KiCad's list for the pad, read before the commit,
  holds a filled copper zone, only copper reached from the pad's centre
  through track and arc ends and via centres that meet exactly, layer by
  layer, is named this way; a via joins the layers its drill spans.
- `connected_copper_through_zone`: the other tracks, arcs and vias in that
  list that are still on the pad's old net after the commit, counted in one
  note per pad when there are any. It carries `reference` and `net_change`.
  Copper joined to the pad only through the zone can stay on a net still in
  the schematic; inspect them for a direct route to the pad, for example one
  ending off the pad's centre.
- `track_net_not_in_schematic`: a track or arc not already named as
  `connected_copper_on_old_net` stays on an old net that left the schematic.
  It carries `kiid`. Reroute or delete it.

When the check cannot run, for example on KiCad before 10.0.1, or KiCad lists a
pad or its connected copper without a KIID, a `connected_copper_unchecked` note
says so, and `routed_copper` and `drc` are still reported. Tracks left on a
reassigned pad's old net that left the schematic are still named when the routed
copper could be read before and after the commit. Tracks left on other nets that
left the schematic are not named. What the sync now moves to no net, and when
that note comes in the dry run or makes the apply `partial`, is in
`update-pcb-from-schematic-unused-net-copper.md`.

### `update_pcb_from_schematic` moves copper on a net KiCad removes to no net (minor release)

KiCad's Update PCB removes each net that no pad holds after the update, and
the copper still on it goes to no net. When such a net has also left the
schematic, the plan now moves that copper to no net in its commit, and lists
each item in `copper_net_changes` with `to` empty. The net itself is not
deleted from KiCad's net list; only the items leave it.

- Each track and arc on the net, except copper KiCad lists as connected to an
  acknowledged reassigned pad. KiCad's commit moves copper routed to pads that
  all take one new net, so the plan leaves it. Copper routed only to pads that
  take two different nets, or no net, stays on the old net in KiCad, so the
  plan moves it to no net. Copper joined to the pad through a copper zone, or
  by a route the zone check cannot follow, is left as well, and the apply
  counts any of it still on the old net in `connected_copper_through_zone`.
  `kind` is `track` or `arc` for these entries.
- Each via and copper zone on the net that neither the pads moving off the net
  nor a pad connected to the zone gives a new net. This includes a zone whose
  net name starts with a schematic net's name, which is still not given a new
  net. Before, these stayed with a `via_net_not_in_schematic` or
  `zone_net_not_in_schematic` note. The note now comes only when a pad keeps
  the net.

A plan whose only change is such a move is `ready`, not `noop`, for example
after a footprint was deleted in the editor and its tracks were left. The moves
are part of the plan revision. The apply reads each item back and counts it in
`coverage.copper_net_changes`. An item that reads back on another net is
`board_readback_differs`. A read that fails is `apply_readback_unchecked`, as
for vias and zones.

The copper connected to each acknowledged reassigned pad is now read when the
plan is made. Before, it was read just before the commit. A dry run reads it
only when a track is on a net the schematic does not have. KiCad busy or not
ready for that read refuses the plan as `plan_blocked`, as other planning reads
do. Any other failure is a `connected_copper_unchecked` note in the dry run as
well as the apply, for example on KiCad before 10.0.1, or a reply without a
payload, which was read as an empty list before. Then no track on a net such a
pad leaves for another net is moved, and the apply is `partial` when the plan
left such a track on a net KiCad removes, whether or not KiCad's commit then
moved it. When the apply's copper check runs, it names the tracks left on
a net that left the schematic with `track_net_not_in_schematic`, as before.

### `upgrade_library` compares a symbol's private fields (patch release)

A library symbol's private field, written `(property private "NAME" "VALUE" …)` as in
KiCad's stock `Device:Crystal_GND24`, was compared as a field named `private` whose text
was the field's name. An upgrade that changed a private field's text, or lost any private
field but the last, could therefore pass the check and be applied. `upgrade_library` now
compares each private field under its own name and text, and compares which fields are
private. A difference in either is reported like any other content difference and refuses
the apply as `plan_blocked`. No argument or response key changes.

### `add_zone` sets thermal relief and island removal; `list_zones` lists zone settings and outlines (minor release)

`add_zone` and its alias `add_copper_pour` take `thermal_gap` and `thermal_spoke_width` in
mm, and `island_removal` (`always`, `never` or `area`) with, for `area` only,
`min_island_area_mm2`. `pad_connection` also takes `thermal_pth`: thermal reliefs on
plated through-hole pads, other pads solid. Left out, each is KiCad's default for a new
zone, as the tool sent before (0.5 mm, 0.5 mm and `always`), but for the spoke width
below; `area` without an area takes KiCad's 10 mm². The response is unchanged;
`list_zones` reads the settings back.

KiCad's fill draws no thermal spoke narrower than the zone's minimum width. A
`thermal_spoke_width` left out is therefore `min_width` where that is wider than 0.5 mm,
where before it was 0.5 mm; one given narrower than `min_width` is refused, as KiCad's
zone dialog refuses it.

`list_zones` gives each copper zone its `priority`, `clearance`, `min_width`,
`pad_connection`, `thermal_gap`, `thermal_spoke_width`, `island_removal` and
`min_island_area_mm2`, named as `add_zone`'s arguments, and so does the zone row
`delete_zone` returns. From a saved board, a setting KiCad's parser defaults when the
file leaves it out reads that default (`priority` 0, `pad_connection` `thermal`,
`island_removal` `always`); a clearance, minimum width, thermal value or island area the
file leaves out reads null, as does a value `add_zone` does not name, live or saved.
`min_island_area_mm2` is null unless `island_removal` is `area`. Rule-area rows are
unchanged.

With `include_outline: true`, `list_zones` also gives each zone, copper or rule area, its
outline in mm, live and saved alike. `points` is the outline in the form `add_zone` and
`add_rule_area` take, `[{x, y}]`, when the zone is one polygon with no hole and no arc.
Otherwise `points` is null and `polygons` gives it: each polygon an `outline` and its
`holes`, each a path of corners `{x, y}` and arcs `{type: "arc", start, mid, end}`, as
KiCad holds them. Each path KiCad saved, `points` too, is in its order, closed back to its
start, which is not repeated at its end, and with an arc's start and end not repeated as
corners. A path written some other way, including by `add_zone`'s file path, is given by
the saved board's reader as the file holds it, a repeat of its start at its end included,
and by KiCad's live answer as KiCad loaded it, without the repeat; the two agree once
KiCad saves the board. A saved board holds one polygon, as KiCad saves only the first;
KiCad's live answer can give more. Both are null for an outline that cannot be read, and
`polygons` is empty for a zone with none. Without `include_outline` the rows are as
before.

## v0.19.0

### `add_fastener_keepouts` places keep-outs round fastener holes (minor release)

New tool in `pcb_rule_areas`. Pass `board`, `centers` (`[{x, y, name?}]` in mm, for
example hole centres from `get_component_pads`), copper `layers`, and either
`diameter_mm` or a named `fastener`. Each centre gets one rule area: a regular polygon
round a circle of that diameter plus `clearance_mm` on the radius. Every vertex lies
outside the circle and every edge is tangent to or outside it, so the rule area never
cuts into the circle. The vertex count is the smallest that keeps every vertex within
`max_error_mm` (default 0.005 mm, at least 0.002 mm) of the circle, with vertices on
whole micrometres for Freerouting.

`fastener` names a size at its standard's maximum: `iso7045_m2` to `iso7045_m4` (pan
head, ISO 7045 dk max), `iso4762_m2` to `iso4762_m4` (socket head, ISO 4762 knurled dk
max) and `iso7089_m2` to `iso7089_m4` (plain washer, ISO 7089 d2). The response's
`circle.fastener.source` names the table.

Keep-out flags default to tracks, vias and copper pours disallowed, pads and footprints
allowed; pass `keepout_*` to change them. Names default to `<name_prefix>_<n>`
(`KEEPOUT_1`, ...); a name already used by a zone on the board, or given twice, refuses
the plan as `plan_blocked`.

The default `dry_run` returns the polygons and a `plan_revision` covering the whole
board as read. Apply with `dry_run: false` and that revision as
`expected_plan_revision`; a board changed since the dry run refuses as `stale_target`
without writing. With the board open in KiCad, every keep-out is created in one undoable
commit, read back by KIID and followed by a zone refill. Otherwise the saved board is
written once and read back; the saved-file path writes only KiCad 10 boards (format
20260206 or later) and refuses older formats as `plan_blocked`.

### Add `add_symbol_pin` (minor release)

`add_symbol_pin` (toolset `library_maintenance`) adds one pin to an existing library
symbol, the counterpart of `delete_symbol_pin` agreed on #716. It takes the properties
`create_symbol` takes for a pin (`number`, `name`, `type`, `style`, `x`, `y`, `angle`,
`length`, `hide`), into a `unit` and `body_style` the symbol already draws (default 1
and 1). The pin is written as KiCad writes one, where KiCad's save puts it, with the
name and number text size of the symbol's first pin (1.27 mm without pins).

Refused before writing:

- a number another pin already has, unless the two are in different body styles, the
  pins KiCad's symbol checker reports as duplicates;
- a unit and body style the symbol does not draw;
- a derived symbol, whose pins are its root's.

The answer gives the `added` pin and `derived_symbols`, the symbols that extend this
one and so get the pin too. `warnings` names a pin off the 1.27 mm grid.

### Apply a reviewed schematic split (minor release)

`sch_hierarchy` adds `apply_schematic_split`. It stages selected circuit objects
for an existing direct child, cuts the specified crossing wires, and connects
matching parent sheet pins and child hierarchical labels. The designer chooses
each port and explicitly keeps the scope of existing global nets.

Dry run is the default. Both dry run and apply need `kicad-cli` to compare the
uncut project with the finished hierarchy. Apply requires the exact `plan_revision`
from the dry run as `expected_plan_revision`. It updates the same-named PCB in
the transfer journal when the PCB changes can be verified; otherwise it refuses.

`plan_schematic_split` remains a read-only report. Its revision identifies the
sheet it read and cannot authorize a split. The ordinary cross-sheet move still
refuses connections that cross its selection boundary. See
[cross-sheet transfer](CROSS_SHEET_TRANSFER.md#splitting-a-circuit-behind-sheet-pins)
for the split arguments, preview and recovery.

### S-expression parse errors report failure offset and bounded excerpt (minor release)

Offline tools that parse KiCad S-expression files — including
`check_schematic_page_fit`, `check_schematic_wire_runs`, and `add_mounting_hole` — now
report the failing byte offset and a bounded single-line escaped excerpt (at most 160
escaped characters with a trailing `…`, or `at end of input`) when a file does not
parse, instead of `offset 0` followed by the entire remaining file text.
`get_solder_mask_settings` and `set_solder_mask_settings` already truncated their
parse-error reason to 200 characters and now report the real failing byte offset and
bounded excerpt (or `at end of input`). `upgrade_library`'s unreadable-files refusal
keeps its offset-only per-file summary and now reports the real non-zero byte offset
for truncated list documents.

Structured `error.kind` values (`malformed_file`, `invalid_argument`, `handler_error`)
and tool recovery guidance are unchanged. Callers that parse free-text `message` or
`error.reason` strings from S-expression parse failures should rely on `error.kind`
rather than matching raw `nom` debug output.

### Schematic overlap checks report fields overlapping their own symbol (minor release)

`check_schematic_overlaps` and `check_placement` can now return `field_own_body_overlap`
and `field_own_pin_overlap` in `overlaps`. The `a` object identifies the visible Reference
or Value by `symbol_uuid`, `unit`, and `field`, and `b.pin_number` names the pin for a pin
finding. The check compares the text run with each body shape's enclosed area and
stroke, or the visible pin stem, using the saved rotation, mirror, unit, and body
style. Open, unfilled shapes count only at the stroke. It honors rounded corners,
approximates arcs and Bézier curves with chords, and leaves patterned shapes
unresolved. Where no width is saved it uses KiCad's default pen. It does not compare
individual letter outlines or pin decorations; the shortened straight lead on a
decorated pin is checked using KiCad's default pin symbol size. The check does not
read plot settings from the project file.

`overlap_count` includes these findings, so an unchanged saved sheet that previously
reported zero overlaps can now report a positive count. A cleanup loop that cannot
move fields can retain its previous stop condition by excluding rows whose `type`
is `field_own_body_overlap` or `field_own_pin_overlap`, then counting the remaining
`overlaps` rows. Handle or report the excluded findings separately as field placement
issues.

Treat entries in `field_own_overlap_unresolved` as incomplete, even if the tool found no
overlaps for that field. These entries can also accompany findings from the geometry the
tool could measure. The tools still read only the saved sheet. No arguments, field
placements, autoplace previews, or layout scores change.

### `copperpour --version` identifies development builds (patch release)

For a development build, `copperpour --version` and `copperpour -V` append the
short Git commit as SemVer build metadata, for example `copperpour 0.18.0+fce0e5be`.
Release builds and builds without Git metadata still print the package version.
Scripts comparing package versions can strip the `+<commit>` suffix.

`get_installation_info` reports the full label in
`installation.binary_on_disk.version`. A successful `reload_server` response reports
the full on-disk label in `candidate_version` and the serving process's plain package
version in `running_version`. Both tools compare package versions for ordering.

When a server started from an earlier build probes a development binary with this
suffix on disk, `get_installation_info` reports `newer_than_running: null` and
`reload_server` refuses the version comparison, even with `allow_same_version=true`.
Restart the MCP client once to launch the new binary. After that, reloading a build
with the same package version still requires `allow_same_version=true`.

### Block changed embedded export metadata in `compare_schematic_layout` (patch release)

The layout comparison now returns `blocked` when a retained symbol changes its
embedded Description, `ki_keywords`, or `ki_fp_filters`, or when a selected pin
alternate changes the pin's function or electrical type. The reasons name the
symbol and the changed field or pin. Embedded metadata is separate from the
placed Description and Footprint fields, which are still compared.

An unused alternate does not change the pin's export metadata. Drawing edits and
pin text styling are still evaluated as layout changes when the other checks
pass. The tool reads only the two saved sheet files and does not run KiCad or
write either input.

### `compare_schematic_layout` can accept proven export-neutral library edits

Some embedded symbol changes that returned `blocked` can now receive a normal
layout verdict. The exceptions cover an unplaced pin move that preserves export
order, an equivalent spelling of an isolated unplaced numeric stack, and a
name change to an unused slot in a proven secondary alias. When the saved
inputs cannot establish an exception, the tool uses the exact metadata checks.
The response fields and arguments are unchanged.

### `compare_schematic_layout` can compare unchanged project-relative fields (patch release)

The saved-sheet comparison can accept an unchanged `${KIPRJMOD}/…` symbol
field when both snapshots are provably revisions of the same owning project
and have the same saved text-variable context. A renamed snapshot beside the
current sheet can qualify if its sheet UUID and saved instance records match
the verified owner and it has no conflicting owner. A second `.kicad_pro` in
the same folder can prevent the proof if it claims either sheet or is named
for one of the snapshots and supplies different text variables.

Changed field text and other unresolved expressions can still block.
If distinct snapshots contain `${KIPRJMOD}` and the project context cannot
be proven, even byte-identical or drawing-only comparisons can now block.
The extra check also refuses exported dependencies it cannot verify in that
context, including Netclass lookups. Pass the current saved sheet as
`schematic` and the earlier revision as `baseline`. The tool reads saved
project context for this proof and does not write either input.

### Configuration save refusals use structured errors (minor release)

Served MCP calls already refuse a missing or null `value` with
`invalid_argument`. The direct `save_user_config` and `save_project_config`
handlers now return the same kind and name the `value` field. Pass a
non-null JSON value to save a setting.

If the updated configuration cannot be serialized, the save tools and
`add_design_rule` retain `handler_error` and return it as structured JSON
before persistence. `error.reason` contains the target path and serializer
diagnostic. Write and readback failures keep their existing behavior.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. Success responses are unchanged.

### `connect_pins` reports the shared outcome envelope (minor release)

`connect_pins` adds `outcome` to results from the tool. Keep using `connected` and
`path` for a drawn route, `already_connected` with `x` and `y` for verified pin-tip
contact, and `error.kind` for errors. MCP argument validation still runs before the
tool and returns its existing error without an outcome.

- `complete`: The tool read back the saved replacement, or verified pin-tip contact
  on the original sheet and wrote nothing.
- `failed`: The tool wrote nothing. `source` is `preflight` if it could not
  read and parse the sheet. Correct the refusal and retry when appropriate.
- `uncertain`: The tool replaced the file, but could not verify the write. Reload
  the exact saved sheet. If the route is present, stop. Retry only after confirming
  that none of the route remains. If some segments remain, reconcile them before
  retrying.

An unverified replacement still reports `mutation_outcome_uncertain` and counts
as an error. It now also appears as `uncertain` in `get_recent_calls` and increments
the `uncertain` count for `connect_pins` in `server_stats`.

### Connectivity readers refuse a sheet with an unresolved symbol (minor release)

`get_component_nets`, `get_connected_items`, `get_net_components` and
`find_single_pin_nets` now refuse with `malformed_file` when a placed symbol on
the sheet has no definition in its `lib_symbols`, as `get_net_connections`
already did. Such a symbol contributes no pins, and an unresolved power symbol
can leave a pin's net unnamed, so the answer came back short or empty with
nothing to say so: `get_component_nets` gave the component `pins: []`. The
reason names each unresolved symbol, for example `R1 (lib_id 'Device:R')`. Fix
the sheet in KiCad (Tools > Update Symbols from Library, or restore the library
the symbol came from), then ask again.

`find_single_pin_nets` checks the project's other sheets the same way: when one
of them has an unresolved symbol, it no longer counts that sheet's pins, and the
answer falls back to the per-sheet result with `cross_sheet_unverified` set, as
when the project cannot be read.

### `create_footprint` uses back layers for back-only copper pads (patch release)

New back-only footprints place the optional silkscreen outline and pin-1 dot on
`B.SilkS` and the fabrication outline on `B.Fab`. The Reference and Value
fields are mirrored on `B.SilkS` and `B.Fab` respectively. The pad coordinates
stay as specified. Front-only and two-sided footprints still use front silk
and fab graphics and fields. `import_jlcpcb_part` uses the same generator, so
these changes also apply to its generated outlines and fields for back-only
pads.

Calls use the same arguments. Update downstream layer filters for newly
generated back-only footprints. With `create_footprint`, regenerate at a new
path or pass `replace_existing: true` to replace the complete footprint file.
Re-importing the same part with `import_jlcpcb_part` replaces its existing
footprint at the same path and applies the new layers to the generated artwork
and fields.

### Add `derive_symbol` (minor release)

`derive_symbol` (toolset `library_maintenance`) adds a symbol that extends another
symbol of the same `.kicad_sym` library, as KiCad's New Symbol dialog does with "Derive
from existing symbol" (#834). It takes `library_path`, `parent` and `name`, the
dialog's options `keep_footprint`, `keep_datasheet`, `transfer_user_fields` and
`keep_user_field_content` (all false by default), and the field arguments
`set_symbol_properties` takes (`reference_prefix`, `value`, `footprint`, `datasheet`,
`description`, `keywords`, `fp_filters`, `fields`), applied on top, so an explicit
`value` or `datasheet` wins over the copied Value and over `keep_datasheet`.

The symbol is written as KiCad 10 saves it, where its save order puts it, with the
parent's keywords and footprint filters, which KiCad writes for a derived symbol
without its own. A name the library already has, a parent it lacks, a parent whose
chain of `extends` loops, and a parent without KiCad 10's mandatory fields are refused
before anything is written. The name is escaped as the dialog escapes it: a space inside
becomes `_`, and a `:` is stored as `{colon}`; a power symbol's Value is that name.

The answer is the new symbol as `get_symbol_info` reports it (`name`, `properties`, and
the root's `pins` and `graphics`), with `library_path`, `parent` and the field
`changes`.

### Numbered placement designator checks return structured errors (minor release)

When `add_schematic_component` or `apply_template` cannot read designators
from its in-memory schematic candidate, the refusal now returns
`error.kind: "plan_blocked"`. `error.operation` names the tool, and
`error.reasons` includes the schematic path and diagnostic. Use `message`
for display. This check runs before saving; the error alone does not establish
that the saved file is malformed.

`add_schematic_component` also attaches `outcome` to the structured refusal.
It reports `status: "failed"`, `source: "preflight"`, zero completed placements
and a whole-request retry after the reported condition is corrected.

`batch_place_components` reports this failure as `failures[].kind:
"plan_blocked"`, retaining the diagnostic text in `failures[].message` and
`errors[]`. Existing partial-batch behavior is unchanged: only items that
pass placement preflight can be saved. A numbered reference already held
by an unrelated symbol still returns `invalid_argument`.

### DRC reports the checked board snapshot and check coverage (minor release)

`run_drc` and `get_drc_violations` report `sources` and `source_evidence` in their
summaries and optional full reports. `source_evidence.board_sha256` identifies the
stable saved PCB bytes before and after the CLI check. The CLI still reads the
saved board; `live_board_synced` records an exact-board save verified before it ran.
An observed parity comparison also identifies its separate saved schematic root,
including the legacy `.sch` root when KiCad falls back to one.
Saved-only runs now return `conflict` without a report if the board changes during
the check. Complete other board edits before running DRC.
Before starting the CLI, a missing saved board returns `file_not_found` and a
non-regular board path returns `invalid_argument`.
The report destination may not replace the board, its direct DRC sidecars, or a
schematic sheet, or create a directory at one of their paths. Use a separate
report path with a non-schematic extension. Copperpour refuses publication
if it cannot establish that the path is separate from the board and its
same-stem sidecars.
If the destination changes after preflight, publication can return `conflict`
with the DRC receipt.

Both summaries now carry `outcome`, `ignored_checks`, `creepage_skipped`, and
`ownership_diagnostic`. Existing totals and filters keep their meaning. Check for
`outcome.status: "partial"` before interpreting zero violations: KiCad can return
findings without checking every category. Disabled rules in `ignored_checks` were
not evaluated. `ignored_checks_diagnostic` explains a malformed list; `null`
`ignored_checks` does not mean KiCad evaluated every rule. A malformed findings
category fails the check; an omitted optional category remains unavailable.
If report publication fails after a verified save, the error retains the DRC
receipt and coverage diagnostics. Use saved-file DRC
to recover the report without repeating live refill or save. A report destination
locked by KiCad retains its typed refusal even after a synchronized save. Inspect
the output first when `report_publication` is `unverified`:
`mutation_outcome_uncertain` names the report path because the write might
already be on disk. If synchronization fails after KiCad accepts the fill request,
`zone_refill_requested` records the request without claiming that the fill
completed. If the check itself fails after verifying a
save, compare `last_verified_save.board_sha256` with the current saved PCB. A
matching digest permits a new saved-file check against the current rules and
schematic; it does not reproduce an earlier report.

### Place a library footprint's fields with set_footprint_metadata (minor release)

`set_footprint_metadata` takes `field_placements` (#1080), keyed by field name
(Reference, Value, Datasheet, Description, or a user field). Each entry may set `x`,
`y`, `rotation` and `hide`, the keys `set_symbol_properties`' `field_placements`
takes. It may also set `layer`, `size`, `thickness`, `bold`, `italic`, `knockout`,
`mirrored` and `horizontal_alignment` / `vertical_alignment`, the last three as
`edit_footprint_field` names them. `size` is one number for square glyphs, or
`{width, height}`. A field moved to a back layer is not mirrored by the move, as in
KiCad; `mirror: "auto"` sets `mirrored` from the side of the layer the field ends on.
Absent keys keep what the file has.

Coordinates are the footprint file's own: mm from the footprint origin, y down. Fields
are written as KiCad 10.0.8 writes them: lengths rounded to the nanometre, the angle
in [0, 360), `(hide yes)` after the layer, `(justify left top mirror)` after the font. Turning bold on or off sets a stroke
font's thickness as KiCad's bold toggle does, unless the call gives `thickness`. The
edited fields are read back before the revision-checked write.

The reply lists `field_placements: {field: {previous, current}}` in the same keys for
each field named, and `changed_fields` includes `field_placements` when one changed.
A field the footprint lacks, two fields of one name, a layer name KiCad does not
have, and a KiCad 7 `(fp_text …)` field are refused before writing. The refusal of a
call without arguments now lists `field_placements`.

`get_footprint_info` lists `fields`: each field's name, text and the keys above, in
file order.

### `update_footprints_from_library` types its board gate refusals (minor release)

When the board gate stops the update before it reads the board, the response
keeps `status: "conflict"`, the `preflight_conflict` diagnostic and
`outcome.status: "failed"` with whole-request retry, but is now an error
(`isError: true`). The diagnostic is the gate's message; it used to be the
gate's whole JSON response as text.

Expected refusals carry `error`, with `recovery` where one applies, and are
not queued as issue reports. Branch on `error.kind`:

- No live KiCad holds the board, this server has not seen it live and no
  KiCad lock file sits beside the board (KiCad unreachable, or KiCad answers
  without the requested board):
  `editor_unavailable` with `editor: "pcb"` and `reason` naming what was
  observed. Open the board in the PCB Editor and retry. The tool still never
  edits the saved board.
- KiCad answers `AS_BUSY` (a modal dialog, an interactive tool or a zone fill
  holds the editor) or `AS_NOT_READY` (KiCad is still starting) when asked
  for its open board: `plan_blocked` with
  `operation: "update_footprints_from_library"`, `reasons` holding the
  diagnostic, and `recovery.mutation_outcome: "none"` with
  `recovery.evidence.status` naming KiCad's status. Let KiCad finish and run
  the request again.
- Any other refusal the gate classifies keeps the gate's own `error` and
  `recovery`, as other board tools return them: for example
  `unsafe_file_fallback` for a board this server saw live that KiCad no
  longer serves, or for a board with a KiCad lock file beside it,
  `editor_unavailable` when KiCad runs with no PCB editor, or
  `ambiguous_target` and `ambiguous_open_board` when KiCad's open documents do
  not resolve to one board.

Two failures are unexpected and are now queued as issue reports, where before
they were not errors:

- KiCad rejects the request for its open board with an unclassified status,
  or answers it without a usable payload: `error.kind: "handler_error"` with
  the gate's `recovery`, except that `recovery.mutation_outcome` is `"none"`
  and `observed` and the diagnostic say the update never ran.
- KiCad's reply has an unknown outcome, such as a reply missing its status:
  no `error`. Read `diagnostics`, which says no edits were sent.

Refusals after the gate, from a planning read or `BeginCommit`, keep their
current shape.

### `update_footprints_from_library` reports a shared outcome (minor release)

`update_footprints_from_library` adds the shared `outcome` to the existing
preview, no-op, apply and preflight responses. Callers can still read `status`,
`plan_revision`, `coverage`, `changes`, `diagnostics` and `undo` where those
fields were already returned. The envelope counts one request for preview,
no-op or preflight; once an apply reaches the commit, it counts the planned
footprint replacements. A completed preview does not apply its plan.

An absent or invalid live footprint inventory returns `conflict` instead of
counting as an empty board. Datasheet and Description are compared on the
placed footprint, so a preview after a successful text reset can return `noop`.

A failure to confirm the IPC commit now returns `ipc_outcome_unknown` with
`outcome.status: "uncertain"`, instead of `preflight_conflict`. A commit
acknowledged by KiCad but not verified by readback still returns
`mutation_outcome_uncertain`. Both results include the `plan_revision`,
whether the update started and the commit was acknowledged, and
`unverified_footprints` with references and KIIDs to inspect. When readback
verifies only some replacements, `outcome.status` is `partial` and
`verified_footprints` lists the ones that held.
`commit_acknowledged: false` does not prove rollback,
and an unverified footprint may already contain the change. Inspect the live
board and run a fresh preview before applying any remaining changes.

### Typed placement and the library refresh carry front/inner/back pad stacks (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array`, `duplicate_component` and front-side repairs by
`repair_corrupted_footprints` now carry a library pad's
`(padstack (mode front_inner_back) …)`: the inner layers' and the back's copper shape,
size, offset, trapezoid delta, rounding and chamfer. A refresh that used to report
`conflict` with `pad clause 'padstack' is not supported by typed library refresh` now
plans the footprint, and a changed inner or back layer plans `pads`. Placement no
longer lists the pad stack as left out.

On a footprint flipped to the back, KiCad mirrors each layer and swaps the front's
copper with the back's. The pad's own clearance, zone connection and thermal settings
belong to the front copper and go to the back with it, where KiCad's API does not
report them. The refresh therefore gives such a pad no clearance, an inherited zone
connection and the pad stack's default spoke angle for its new front shape, as KiCad
holds a footprint it flipped itself.

Still refused by the refresh and left out by placement, with the reason named: the
`custom` pad stack mode (#1180), a layer's own `clearance`, `zone_connect`, `thermal_gap` or
`thermal_bridge_width` (KiCad's API carries one set per pad), a custom-shaped layer,
and a custom pad with a pad stack. A malformed pad stack is refused with the pad
named. Rerun a previous refresh dry run to obtain a new plan revision.

### Footprint polygons keep a repeated closing point in placement and refreshes (patch release)

A footprint polygon whose last point repeats its first (892 of KiCad 10.0.8's stock
footprints have one) now reaches KiCad with that point in `place_component`,
`duplicate_component`, `update_footprints_from_library`, `update_pcb_from_schematic`'s add
and replace, and `repair_corrupted_footprints`. Before, KiCad's API dropped it, so the
saved board had one point fewer than the library and KiCad's DRC reported
`lib_footprint_mismatch` for the footprint. The polygon is sent as an open outline with
every point; the saved `fp_poly` is the one KiCad writes for the library footprint, and it
stays filled. `import_svg_logo` builds its live board polygons the same way, so an outline
there that repeats its first point keeps it too; board graphics have no library to match,
so nothing else changes.

A custom pad's polygon primitive that repeats its first point still loses it: the point is
dropped when the pad is read from the library, before it is sent. A footprint with such a
pad (of the stock footprints, `Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm`) still
differs from its library after placement.

#### The reply says when DRC sees the change

Until the board is saved and reopened, KiCad holds such a polygon as an open outline, and
its parity check (`SHAPE_LINE_CHAIN::CompareGeometry`) still tells it apart from the
library's closed one. So the PCB Editor's DRC may report `lib_footprint_mismatch` for the
footprint until then; `kicad-cli pcb drc` on the saved board reports nothing. A reply that
sent such a footprint says so in a diagnostic with the code
`lib_footprint_mismatch_until_reopen` that names the footprint:

| Tool | Where the note is |
|---|---|
| `update_footprints_from_library` | `diagnostics` of an apply, and of an uncertain reply after KiCad acknowledged the commit, one per footprint, with `reference` |
| `update_pcb_from_schematic` | `diagnostics` of an apply, one for every such footprint, with `references` |
| `repair_corrupted_footprints` | `diagnostics` of an apply, one per footprint, with `reference` |
| `place_component`, `duplicate_component` | a new `diagnostics` list, present only with the note |

A dry run, a noop and a footprint without such a polygon carry no note. The refresh's
uncertain replies (`commit_acknowledged`, `verified_footprints`) now always have a
`diagnostics` list, empty unless KiCad acknowledged the commit. Callers that treat
any entry in `diagnostics` as a failure should let this code through. After an apply,
the footprint was placed or updated. After an uncertain reply, readback has not checked
it, so inspect the outcome and the live board before treating the update as complete.
Then save the board, reopen it, and run DRC.

#### Footprints refreshed before this release

This tool plans no change for a footprint refreshed before this release, so use KiCad's
Update Footprints from Library to restore the point. This tool restores it only when it
rewrites the footprint for another change.

### Typed placement and the library refresh carry rule areas inside footprints (minor release)

`update_footprints_from_library`, `update_pcb_from_schematic`, `place_component`,
`place_component_array` and `duplicate_component` now carry a library footprint's rule
areas (`(zone …)` with `keepout` or `placement`): their layers, name, priority, outline
and holes, keepouts, placement rule and border hatching. A refresh that used to report
`conflict` with `footprint child 'zone' is not supported by typed library refresh` now
plans the footprint, and placement no longer lists the zone as left out.

The refresh plans a new change domain, `rule_areas`, when the library's rule areas differ
from the placed footprint's, including a rule area the board has and the library does
not, which the update removes, as KiCad's update does. Callers that list the domains
should expect the new value. A refresh reads the rule areas back after it applies, and
reports `mutation_outcome_uncertain` when KiCad does not hold the planned ones.

The refresh gives a rule area the copper layers the board has: KiCad keeps a rule area on
`*.Cu`, or on all 32 copper layers named, on the board's copper layers when it saves the
board. Placement sends every layer the library names, as KiCad holds a footprint it
placed itself until the board is saved. The settings KiCad saves for copper zones, which
a rule area has but does not use (`connect_pads`, `min_thickness`, `fill`), are not in
KiCad's API; a rule area built from it gets KiCad's defaults for them.

Still refused by the refresh and left out by placement, with the reason named: a copper
zone in a footprint, a rule area outline with arcs (two stock footprints have one), a
layer wildcard other than `*.Cu` and `*In.Cu`, and any other clause, such as `attr`. A
malformed rule area is refused with its index. Rerun a previous refresh dry run to obtain
a new plan revision.

### Placement, Update PCB and the library refresh carry a footprint's own zone connection (patch release)

[#1200](https://github.com/Copperpour/Copperpour/issues/1200):

- **Now carried:** a library footprint's own `(zone_connect N)`, the zone connection its pads inherit, by `place_component`, `place_component_array`, `duplicate_component` and `add_mounting_hole` while the board is open in KiCad, and by `update_pcb_from_schematic` when it adds a part. Before, the footprint was placed inheriting the board's setting and the clause was listed in `not_carried`. A footprint without the clause still inherits; a pad's own `zone_connect` is sent as before and still takes precedence in KiCad. `repair_corrupted_footprints` keeps the board's footprint zone connection, as it keeps the board's footprint margins, and no longer lists the clause.
- **No longer refused:** `update_footprints_from_library` and `update_pcb_from_schematic`'s footprint replacement accept such a footprint. A replacement takes the library's zone connection, as KiCad's Update PCB does; the refresh keeps the placed footprint's unless `reset_clearance_overrides` is set, which then plans `clearance_overrides` when they differ. Before, both refused it ("footprint child 'zone_connect' is not supported by typed library refresh"). A footprint's own `clearance` is still refused.
- **Readback:** `update_pcb_from_schematic` compares the footprint zone connection of every part it adds, replaces or updates with what it sent, an unset one as inherited, and names a lost one in `board_readback_differs`. That part is left out of the applied coverage, so the outcome is `partial` (or `uncertain` when a board read could not finish).
- **Now refused:** a footprint `zone_connect` that is not one of KiCad's connections (-1 to 3) refuses the footprint, as a malformed pad `zone_connect` does. Placement returns `malformed_file`, on the closed-board file path too, which before copied the clause into the board as it was. `update_pcb_from_schematic` skips the part as `unsupported_library_footprint` (a plan in which every part is skipped is a `conflict`); the refresh and a replacement refuse it as before, now naming the value. Before, placement and the sync's additions listed it in `not_carried`.

### `import_jlcpcb_part` preserves standalone footprint holes (patch release)

Standalone EasyEDA footprint `HOLE` records now produce unnumbered KiCad
`np_thru_hole` pads. The drill diameter comes from twice the saved radius.
Drawing circles at the same centers do not create drills. A `HOLE` record
without a usable center or a positive diameter is skipped.

The holes are mechanical. They do not change the courtyard sides, so an SMD
part keeps a front courtyard only, as before. A package whose only parseable
records are holes still returns `plan_blocked`.

Reimport an affected part to update its project footprint library. If the
footprint is already on a PCB, refresh the placed footprint from the library.

### `import_jlcpcb_part` returns structured preflight errors (minor release)

Decode the MCP error text as JSON and match `error.kind`. Read `message` for the
diagnostic.

- `invalid_argument` identifies `project_dir` if neither the request nor server
  config supplies it, or `lcsc_id` if the part number is blank after trimming.
- `file_not_found` includes `path` and `absolute_path` if the project directory
  cannot be found at the supplied or configured path.
- `plan_blocked` includes `operation: "import_jlcpcb_part"` and `reasons` when the
  part cannot be fetched or its EasyEDA bundle yields no symbol pins or footprint
  pads. A failed download creates no cache entry. Check the part ID or retry when
  EasyEDA is reachable.

The importer reuses a cached EasyEDA bundle even if it yielded no pins or pads.
To fetch corrected data, delete only the affected part's cache file before
retrying. The path is `cache/easyeda/<lcsc_id>.json` under the server user's
Copperpour data directory (`~/.copperpour` on Linux and macOS or
`%APPDATA%\copperpour` on Windows). Use the trimmed part ID in the filename.

These refusals occur before project files are changed.

### JLCPCB catalog and datasheet tools return structured errors (minor release)

`search_jlcpcb_parts`, `get_jlcpcb_part`, `list_jlcpcb_categories`, and
`suggest_jlcpcb_alternatives` return `file_not_found` when the selected catalog
path is missing or is not a regular file. Read `error.path` and
`error.absolute_path` to identify the catalog. If the server cannot resolve any
catalog path, both fields are empty. Set `jlcpcb_db_path` or run
`download_jlcpcb_database` when the default path is available.

`get_jlcpcb_database_stats` also returns `file_not_found` with empty paths when
the server cannot resolve a catalog path. It still reports a successful
`exists: false` for a resolved path with no catalog file. Catalog query failures
that previously returned `handler_error` keep that kind.

`get_jlcpcb_part` returns `invalid_argument` with `error.field: "lcsc_id"` when
the catalog has no row for the supplied ID. Use an ID from the selected catalog.
`get_datasheet_url` returns the same kind and field when neither `lcsc_id` nor
`mpn` is supplied. Retry with either identifier.

Read the previous diagnostic in `message` inside the JSON error text content.
The affected calls retain MCP's `isError: true`.

### KiCad config and install discovery includes 10.99 nightlies (patch release)

Library, library-table and path tools read KiCad's user config from the highest
`MAJOR.MINOR` folder present (10.99 beats 10.0, 11.0 beats 10.99), not the first of
10.0, 9.0 and 8.0, and honour an absolute `KICAD_CONFIG_HOME`. A machine with both a
stable and a nightly config folder now uses the nightly's.

On Windows, install discovery finds version folders and registry entries beyond 10.0,
9.0 and 8.0, and orders them newest first. With stable 10.0 and a 10.99 nightly
installed side by side, the nightly's `kicad-cli`, GUI and bundled libraries are now
picked unless `kicad_cli` is configured.

The config folder does not follow a configured `kicad_cli`. Someone working in 10.0
with a leftover `10.99` config folder gets global `register_*_library` writes in the
10.99 table, which 10.0 doesn't read. Removing or renaming the stale folder avoids
this.

### Board readers identify saved names and unavailable nets (minor release)

`sources.layer_user_names` identifies the saved-board origin of `layers[].user_name`,
including when the same layer has a different live `display_name`. It is `unavailable`
if the saved layer table could not be read.

Each layer now has a `display_name_source`: `ipc`, `saved_board`, or `derived`.
`derived` means the tool used the canonical layer name because the live name lookup
did not return a name. When any live name falls back, `sources.layer_names` changes
from `ipc` to `per_layer`; read `display_name_source` on each row.

If `get_netclasses` can read the project definitions but cannot read the saved PCB
nets, `source_evidence.board_state`, `sources.board_nets`, and `sources.matched_nets`
are `unavailable`. The legacy `nets_on_board: 0` and `matched_nets: []` placeholders
remain; only interpret them as checked values with available source evidence.

When `board_source: "auto"` falls back to the saved board with no sibling
editor lock, `source_evidence.detail` no longer claims the file was read if
KiCad IPC is unreachable, has no PCB editor at the endpoint, or does not
implement listing open documents. This affects `get_board_info`,
`get_board_extents`, `get_layer_list`, `list_zones`, `get_component_pads`,
`get_pad_position`, `score_placement`, `get_placement_overview`,
`check_clearance`, and `get_netclasses`. Source and reason codes for those
fallbacks are unchanged on successful reads.

The `get_netclasses` `nets_source` text also reflects this fallback wording
and now says "saved board nets unavailable" when it cannot read the saved nets.

### Library footprint fields keep a non-square font's width and height (patch release)

`place_component` over live KiCad IPC, `update_pcb_from_schematic` and
`update_footprints_from_library` read a library footprint's properties with their
font. They took KiCad's `(size height width)` as width, then height, so a field
whose font is not square reached the board with the two swapped. They now place
it as KiCad does. When the property has no `(thickness …)`, the default stroke
is 0.15 times the width, as before, but now it is the real width.

On a board where an earlier version placed such a footprint, a dry run of
`update_footprints_from_library` reports each custom field placed swapped as a
`metadata` change, and applying it corrects the size. Reference and Value keep
the size they have unless `reset_text_sizes_and_styles` is set. To correct
them, apply the refresh, with that flag for Reference and Value. Datasheet and
Description placed swapped stay that way: no refresh flag changes their size,
so correct them in the PCB Editor. Square fonts, which every stock KiCad
footprint uses, are unchanged.

### Set a library symbol's exclude-from attributes (minor release)

`set_symbol_properties` and `create_symbol` take `exclude_from_sim`, `in_bom`,
`on_board` and `in_pos_files` (#1081): the checkboxes of KiCad's Symbol Properties
(Exclude from simulation, bill of materials, board, position files), named as the
file names them. `set_symbol_properties` writes each one over its token, or where
KiCad writes it when the file omits it, reads it back, and reports
`attributes: {name: {previous, current}}`. An omitted attribute reads as KiCad's
default: nothing excluded. A derived symbol is refused, naming its parent: KiCad
writes these attributes for root symbols only.

`create_symbol` writes the ones given and leaves nothing excluded otherwise, as before.
`get_symbol_info` reports `attributes`, the values a placement takes. A derived
symbol takes them from its immediate parent, as `LIB_SYMBOL::Flatten` does, and
`attributes_from` names that parent. A parent that is derived too gives the ones
its own block carries, each one it omits at its default; KiCad writes none there,
so a KiCad-saved library gives the defaults. `attributes_from` is null only when
the parent is not in the library, and the attributes are then the defaults.

Every tool that embeds a library symbol in a sheet now embeds a derived symbol
with these same attributes. It took each one from the nearest symbol in the
chain that carried it, the derived symbol first, so a symbol derived from a
derived symbol could get the root's. `add_schematic_component`,
`batch_place_components`, `add_power_symbol`, `batch_add_power_symbol` and
`apply_template` also copy them onto the symbol they place: on a KiCad-saved
chain whose root is excluded from the board, the
placed symbol was silently left off the board, and now it is on it.
`replace_component` and `update_symbols_from_library` change only the embedded
definition; placed symbols keep their attributes. So `update_symbols_from_library`
can now report such a symbol as updated, without changing what is placed.

`edit_schematic_component` also takes `exclude_from_sim` and `in_pos_files` for
placed symbols, beside `in_bom` and `on_board`, on every placed unit. Its readback
and its full placement replies list `exclude_from_sim` and `in_pos_files` beside
`in_bom` and `on_board`, at the top level and for each unit.

The refusal of a `set_symbol_properties` call without arguments now lists the four
attributes.

### `create_footprint` and `edit_footprint_pad` gain `drill_offset` (minor release)

Both tools now accept a `drill_offset` argument, KiCad's pad-local drill
offset that the file format nests inside the pad's `(drill …)` child
(Copperpour #57):

- `create_footprint` takes `drill_offset: {x, y}` in millimetres on a pad
  that also has `drill`, on `thru_hole` and `np_thru_hole` pads only.
- `edit_footprint_pad` distinguishes three intentions: omitting
  `drill_offset` preserves the saved offset, an `{x, y}` object sets or
  replaces it, and the string `"none"` removes it.

The offset moves the copper pad shape away from the hole: the hole stays at
the pad's position, matching KiCad's own semantics (the offset of the pad
shape centre from the hole centre). It is expressed in pad-local axes and
rotates with the pad. A set or replace must keep the hole within the pad
shape, checked per axis, the same fit rule the drill dimensions already
follow.

Two offsets are deliberately not propagated, consistent with the existing
drill-dimension behavior: an edit that changes only the pad size without
`drill_offset` can leave a saved offset pointing at a too-small shape (the
call still succeeds), and courtyard and silkscreen derivation ignore the
offset's copper displacement.

Callers can observe these changes:

- `get_footprint_info(include_pads=true)` and `get_component_pads` now
  report each saved drill offset as `pads[].drill.offset` (`{x, y}`, null
  when the pad has none); `get_footprint_info` also sets `"source": "file"`
  on the response, marking every pad field as read from the saved file.
- `edit_footprint_pad` reports the moved offset as `drill_offset` with its
  `previous` and `current` value, like the other reported edits.
- An `edit_footprint_pad` drill edit no longer refuses a pad whose saved
  drill carries an offset; it preserves that offset (or clears or replaces
  it, per the argument). Previously such a call failed with
  `invalid_argument` on field `shape`.
- Drill refusals in `edit_footprint_pad` now name the offending argument as
  the error `field` (`drill`, or `drill_offset` for offset refusals) instead
  of reporting every pad-block refusal under `shape`. A `drill_offset` edit
  on a pad whose saved drill names no size (an SMD pad's shape offset, which
  KiCad also nests in the drill) is refused with field `drill_offset` and a
  message saying the pad is not drilled; moving or clearing such an offset
  is not supported yet.
- The pad's shape offset is reported the same way whatever answers the read,
  in both places it can appear: saved reads fill `pads[].copper_layers[].offset`
  from the saved `(drill … (offset …))` clause, and live reads fill
  `pads[].drill.offset` from the pad-stack message's copper layers when every
  layer carries the same offset (KiCad keeps one offset per pad and writes it
  on each copper-layer entry; its drill object carries none, and the offset
  already shows on each `copper_layers[].offset`). KiCad's pad-stack
  serializer packs an absent offset as `{0, 0}` on the copper layers, so a
  live read reports a pad without an offset as null in both fields, the same
  shape a saved read gives a pad whose file names no offset.

### Live pad lookups refuse incomplete `GetItems` inventory evidence (patch release)

When KiCad answers a live footprint `GetItems` request without a `GetItemsResponse`
payload, with an unexpected response or item type, or with an unreadable footprint
entry, `get_component_pads`, `get_pad_position`, and `route_pad_to_pad` no longer
report `invalid_argument` claiming the footprint is missing from the open board.
Instead they return a structured preflight refusal (`recovery.cause` is
`preflight_refusal` and `recovery.mutation_outcome` is `none`), with `error.kind`
`editor_unavailable` for `get_component_pads` and `get_pad_position` and
`handler_error` for `route_pad_to_pad`, which refuses before writing copper.
With the default `board_source: "auto"`, incomplete live evidence prevents the
pad readers from falling back to the saved board file.

Live pad lookups skip footprints with empty references. A valid typed inventory
without the requested reference keeps the existing `invalid_argument`
missing-footprint refusal.

### `log_level` is now rejected as a whole and invalid `RUST_LOG` logs a notice (patch release)

In both the standalone MCP server and the embedded KiCad plugin, `log_level` in
`copperpour.toml` is now parsed strictly as a whole instead of through lossy directive
parsing (which called `eprintln!` and panicked when `stderr` was a broken pipe).
Previously, a partly invalid `log_level` such as `debug,foo=[` kept the valid `debug`
directive, and a wholly invalid value such as `foo=[` left errors only. Both now fall
back to `"info"` and write a non-panicking notice directly to `stderr` naming the
rejected value and its fallback.

`RUST_LOG` was already parsed strictly and still falls back to `log_level` when invalid,
but now emits the same filter-independent notice to `stderr` instead of falling back
silently. Fix any invalid directives in `log_level` or `RUST_LOG` to restore custom
filtering.

### MCP JSON-RPC notifications receive no response and unknown requests return `-32601` (patch release)

Incoming JSON-RPC messages without an `id` member (notifications such as
`notifications/roots/list_changed`, `notifications/cancelled`, or malformed messages
without `id`) no longer receive an `id: null` error response. Over stdio, no frame is
emitted on stdout; over Streamable HTTP, `POST /mcp` responds with `202 Accepted` and an
empty body.

Request-only MCP methods such as `tools/call` and `initialize` sent without an `id` are
ignored without executing the tool or mutating server state. Malformed requests that carry
a string, number, or null `id` still return `-32600` (Invalid Request) and echo that `id`;
non-spec `id` types (such as objects or arrays) return `id: null`.

Requests that carry an `id` for an unknown JSON-RPC method (including
`notifications/initialized` sent with an `id`) now return JSON-RPC error code `-32601`
(Method not found) instead of `-32603` (Internal error) or no response. Callers that
previously matched `-32603` for unknown MCP methods should check `-32601`.

### MCP requests must declare JSON-RPC 2.0 and use scalar IDs (patch release)

MCP requests with a method now require `"jsonrpc": "2.0"` and accept string,
number, or null IDs. Invalid requests receive JSON-RPC error `-32600`.
Clients sending Boolean, object, or array IDs must switch to string or number IDs.

### Move one saved schematic label by UUID (minor release)

Load `sch_hierarchy` and call `move_schematic_label` with `schematic`, the label's
`uuid` from `list_schematic_labels`, and absolute `x` and `y` coordinates in mm.
The result includes the UUID, the saved `x` and `y`, and `moved`. A destination
that rounds to the current position returns `moved: false` without rewriting the
file. A move carries attached fields without changing the label's other
settings. It does not move wires or preserve connections automatically.

`list_schematic_labels` now reports `shape` when a global or hierarchical label
has one saved. Local labels still omit `shape`. The existing
`move_labels_by_offset` still moves all labels matching a net name.

### `open_board` rechecks IPC when a previous editor closes (patch release)

During an unanswered board probe, `open_board` periodically checks whether
the endpoint still accepts NNG connections. Once a fresh connection is refused
because there is no listener, the old request can stop delaying launch. The tool
can then open the requested board if its KiCad lock is absent and the other
endpoints allow it. An inconclusive connection check leaves the probe pending.
Continue using `requested_open` to confirm that the exact board is ready.

### Incomplete packages and JLCPCB upload failures return structured errors (minor release)

These error results now carry `message` and `error` beside their existing
fields. Every existing field keeps its name and meaning.

- `export_manufacturing_package` returns `handler_error` for an incomplete
  package. Any package files that were written stay in `output_dir`, and
  `complete: false`, `files`, `warnings` and `next_steps` still describe them.
  Resolve every warning and export again.
- `generate_jlcpcb_order_link` returns `handler_error` when the upload request
  failed before anything was sent (`uploaded: false`,
  `upload_outcome: "not_sent"`). Correct the failure and retry.
- `generate_jlcpcb_order_link` returns `mutation_outcome_uncertain` when the
  order endpoint received the files, or may have, but returned no usable quote
  link. This covers an HTTP error status, a lost or unreadable response, and an
  answer without a valid JLCPCB link. Whether EasyEDA stored the files is
  unverified. `uploaded` and `upload_outcome` still say whether the files were
  sent. `error.operation` is `generate_jlcpcb_order_link`, and `error.path` is
  the attempted upload URL, which contains `order_id`. A missing link now also
  includes `recovery` text. Do not retry automatically: EasyEDA may already
  hold the files. Keep `order_id` and inspect the earlier upload first.

Both kinds remain reportable when issue-report capture is on. Repeats of one
kind of upload failure add to one pending report's count, whatever the
transport, operating system or EasyEDA text in `reason`. A lost response, an
unreadable response body, a 4xx status, a 5xx status, another non-success
status, and an answer without a usable link each keep their own report.

### Blocked JLCPCB upload preflight returns a structured error (minor release)

`generate_jlcpcb_order_link` returns `plan_blocked` when an incomplete
package, a DRC execution error, missing unconnected-item evidence, DRC
errors, or an unmeasurable board outline prevents it from attempting
the upload. `error.operation` names
`generate_jlcpcb_order_link`, and `error.reasons` and `message` report the
same diagnostic as `reason`.

The response keeps `isError: true`, `uploaded: false`, `upload_outcome:
"not_sent"`, and any existing warning or DRC details. The refusal means
nothing was sent to the order endpoint. Local export and staging may
already have run.

### Live pad lookups classify a failed item inventory as a preflight refusal (patch release)

When KiCad reports a non-OK item status while reading the live footprint inventory,
`get_component_pads`, `get_pad_position`, and `route_pad_to_pad` now report
`recovery.cause: preflight_refusal` and `recovery.mutation_outcome: none`.
`recovery.evidence.reason` gives the diagnostic, and `recovery.evidence.status`
carries the KiCad status when it is recognized and specific. No tracks are created.

Confirm the requested board is open and address the reported status before retrying.
For a saved snapshot, the two read tools also accept `board_source: "saved"`.

### Closed-board PCB placement tools return `file_not_found` for a missing board (minor release)

When no live KiCad holds the board open and the requested `.kicad_pcb` path does not
exist, `move_component`, `rotate_component`, `set_component_placements`,
`flip_component`, `place_component`, `place_decoupling_caps`,
`refine_placement_force_directed`, and `repeat_layout` now return a structured
`file_not_found` error (`error.kind = "file_not_found"`, `error.path`,
`error.absolute_path`) instead of a generic `handler_error`.

`place_component` on a malformed closed board now also returns `malformed_file`
(`error.kind = "malformed_file"`, `error.path`, `error.reason`) through the same
closed-board boundary, matching `move_component` and its siblings.

These refusals happen before any write and leave the filesystem untouched. Callers can
branch on `error.kind == "file_not_found"` to verify the board path and retry safely.

### PCB routing and netclass refusals use structured error kinds (minor release)

These refusals now return JSON text with `message` and `error` in the existing MCP
error result. The previous text is available in `message`.

| Tools | Condition | Error kind and fields |
| --- | --- | --- |
| `create_netclass`, `get_netclasses`, `assign_net_to_class`, `delete_netclass` | The sibling `.kicad_pro` is missing | `file_not_found` with `path` and `absolute_path` |
| `assign_net_to_class`, `delete_netclass` | The named class is absent | `stale_target` with `target` and `reason` |
| `delete_netclass` | The exact pattern is absent or the named class does not hold it | `stale_target` with `target` and `reason` |
| `route_pad_to_pad` | A bound live lookup reports no matching footprint or pad | `invalid_argument` with `field` (`ref1`, `pad1`, `ref2`, or `pad2`) and `reason` |
| `route_differential_pair` | The endpoint has no handler for open PCB documents or reports that command as unimplemented | `editor_unavailable` with `editor: "pcb"` and `reason` |

If `assign_net_to_class` encounters an unexpected project or class-list shape, it
retains `handler_error` with its previous text in the JSON `message` and `error.reason`.

These refusals occur before any write. Check the project path for `file_not_found`,
refresh the netclass or pattern selection for `stale_target`, and check the endpoint
named by `field` for `invalid_argument`. For `editor_unavailable`, use a KiCad PCB
editor that serves the board.

### `update_pcb_from_schematic` types its board and unready-editor refusals (minor release)

These refusals keep `isError: true`, `status: "conflict"`, the
`preflight_conflict` diagnostic and `outcome.status: "failed"` with
whole-request retry. They now also carry `error`, and `recovery` where one
applies; branch on `error.kind`:

- KiCad answers `AS_BUSY` (a modal dialog, an interactive tool or a zone
  fill holds the editor) or `AS_NOT_READY` (KiCad is still starting) to the
  board binding, a planning read or `BeginCommit`: `plan_blocked` with
  `operation: "update_pcb_from_schematic"`, `reasons` holding the diagnostic,
  and `recovery.mutation_outcome: "none"` with `recovery.evidence.status`
  naming KiCad's status. No edit was sent. Let KiCad finish and run the
  request again. After a refused `BeginCommit`, an apply can reuse its plan
  revision unless the board or schematic changed meanwhile, in which case the
  sync refuses it as stale.
- No live KiCad holds the board and this server has not seen it live (KiCad
  unreachable, or KiCad answers without the requested board):
  `editor_unavailable` with `editor: "pcb"`. Open the board in the PCB Editor
  and retry. The sync still never edits the saved board.
- The board gate's other expected refusals keep the gate's own `error` and
  `recovery`, as other board tools return them: for example
  `unsafe_file_fallback` for a board this server saw live that KiCad no
  longer serves, or `ambiguous_target` and `ambiguous_open_board` when KiCad's
  open documents do not resolve to one board. The diagnostic is the gate's
  message; it used to be the gate's whole JSON response as text.

These refusals are not queued as issue reports. An `AS_BUSY` reply inside
the commit, after `BeginCommit` was accepted, still leaves the outcome
uncertain, as before. Other pre-edit failures keep their current shape and
stay reportable as `handler_error`: a lost, malformed or rejected reply to
the binding or a planning read with any other status, a `BeginCommit`
rejection with another status, a `BeginCommit` that cannot reach KiCad, and
a failure to build the items to send.

### `update_pcb_from_schematic` reports a shared outcome (minor release)

The bounded MCP response and optional full `output` report include the shared
`outcome`. The existing status, revision, coverage, diagnostics and change
fields remain available. A `ready` preview completes a planning step and does
not apply anything.

An apply with no changes left to send keeps legacy `status: "noop"`. If the
planner had to leave a change out, including when a footprint is locked,
its outcome is `failed`; use the diagnostic
to resolve the omission. A converged apply reports `complete`.

An acknowledged apply stays `status: "applied"`. Its outcome counts the commit,
the board verification, post-apply DRC when required, and publication when an
output path was requested. An unverified edit reports `uncertain`. Skipped
parts, observed differences, incomplete routing or DRC evidence, and missed
publication report `partial` when board reads finished. Use the existing diagnostics and
coverage to distinguish acknowledged work from checked effects; do not replay
an apply to recover a missing report. Inspect the live board, then use a fresh
preview to see remaining changes.

Applied coverage counts only verified edits. On an incomplete readback,
diagnostics identify unverified coverage and existing change lists still
show the plan. Footprint writes and deletions use the same footprint inventory.
Routing counts and via or zone verification also share their inventory. A
completed DRC counts even when the routing tally is unavailable. DRC uses
`null` for a missing category. A report without
project rules or a required category does not count as a completed check.

Live footprint and copper inventories check reply type, item identity, and
decoding. An inventory with undecodable or duplicate items fails instead of
silently leaving them out. An item without a KIID cannot be used as evidence
for an edit.

An unreadable planning reply that formerly surfaced as `ipc_outcome_unknown`
now returns `isError: true`, `status: "conflict"` and a failed outcome with
whole-request retry. No edits were sent, and the diagnostic describes the read
failure without asking the caller to reconcile a write. When capture is enabled,
these failures queue `handler_error` reports keyed by the scrubbed diagnostic.
A missing or unreadable IPC reply for the preservation snapshot now returns a reportable
error with `board_snapshot_unavailable`. If the reply carries malformed board
text, the reportable error keeps `footprint_children_not_carried` instead.
Failure to create the temporary netlist file also returns a `conflict`
without `error`; see its diagnostic.
If the target or transport fails during checked commit setup before any edits,
the sync may return a no-write `conflict` instead of the board gate's more
specific refusal. Sync does not fall back to editing the saved board.

A refusal when the recovery snapshot cannot be established before
`BeginCommit`, including a snapshot that is not one complete S-expression
with a `kicad_pcb` root, keeps `status: "conflict"`, the `preflight_conflict` diagnostic,
and `outcome.status: "failed"`. Its `error` has `kind: "plan_blocked"`,
`operation: "update_pcb_from_schematic"`, and `reasons` with the snapshot
diagnostic. No edits have been sent, so this refusal is not captured.
Other pre-batch IPC failures that return `status: "conflict"`, such as a
command-level `BeginCommit` rejection with a status other than `AS_BUSY` or
`AS_NOT_READY`, omit `error`; see `diagnostics` instead.
These `BeginCommit` rejections remain eligible for `handler_error` capture.

When an IPC failure leaves the commit uncertain, the `ipc_outcome_unknown`
response uses `error`, `recovery` and `outcome` rather than `status`, `coverage`
or `diagnostics`. Its plan revision, bounded footprint changes and copper
changes identify targets to inspect, not confirmed edits. `update_started` is `true`
once the checked begin reply lets the batch enter its edit operation. An
uncertain `BeginCommit` exchange, such as a reply with the wrong type, is
reportable when capture is enabled, even though
`update_started` is `false`. Command rejections and other uncertain failures
after a checked `BeginCommit` are also reportable. Capture does not establish
why the operation failed.
An item rejection with unconfirmed rollback is reportable as
`ipc_outcome_unknown`. A typed `ItemRejection` with an acknowledged drop
still returns `handler_error` and remains reportable.
`ipc_batch_recovered` is not captured. It reports `failed` when KiCad acknowledges a drop
and sends the same board snapshot text as before the batch, which was checked
to be one complete S-expression with a `kicad_pcb` root.
Review the live board and request a fresh plan before another apply.

### `update_pcb_from_schematic` types its schematic and netlist refusals (minor release)

When the saved schematic or its exported netlist stops the sync before any
plan, the response keeps `isError: true`, `status: "conflict"`, the
`preflight_conflict` diagnostic and `outcome.status: "failed"` with
whole-request retry. These refusals now also carry `error`; branch on
`error.kind`:

- A sheet of the hierarchy with an editor lock file (`~<sheet>.lck`) beside
  it: `conflict`, with `paths` naming that sheet. Save and close the
  hierarchy in the schematic editor, or remove a stale lock, then sync again.
- A hierarchical sheet file that does not exist: `file_not_found`, with
  `path` and `absolute_path` naming the missing sheet file.
- A hierarchy that contains itself: `conflict`, with `paths` naming the
  sheet where the cycle closes.
- A sheet that is not a readable KiCad schematic (it does not parse, or is
  not UTF-8): `malformed_file`, with `path` and `reason`.
- A netlist with empty components and nets sections, as KiCad exports for a
  schematic with nothing on the board, or a multi-unit reference whose units
  disagree on Exclude from board, Exclude from BOM or DNP: `plan_blocked`,
  with `operation: "update_pcb_from_schematic"` and `reasons` holding the
  refusal; the diagnostic adds the preflight stage before it.

These refusals are not queued as issue reports. No request is sent to the
PCB editor before them; the netlist refusals come after `kicad-cli` exports
the netlist. After correcting the schematic, run a new dry run: an apply
needs the plan revision it returns.

Other failures at this stage still omit `error` and are reported as
`handler_error` when capture is enabled: `kicad-cli` that cannot run or
fails, a netlist the sync cannot read, a sheet file whose existence cannot
be checked, and other errors reading a sheet from disk.

### KiCad PCM settings move to the browser (minor release)

Open **Copperpour Settings** in PCB Editor or run `copperpour settings` to open the
same temporary loopback page. The IPC settings action replaces the SWIG dialog and
the hidden `start-server` action. MCP clients keep their existing launch commands
and transport.

The PCM plugin uses `settings_launcher.py` (KiCad's Python IPC runtime) to launch
the bundled native binary for the host OS, keeping a single merged
`copperpour-pcm-v<version>.zip` across Linux, macOS, and Windows. The archive
includes the dependency manifest required by KiCad's Python plugin loader.
On Debian with the default system Python, install `python3-venv` so KiCad
can create the plugin environment. Saves update only edited fields in the
existing plugin `settings.json` and preserve the
remaining settings, including unknown keys and the legacy `ipc_socket_path` name.
To select a different JSON file, run
`copperpour settings --config /path/to/settings.json`.

Quit KiCad and reopen PCB Editor after saving a change to the optional KiCad 10
native Specctra bridge. Restart the Copperpour MCP server to apply server settings
from the JSON file it selects at startup. PCM upgrades retain the existing
`settings.json` through `keep_on_update`.

#### Verified creation failures

When publishing a new file succeeds but syncing its parent directory fails,
the settings page asks you to reload before retrying. The same case now returns
`mutation_outcome_uncertain` through `create_footprint`, `create_symbol`,
`rename_footprint`, `set_custom_rule`, and `set_layer_constraints`.
`create_3d_model` reports the same error kind with the shared readback
diagnostic. Inspect the destination before retrying.

### Placement tools return structured refusals (minor release)

The affected MCP error results now carry JSON text with `message` and `error`.

- `plan_bga_fanout` reports `invalid_argument` with `field: "reference"` and
  `reason` if the footprint's pads fail the regular-grid check. Choose a footprint
  with a regular BGA-style pad array before retrying.
- When IPC fails during `plan_bga_fanout` with `apply: true`, the result includes
  the shared PCB IPC error and `recovery` guidance.
  - For `editor_unavailable`, check the endpoint and open the requested board
    in PCB Editor as directed by `recovery`.
  - For `wrong_document`, `stale_target`, `ambiguous_target`, or
    `ambiguous_open_board`, resolve the board identity as directed by `recovery`.
  - An explicit rejection can return `handler_error` with a structured reason.
    Follow its recovery steps before retrying.
  - For `ipc_batch_recovered`, the batch was aborted. Make a fresh plan before
    deciding whether to apply again.
  - For `ipc_outcome_unknown`, inspect the requested live board and reconcile
    applied work before retrying.
- `auto_place_from_schematic` and `refine_placement_force_directed` report
  `plan_blocked` with `operation` and `reasons` when the saved board has no
  usable board-level `Edge.Cuts` outline. These planners read board-level
  graphics from the saved board. For an outline inside a footprint, use
  explicit `move_component` calls and validate in KiCad. If the board has no outline, use
  `set_board_size` to add an axis-aligned rectangle. If `set_board_size` returns
  `source: "ipc"`, save the board with `save_project` before rerunning the planner.
  Repair existing board-level geometry before retrying if a rectangular outline
  is appropriate for the design. This refusal occurs before planning or writes.

### Add `preview_block_order` (minor release)

Load `sch_readability` and call `preview_block_order` with a saved `schematic` path.
The tool reads that sheet and its project's page settings, and reports the sheet's
SHA-256 `revision`. It does not read unsaved editor changes, write a design file,
or run KiCad.

Select at least one block and at most 12 blocks and connectors in total.

- `blocks`: Each block has an `anchor` and `members`, using the same `{uuid, unit}`
  identities as `preview_block_placement`. Include the power symbols that are part of
  the block's local drawing. Supply `series_members` for any listed resistor whose
  open side acts as a port for a directly wired anchor pin. `note_uuids` lists
  placed `text` notes and `shape_uuids` lists placed shapes to carry. Text boxes
  can't be carried yet.
  `locked` fixes the block.
- `connectors`: Each signal connector has a `symbol` identity and may list its local
  `power_symbols`. Declare `role: "input"` or `"output"` when known. A passive pin can
  end a directed connection when the other end establishes its direction. All
  signal pins on a connector must agree on its side. `locked` fixes the connector.
- `feedback_links`: An optional list of observed directed links to exclude from
  column assignment. Specify `from` and `to` as `{symbol: {uuid, unit}, pin}` using
  the anchor pin even when the signal reaches it through a listed resistor. A
  declared feedback link remains connected and has the same route limit as other
  boundary links.

The tool reports the observed `edges`, `ignored_edges` and the saved-sheet
`comparison`. A plan lists `translations` only for nodes that move, each with
`offset_mm` and the `item_uuids` it carries. Each boundary in `routes` has
`from_symbol`, `to_symbol`, `replace_wire_uuids`, the retained taps and labels in
`attachments`, the new `segments_mm` and `new_junctions_mm`, `span_mm` and
`drawn_length_mm`. The drawing inside each node is translated as a unit. The
preview does not rearrange parts inside an anchor, so prepare that layout first.
Once the blocks fit on the page, `nodes` gives each node's `column_index` and its
before and after rectangles, also when routing then blocks the plan.

The first column stays in place and the later columns pack towards it. When a
block is locked, packing starts from the first column with a locked block, and
columns on both sides pack towards it. Locked connectors and the other nodes in
the starting column stay in place.

For a checked `improved` plan, the proposed offsets use a 2.54 mm grid, adjacent
columns leave at least 7.62 mm, and each drawn boundary run is at most 17.78 mm
in both span and length. `unchanged` returns no edits. A `blocked` response has
no plan and lists what prevented the preview. For example, an unassigned wire
attachment, unclear direction, locked connector or unresolved drawing bounds can
block placement. An invalid request or stale item identity returns a tool error.

### Recognise label-named bypass rails in `preview_block_placement`

An explicitly assigned bypass capacitor can receive a checked plan when saved labels
name its supply and ground nets and the capacitor shares those nets with the assigned
supply input and another power input on the anchor. The ground label must be `GND` or
end in `_GND`, for example `MB_GND`. This is stricter than the power-symbol rule:
an arbitrary substring in a free-form label does not establish a return. The preview
keeps existing labels in place and does not write the sheet.

The request and response schemas are unchanged. Review the returned status and plan:
an ambiguous assignment or return does not authorize a move.

### `rename_project` and `open_schematic_viewer` return structured errors (minor release)

Decode the MCP error text as JSON and match `error.kind`. Read `message` for a
human-readable diagnostic.

- `rename_project` returns `invalid_argument` with `field: "project"` when the path
  has no parent directory or usable filename stem. A destination collision detected
  during preflight returns `conflict` with the conflicting `paths`. If a planned
  project file fails to move and any earlier moves are successfully rolled back,
  the result is `plan_blocked` with `operation: "rename_project"` and the
  destination diagnostic in `reasons`.
- `open_schematic_viewer` returns `plan_blocked` with
  `operation: "open_schematic_viewer"` when path resolution fails for a reason
  other than absence, or when the service fails to start. The `reasons` array
  includes the schematic path and the diagnostic. A missing schematic continues
  to return `file_not_found` with `path` and `absolute_path`.

### Tools reading KiCad files return `malformed_file` for non-UTF-8 input (minor release)

When a target KiCad file contains non-UTF-8 bytes, the following tools now return a
structured `malformed_file` refusal (`error.kind = "malformed_file"`, `error.path`,
`error.reason`) instead of a generic `handler_error`:

- Symbol library tools: `set_symbol_properties`, `set_symbol_graphics`,
  `add_symbol_pin`, `edit_symbol_pin`, `edit_symbol_pins`, `delete_symbol_pin`, and
  `rename_symbol` (for `.kicad_sym`).
- Footprint and 3D model tools: `set_footprint_graphics`, `set_footprint_metadata`,
  `set_footprint_models`, and `create_3d_model` (for `.kicad_mod`).
- Schematic tools: `annotate_schematic` (for `.kicad_sch`).
- Saved-board placement, clearance, and board-edit tools: `score_placement`,
  `get_placement_overview`, `check_clearance`, `add_mounting_hole`, `move_component`,
  `rotate_component`, `set_component_placements`, `flip_component`, `place_component`,
  and `repeat_layout` (for `.kicad_pcb`).
- Custom DRC rules tools: `set_custom_rule`, `delete_custom_rule`, and
  `list_custom_rules` (for the sibling `.kicad_dru`).

Existing `file_not_found` behavior for missing files (and absent-file handling in
`set_custom_rule` and `list_custom_rules`) is unchanged. These refusals happen before
any write and leave files on disk untouched. Callers can branch on
`error.kind == "malformed_file"`, find and re-encode the invalid bytes as UTF-8, and
retry. Note that resaving the file in KiCad silently drops text KiCad cannot decode
(for example, a title block holding a non-UTF-8 byte), so check what a KiCad resave
removed before retrying.

### `replace_component` takes `update_fields` (minor release)

`replace_component` takes `update_fields`, a list of field names (for example
`["Value", "Footprint", "Datasheet", "Description", "MPN"]`) that take the new symbol's
text, as KiCad 10's Change Symbol does with "Update field text" the only update option
ticked (#994). A listed field the part has gets the library text and keeps
its position, visibility and style; a listed custom field the part lacks is added as
the library has it, at the library field's position mapped through the symbol's
position, rotation and mirror, as KiCad saves it. A field empty in the new symbol or
missing from it, and a power symbol's Value, keep the placed text. The text comes from
the sheet's embedded copy of the new symbol when the sheet already has one; run
`update_symbols_from_library` first if the library changed.
`Reference`, `ki_` names, a name listed twice and a non-list are refused before anything
is written. A placed unit that lacks a listed Value, Footprint, Datasheet or
Description field is refused as `malformed_file`, also before writing.

The answer reports `updated_fields` (`previous`, the first placed unit's text, and
`current` per field), `added_fields` and `kept_fields` (with the reason) when
`update_fields` is given. Without it nothing changes: every field keeps its text, as
before.

### Schematic analysis tools type missing and malformed sheet errors (minor release)

`list_schematic_wires`, `list_schematic_nets`, `list_schematic_labels`,
`get_net_connections`, `get_net_connectivity`, `get_pin_connections`,
`get_pin_net_name`, `get_component_nets`, `get_net_components`,
`trace_from_point`, `find_orphan_items`, `find_shorted_nets`,
`find_single_pin_nets`, `get_connected_items`, and `check_schematic_overlaps`
no longer return generic `handler_error` when the requested path is missing
or points to a malformed schematic or a directory:

- Missing schematic files return `file_not_found` with `error.path` and
  `error.absolute_path`. Check the path and retry.
- Non-UTF-8 files, truncated or syntactically invalid S-expressions, and
  documents whose root expression is not `(kicad_sch ...)` return
  `malformed_file` with `error.path` and a bounded `error.reason`. Repair the
  file or pass a valid `.kicad_sch` sheet and retry.
- A directory passed as `schematic` returns `invalid_argument` with
  `error.field = "schematic"` and a reason that names the directory. Pass the
  path to a saved `.kicad_sch` file and retry.
- Other I/O or lock failures are classified as before.

`list_schematic_wires` now uses the same S-expression wire extractor as the
other schematic analysis tools: non-standard `(wire (start ...) (end ...))`
blocks (which `kicad-cli 10.0.8` does not load) are listed, and malformed
`(wire ...)` blocks with fewer than two valid `(xy ...)` endpoints are
skipped rather than listed with `(0, 0)` coordinates.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. These are read-only tools; successful responses for valid KiCad
schematics are unchanged.

### Schematic net and component analysis returns typed errors (minor release)

- `get_net_connections` returns `malformed_file` if the pin geometry of a
  placed symbol cannot be resolved. `error.path` names the saved sheet and
  `error.reason` explains why the tool cannot report a complete pin list.
  Check the symbol definitions in that sheet and retry.
- `get_connected_items` and `get_component_nets` return `stale_target` when
  the requested reference is absent from the saved sheet. `error.target`
  names the component, and `error.reason` retains the diagnostic and any
  sibling-sheet hint. Pass the sheet that contains the component, or correct
  the reference.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. These are read-only calls. Successful results are unchanged.
Served `find_orphan_items` calls already return `invalid_argument` for a
nonpositive or nonnumeric `tolerance`. The direct handler now matches that
behavior; a nonnumeric value no longer falls back to the default.

### Schematic batch and text argument refusals return structured errors (minor release)

`add_schematic_text` returns `invalid_argument` when its handler rejects conflicting
or unknown justification tokens, a non-positive stroke thickness, or an invalid
colour channel or alpha. Read the diagnostic from `message` and use `error.field`
(`justify`, `thickness`, or `color`) and `error.reason` to correct the request. These
refusals occur before the tool edits the schematic.

The direct handlers of `batch_connect_to_net`, `batch_place_components`,
`batch_connect_pins`, `batch_edit_schematic_components`, and
`batch_delete_schematic_components` also return `invalid_argument` for a missing or
non-array required list. Served MCP calls already receive a structured refusal
from schema validation in those cases.

### Schematic bus tools return structured refusal kinds (minor release)

Decode MCP error text as JSON and read `error.kind` for these whole-call
refusals. The `message` field contains a readable diagnostic.

| Tool | Refusal | Structured error |
| --- | --- | --- |
| `add_bus` | Segment is diagonal | `invalid_argument` with field `x2`. Adjust `x2` or `y2` to align the endpoints. |
| `connect_pins_to_bus` | Both bus coordinates are supplied or both are omitted | `invalid_argument` with field `bus_y`. Supply exactly one of `bus_y` and `bus_x`. |
| `connect_pins_to_bus` | The schematic S-expression cannot be parsed | `malformed_file` with `path` and the parser diagnostic in `reason`. Repair the named sheet before retrying. |

Direct handler calls also return `invalid_argument` for an unrecognized
direction string in `add_bus_entry`, a missing or non-array `buses` argument
in `batch_add_bus`, or a missing or non-array `connections` argument in
`connect_pins_to_bus`. Served calls already reject these inputs and
non-string directions through schema validation.

Batch item diagnostics still appear in the successful reply's `errors` array.

### Schematic PNG rendering and visual baselines return structured errors (minor release)

- `render_schematic_png`, `set_visual_baseline`, and `compare_visual_baseline`
  return `plan_blocked` when KiCad exports the SVG but Copperpour cannot
  rasterize it. `error.operation` names the tool, and `error.reasons` gives
  the schematic path and full rasterizer diagnostic. The requested PNG and
  any stored baseline files stay unchanged. KiCad CLI invocation errors
  keep their existing behavior.
- `compare_visual_baseline` returns `malformed_file` when the stored metadata
  is invalid JSON or does not contain an integer `width_px` in `1..=4096`.
  `error.path` names the metadata file and `error.reason` explains why it
  cannot be used. Call `set_visual_baseline` to replace the baseline.
- `compare_visual_baseline` returns `malformed_file` if the stored PNG cannot
  be decoded. `error.path` names the PNG and `error.reason` contains the
  decoder diagnostic. Use `set_visual_baseline` to replace it.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. Comparison does not rewrite the stored PNG or metadata. Successful
results and the `no_baseline` response are unchanged.

### Schematic layout scores count wire crossings and symbol clearance (minor release)

`compare_schematic_layout` adds two integer counts to `score`, `baseline_score`,
and `delta`: `undotted_wire_crossings` and `wire_symbol_clearance`. A rise in
either count means the layout cannot be `improved`, even if it uses less wire.

- `undotted_wire_crossings` counts intersections where two straight wire paths
  continue through the intersection without a junction dot. A T junction is
  not a crossing. Splitting a straight wire does not hide the crossing.
- `wire_symbol_clearance` counts pairs of saved wire segments and placed symbols
  where the wire centerline is less than **0.381 mm** (15 mil) from the body
  drawing's axis-aligned bounds, excluding pins and property text.
  Gaps at or above 0.381 mm pass. This readability threshold catches the
  0.254 mm near miss beside a grid-aligned resistor and leaves the 0.508 mm
  gap beside a grid-aligned capacitor body clear. It is not an electrical rule. Ordinary
  attachments to the symbol's pins are exempt. A wire drawn through a body
  can also count toward the existing `wire_overlap` term. When symbol bounds
  are unresolved, the clearance term is `null` and appears in `not_compared`.

`plan_schematic_cleanup` skips an edit that introduces either defect even if
the edit removes another occurrence. It can still shorten clear runs on
sheets with existing defects. `apply_schematic_cleanup` replans with the same
checks, so an older preview may produce a different or empty plan. Preview
again after upgrading if you need to know which steps will apply.

`preview_block_placement` and `exchange_schematic_wires_and_labels` also expose
both terms in their shared score reports. The new ordering can change layout
verdicts used by `preview_block_placement` and `autoplace_schematic_fields`.
For `rotate_schematic_component` with `autoplace_fields: true`, a turn that
adds a clearance violation can preview but will be refused when applied.
Consumers decoding a score object should accept both new keys.

### `score_placement` returns `unscored` when no footprint was scored (minor release)

`score_placement` returned `verdict: "pass"` for a board on which no footprint could
be scored (`footprints_scored: 0`), for example when every footprint was skipped. It
now returns `verdict: "unscored"` in that case. `hard_fail`, `outline_missing` and
`outline_unproven` still take precedence. Treat `unscored` as not passed and read
`footprints_skipped` for the reason.

### `set_custom_rule` writes `disallow` (minor release)

A constraint's `type` may now be `disallow`
([#1203](https://github.com/Copperpour/Copperpour/issues/1203)), with `items`, one
or more of the item types KiCad's rule parser reads: `track`, `via`,
`through_via`, `blind_via`, `buried_via`, `micro_via`, `pad`, `zone`, `text`,
`graphic`, `hole` and `footprint`. The tool writes them in the order given, as
`(constraint disallow track via zone)`, and KiCad's DRC reports an error for an
item of those types that matches the rule's condition. A `disallow` without
`items`, or with `min`, `opt` or `max`, and `items` on any other type are refused
as `invalid_argument` on that field, writing nothing. `disallow` was refused
before by the schema. `zone_connection`, `min_resolved_spokes`, `assertion` and
`solder_paste_rel_margin` are still not written.

### Settings prints the session URL only with `--no-browser` (patch release)

`copperpour settings` passes the session URL to the browser. Its standard output
no longer includes the URL, which contains the session token. Use
`copperpour settings --no-browser` when you need the URL for manual opening.
If the browser opener fails to start or exits unsuccessfully, the command exits
with a nonzero status and reports how to start a manual session. A foreground
opener can keep running while the settings page is in use and after the session ends.

### Unresolved user paths and symbol preparation return structured errors (minor release)

When Copperpour cannot resolve the per-user path required by a tool, it
returns `plan_blocked`. `error.operation` names the tool, and `error.reasons`
and `message` explain which path could not be resolved and why. There is
no checked path in the response: the tool could not determine where to look.

This affects `load_user_config`, `save_user_config`, `get_effective_config`,
`list_design_rules`, `add_design_rule` with user scope, and listing,
registering and unregistering global footprint and symbol libraries. It
also applies to `download_jlcpcb_database` when no output path or configured
database path is available and the default per-user path cannot be resolved.
These requests still return `isError: true` before accessing their target.

`add_schematic_component`, `replace_component`, `apply_template`,
`add_power_symbol`, and `batch_add_power_symbol` now return `plan_blocked`
when they cannot resolve or prepare the requested library symbol. `message`
names the symbol and keeps the available lookup hints and suggestions. It
does not identify the underlying cause. `add_schematic_component` attaches
its failed preflight `outcome` with no completed placement.
`replace_component` requires a known unit count for the replacement symbol
before checking the requested or preserved units.

For `batch_place_components`, the failed entry reports `plan_blocked` in
`failures[].kind`. The diagnostic remains plain text in `failures[].message`
and `errors[]`. Other entries may still be saved; use the existing aggregate
`outcome` to determine what was applied. A blocked symbol edit does not
rule out ancillary lock or user-data migration activity.

### Junction dots count short wire arms (patch release)

Junction reconciliation now counts wire arms shorter than the placement tolerance when
their endpoints meet at the saved junction point. For example, deleting a branch with
`batch_delete`, `batch_delete_schematic_wire`, or `delete_schematic_wire` keeps the dot
when one of the three surviving exits is a 0.005 mm wire. A nearby but disconnected
short wire does not keep the dot. Tool arguments and response formats are unchanged.
Wire insertion, wire splitting, power wiring, and pin or cleanup edits that
reconcile junctions use the same rule.

### Pads without a hole written over IPC get KiCad's drill layers (patch release)

`place_component`, `place_component_array`, `duplicate_component`,
`update_pcb_from_schematic`, `update_footprints_from_library` and
`repair_corrupted_footprints` write a library footprint over live KiCad IPC.
They sent a pad without a hole, such as an SMD or connector pad, with no drill,
so KiCad set the pad's layer from an undefined drill start layer (#1129).
`get_component_pads` read such a pad back with `drill.start_layer` and
`drill.end_layer` as `Unknown`, and KiCad's GUI DRC could crash on it. They now
send a zero-size drill from F.Cu to B.Cu, as KiCad holds it, and
`get_component_pads` reads F.Cu to B.Cu back, or B.Cu to F.Cu on a footprint
placed on the back.

If a board in an open PCB Editor already holds pads an earlier version wrote this
way, save it and reload it before running GUI DRC. KiCad rebuilds the pads'
layers from the file.

### `get_solder_mask_settings` and `set_solder_mask_settings` read and set the board's solder mask settings (minor release)

Two new tools in `verification` cover Board Setup > Solder Mask/Paste, which KiCad
keeps in the board file's `(setup …)` rather than the project file.

`get_solder_mask_settings` takes `board` and reads the saved file. It returns
`solder_mask` with `expansion_mm` (`pad_to_mask_clearance`), `min_web_width_mm`
(`solder_mask_min_width`) and `allow_bridges_in_footprints`. It also returns
`overrides`: how many pads and footprints set their own mask margin, which the
board's expansion does not reach, and the stackup's mask colours.

`set_solder_mask_settings` takes `board` and any of `expansion_mm` (-1 to 1),
`min_web_width_mm` (0 to 10) and `allow_bridges_in_footprints`; a value left out
is kept. The default `dry_run` returns `before`, `after`, `changed` and a
`plan_revision` covering the board's path, the whole board file and the requested
values. Apply with `dry_run: false` and that revision as `expected_plan_revision`;
a board or request changed since the dry run refuses as `stale_target`. Before
writing, kicad-cli loads and saves a copy, and the write refuses as `plan_blocked`
unless KiCad reads back every value. The write replaces the file only while it
still holds the text the plan read, so a board another program saved in between
refuses as `conflict`. The written board is then read back; a readback that differs
is `mutation_outcome_uncertain`.

Both tools refuse a missing board as `file_not_found`, and refuse a board that does not
parse, lacks `(setup …)`, or holds unparsable mask values as `malformed_file`.
`plan_blocked` refuses a board saved in a format older than 20220815, the version that
added `allow_soldermask_bridges_in_footprints` (KiCad 7): the KiCad that wrote it refuses
the node. `plan_blocked` also refuses a valid board whose `(setup …)` block is not in
standard `(setup` form (for example, `( setup`), which `get_solder_mask_settings` still
reads; open and save the board in KiCad 10 or run `kicad-cli pcb upgrade --force`, then
retry. KiCad 10's IPC API has no command for these settings, so a board open in KiCad, or
opened while kicad-cli checks the copy, is refused as `conflict` or
`unsafe_file_fallback`; close it, or set the values in Board Setup.

### The KiCad-native Specctra export accepts repeated pad numbers (minor release)

`export_specctra_dsn` with `native_bridge_mode: "prefer"` or `"require"` used to
refuse KiCad's native DSN for a board where a footprint has several pads with
one number, such as a connector's two `MP` pads (#386). `"require"` failed and
`"prefer"` fell back to Copperpour's own export. Both now adopt KiCad's DSN.

KiCad names such pads `MP`, `MP@1`, … in the order it holds them in memory.
The saved board doesn't record that order, because KiCad sorts the pads when it
saves. Copperpour's export names them in pad-UUID order. On adoption, each pad
is matched to the native pin of its number at the same position in the
footprint, and the reverse manifest takes KiCad's names. Each pin's `pad_uuid`
stays the physical pad's. Adoption is refused, and `"prefer"` falls back as
before, when:

- two pads of one number sit at the same position;
- KiCad's DSN has no single pin of that number where a pad sits.

The reverse manifest moves to schema 8. When adoption renamed a pin, the
manifest records `"dsn_pin_names": "kicad"`; otherwise the key is absent. For
such a manifest, `plan_specctra_ses_import` and `apply_specctra_ses` check each
pin by its pad's UUID, number and net, and each number's pin names together
against the board's. They refuse `"kicad"` under an older schema. A Copperpour
release from before this change refuses every schema 8 manifest as
`unsupported Specctra manifest schema 8`: export and import with the same
release.

### Required native Specctra export reports structured refusals (minor release)

`export_specctra_dsn` with `native_bridge_mode: "require"` now returns
`plan_blocked` if the KiCad 10 native bridge cannot supply an export or if
the native DSN fails semantic validation. `error.operation` names the tool.
`error.reasons` lists the bridge diagnostics or the semantic validation
failure. `message` retains the human-readable refusal.

Decode the MCP error text as JSON and branch on `error.kind`. Inspect the
diagnostic before retrying. These refusals leave the board unchanged and
create neither the requested DSN nor the reverse manifest. The `require`
mode still never falls back to the Rust exporter. The `prefer` and `disable`
modes keep their existing behavior.

### The Specctra round trip accepts custom rules that bind only pads (minor release)

`export_specctra_dsn` used to refuse any board whose project had a
`.kicad_dru`. It now accepts a rules file when every rule in it:

- has only `annular_width`, `hole_size` or `silk_clearance` constraints;
- has no layer clause;
- has a condition made only of `A.Type == 'Pad'` and `A.Pad_Type == '<type>'`
  tests joined by `&&`.

Such a rule constrains a pad, its hole or the silkscreen near it. A route adds
tracks and vias and never adds, moves or resizes those items, so the router
doesn't need the rule. The typical case is a fab's minimums limited to pads: a
minimum ring on plated pads, a minimum non-plated hole, or silkscreen clearance
from pads. The condition is matched as text, not evaluated; spaces round names
and operators don't matter, and quoted values are compared as written.

Any other file is still refused as `handler_error`, and the reason now names
the first rule that disqualifies it:

- a constraint of another type;
- a layer clause;
- no condition, since the rule then binds vias too;
- a condition with a `B.` term, `||`, another property or another `A.Type`;
- a file that does not parse.

An accepted export lists the rules in a new `custom_rules_not_carried` array in
its response; it is empty when the project has no rules file. The reverse
manifest gains `router_invariant_rules` (`{"rules_sha256", "rules"}`), added in
schema 7. This release writes schema 8, from
[the repeated pad numbers change](#the-kicad-native-specctra-export-accepts-repeated-pad-numbers-minor-release).
`plan_specctra_ses_import` and `apply_specctra_ses` refuse the session as
`handler_error` if the project's rules file no longer has that hash, or is gone,
before planning or opening a commit. Export again after changing the rules. `apply_specctra_ses`'s candidate
DRC still runs every rule in the project's rules file.

### Board readers accept KiCad 10.99 `(transform ...)` footprint placements (patch release)

KiCad 10.99 nightlies write a footprint's position as
`(transform (translate x y) (rotate r) (scale 1 1))` instead of `(at x y r)`.
`export_specctra_dsn` no longer fails on such boards with `footprint has no position`,
and courtyard, bounds, pad, placement, verification and closed-board move and flip
tools now see those footprints. A `(transform ...)` that is not a rigid move (a
non-unit or mirroring scale, a `(flip ...)` entry, or both forms at once) is refused;
`get_footprint_pads` refuses it with `malformed_file`. No caller action is needed.

### `update_pcb_from_schematic` stages additions in bounded columns and refuses out-of-range staging (patch release)

`update_pcb_from_schematic` staged every footprint it adds in one column below
the board's top edge. A large import ran past the 2147.483647 mm KiCad's 32-bit
board coordinates hold, and KiCad moved those footprints by 2^32 nm onto other
parts while the apply reported them added (#1199).

Additions now fill columns to the right of the board. A column ends at the
board's height or the side of the square the additions fill, whichever is
taller; if any part would then lie past the limit, columns run to the limit
instead. A part taller than a column gets a column of its own. Each footprint's
whole box (pads, drawings including the courtyard, field anchors and reference
points) gets its own slot, 5 mm from its neighbours. Staged positions, and
therefore `plan_revision`, differ from plans computed before this change; apply
already requires a fresh dry run.

A plan in which a staged footprint would still reach past ±2147.483637 mm
(Copperpour's guard, 10 nm inside KiCad's limit), such as one for a board drawn
near the limit, is refused in the dry run and the apply alike, and no PCB change
is sent. The response is `isError: true` with `error.kind: "plan_blocked"`,
keeps `status: "conflict"`, and has one `staging_out_of_range` diagnostic per
such footprint; `error.reasons` repeats their messages, and `message` counts
them. A file written for `output` holds the same response. Move the board toward
the origin or add fewer parts at a time.

### `update_pcb_from_schematic` updates footprints that own a reference point on KiCad 10.0.7+ (patch release)

`update_pcb_from_schematic` skipped every in-place update of a footprint that
owns a reference point, its `(point …)`, on every KiCad version: with a
`footprint_children_not_carried` conflict, or, when only its sheet differed,
with a `footprint_sheet_not_updated` note
([#1195](https://github.com/Copperpour/Copperpour/issues/1195)). 617 of KiCad
10.0.8's stock footprints own one, among them the DIP packages.

On KiCad 10.0.7 and later, KiCad's API lists a footprint's points and keeps
the ones an update sends, so the sync now updates such a footprint in place,
sending its points as KiCad lists them. Before 10.0.7 it is skipped as
before, and the message names the KiCad version. Still skipped on every
version:

- a footprint that owns a group or a variant; on KiCad 10.0.7+ its message no
  longer counts points;
- a footprint the schematic names differently, which the sync would replace
  with the new footprint and its points;
- a footprint whose points KiCad's item read does not list as the board KiCad
  writes has them; run the dry run again.

A skipped update leaves the rest of the plan to apply; with nothing else to
apply the plan is a conflict, or `noop` when only a sheet-only update was
left out.

### Template tools return structured lookup and load errors (minor release)

`get_template` and `apply_template` now return `invalid_argument` for an
unknown template ID. `error.field` is `template_id`, and `error.reason` names
the requested ID. Use `search_templates` to find an available ID.

For `apply_template`, loading the requested saved schematic can return:

- `file_not_found`: `error.path` and `error.absolute_path` identify the missing
  or unreadable schematic. `message` retains the load diagnostic. Correct the
  path or make the schematic readable and retry.
- `malformed_file`: `error.path` and `error.reason` identify the file and load
  diagnostic. Repair or re-save the schematic in KiCad before retrying.
- `plan_blocked`: `error.operation` is `apply_template` and `error.reasons`
  includes the schematic path and diagnostic for another load failure, such
  as a failure to acquire the cooperative lock before the document is read.
  Correct the condition reported in the diagnostic before retrying.

Decode the MCP error text as JSON and branch on `error.kind`. Use `message`
for display. These refusals leave project files unchanged. Successful template
responses and errors after the initial load keep their existing behavior.

### `unregister_symbol_library` and `unregister_footprint_library` remove library table entries (minor release)

Two new tools in the `library_maintenance` toolset complete the registrars in
`library`: an entry created by `register_symbol_library` /
`register_footprint_library` can now be retired through a tool instead of
hand-editing `sym-lib-table` / `fp-lib-table`. They live in
`library_maintenance` because the `library` toolset is at its 20-tool soft
cap; load it with `load_toolset('library_maintenance')`.

Both take `nickname`, `scope` (`global` or `project`, default `project`) and
`project` (a `.kicad_pro` path or project directory; required for project
scope). They report `state` of `removed` or `unchanged` — `unchanged` when the
nickname is absent or the table does not exist, with no entry change in either
case. One exception: a table whose root element is the wrong kind is repaired
on touch (as the registrars do), which writes the repaired root while still
reporting `state: "unchanged"` alongside `repaired_table_root: true`.

A removal refuses with `plan_blocked`, writing nothing, while an entry would
actually be removed and the given project's saved schematic (`.kicad_sch`) or
board (`.kicad_pcb`) still references the nickname, naming the file and the
affected lib ids in `error.reasons`. Project scope always runs the check;
global scope runs it when `project` is passed too. An absent nickname reports
`unchanged` even where the project still names it — the caller can retire a
nickname whose placements are already gone. Malformed tables and duplicate
nicknames refuse with `invalid_argument` on `table` / `nickname`, the same
kinds the registrars return. Unrelated entries, their metadata and KiCad's own
formatting are preserved.

## v0.18.0

### Add `apply_schematic_cleanup` (minor release)

Preview one saved sheet with `plan_schematic_cleanup` from `sch_readability`. Load
`sch_batch` and pass `apply_schematic_cleanup` the same `schematic`, region and
`movable` arguments plus the preview's `revision`. Do not send a plan object.

The tool replans from the saved sheet, checks connectivity and writes at most once.
It checks the saved anchors, wires, junctions and pin nets, and verifies that
the saved file matches the written bytes.
It returns the applied `steps` in preview format, with wire and junction UUIDs, and
the saved `revision`. An empty plan returns `unchanged: true` and does not write.

On `conflict`, close any editor holding the sheet, then preview the current file
before applying again. `plan_blocked` lists the checks that failed before writing.
On `mutation_outcome_uncertain`, inspect the saved sheet before retrying: the file
may have changed.

Use a regular schematic file, not a symbolic link or directory.
Copperpour's lock coordinates its own writers. Close the editor and stop
other writers before applying: a process that ignores the lock can still
save between the last check and the rename.

### Wire deletion prunes redundant junctions consistently (patch release)

When `batch_delete` deletes wires by UUID, it now checks the junctions those wires
touched against the sheet after the requested deletions. The same rules as
`batch_delete_schematic_wire` apply: redundant junctions are removed, while needed
and unrelated junctions stay.

All three wire-delete tools now find touched junctions using saved coordinates
on horizontal and vertical wires and at diagonal wire ends. A mixed component
and wire deletion leaves dots merely near a removed wire or pin alone and
does not add dots. Wire deletion keeps dots that connect surviving items
mid-span, even close to a wire end, and conservatively keeps dots inside
surviving diagonal wires.

The wire and junction deletions are saved together. No arguments or response keys
changed. The existing `junctions_pruned_count` and `junctions_pruned_uuids` now also
include junctions pruned because of wire deletion. `deleted_item_uuids` still lists
only explicitly selected items. Callers no longer need a second call to remove
junctions the wire deletion made redundant.

### `get_board_extents` and `update_pcb_from_schematic` measure live board tables on KiCad 10.0.7+ (patch release)

KiCad 10.0.7 added `kiapi.board.types.Table` and began listing board tables via
`GetItems`. `get_board_extents` and `update_pcb_from_schematic`'s live staging
bounds now decode and measure listed tables instead of reporting them as
`undecodable` in `unavailable_item_classes` ([#757](https://github.com/Copperpour/Copperpour/issues/757)).

On KiCad 10.0.7+, live `get_board_extents` answers include tables in
`measured_item_counts.tables` and in the returned bounding box, and omit
`"tables"` from `unavailable_item_classes` (leaving only `"generators"` on
KiCad 10.0.8). On KiCad releases before 10.0.7, where KiCad refuses `GetItems`
for tables with `AS_BAD_REQUEST`, `"tables"` is still reported as `refused` in
`unavailable_item_classes`. Saved-file reads are unchanged and still report
tables in `unmeasured_item_counts`.

### `check_connector_pin_signals` reports unnamed connector signals (minor release)

Load `sch_readability` and pass `schematic`, the path to one saved `.kicad_sch` file.
Evidence comes from that sheet alone. The tool does not read unsaved editor state or
modify the sheet.
The check refuses if any placed symbol on the sheet has unresolved pin geometry, even
if that symbol was not selected. Its pins could affect the reported connections.
It checks symbols whose reference prefix is exactly `J` by default. An explicit
`references` array replaces that rule. An empty array selects nothing. Power symbols
are excluded even when requested; references that select nothing appear in
`unmatched_references`.

`connectors` lists the selected symbols with their units, selection rule, and pins,
in natural reference and pin-number order. Each pin has a `status`, `evidence`, and
`context`. Only `unidentified` pins appear in `findings` and `unidentified_count`.
`no_connect` and `unconnected` are reported separately; use `find_orphan_items` or
ERC to look for bare pins.

Evidence can include `label`, `power_symbol`, `sheet_pin`, and the connector's own
meaningful, visible `pin_name`. The `context` includes the nearest label or power
symbol on the pin's own wire run, if present, with a straight-line `distance_mm`.
An evidence source elsewhere on the merged net has no nearest item on this run,
so its `nearest_label` or `nearest_power_symbol` is `null`.
The tool applies no distance threshold. For an unidentified pin, `context` and the
finding include the net name when available and `other_pin_names` on that net.
These names explain what is connected, but do not identify the connector pin on
the drawing. A wire stub with no other pin can be `unidentified` even when KiCad
names its net `unconnected-(…)`.

To spell net names derived from pins, the tool looks up the owning project's unit
notation. `unit_notation_source` is `project` when project settings are available,
or `kicad_defaults` otherwise. Project lookup does not add evidence from other sheets.

Existing connectivity tools and their responses are unchanged.

### `check_freerouting` runs the JAR with `-help` and reports `freerouting_version` (patch release)

`check_freerouting` proved that the JAR runs with `java -jar <jar> --version`.
Freerouting has no `--version` option: every release rejects it and exits 1,
so `available` was always `false` and `note` said the JAR did not run, even
when routing worked. The probe now runs `-help`, which every release since 1.9
accepts and exits 0 on. `available`, `version_checked` and `version_output`
keep their names and meaning; `version_output` now holds the `-help` output.

The response adds `freerouting_version`, the version Freerouting logs when it
starts (`2.6.0`), or `null` when the output does not show one. Callers that
treated `available: false` as a broken install can trust it again.

### Add `check_placement` (minor release)

Load `sch_readability` and call `check_placement` with `schematic` to check one
saved sheet's placement. `overlaps`, `overlap_count`, `bounds_resolved` and
`bounds_unresolved` are the same as `check_schematic_overlaps` returns for that sheet at
its default tolerance. `off_grid_pins` lists each placed symbol pin tip whose X or Y is
not a multiple of 1.27 mm, the nominal KiCad schematic grid, with its reference, symbol
UUID, unit, pin number and position. One KiCad internal unit (0.0001 mm) of drift
counts as off the grid. The project's own connection-grid setting is not read.

To check an expected alignment, pass `alignment_pairs`, an array of
`{a, b, alignment}` records. Each `a` and `b` is a distinct
`{symbol_uuid, pin_number}` selector using the saved placed symbol UUID, not its
reference or a library UUID. `row` compares pin-tip Y; `column` compares pin-tip
X. The check uses the resolved coordinates rounded to six decimal places in mm,
with no extra alignment tolerance. It does not infer pairs from wires or nets.
An omitted, null, or empty list checks zero pairs.

`alignment_pair_count` counts the pairs checked. `misaligned_pairs` lists only
mismatches in request order, with a zero-based `pair_index`, the expected
`alignment`, the absolute perpendicular `offset_mm`, and both resolved pins.
An omitted or malformed required selector field, an unknown pin number on a
resolved symbol, or identical selectors return `invalid_argument` with the indexed
field. A valid UUID that names no placed symbol returns `stale_target`. A
duplicate symbol UUID or a pin number with multiple placed endpoints returns `ambiguous_target` with
the matching identities and positions. Target errors name the indexed selector
in `target`. The entire call is refused without choosing a match.

Pins come from the placed unit and body style; stacked pins with one number and
position are listed once. A sheet whose symbol pins cannot all be resolved, or whose
wire endpoints or label anchors cannot be read, returns `malformed_file` with its `path`
and `reason` instead of a partial report. A missing file returns `file_not_found`.
The tool does not write, open KiCad, run ERC or follow child sheets.

### `check_schematic_overlaps` moves to `sch_readability` (minor release)

Load `sch_readability` instead of `sch_analysis` before calling
`check_schematic_overlaps` directly. If the toolset is unloaded, a direct call returns
`toolset_not_loaded` naming `sch_readability`. The tool name, arguments and results are
unchanged. Read-only calls through `call_tool` still work without loading the toolset.

### `check_schematic_overlaps` reports wires crossing symbol field text (minor release)

The read-only check now returns `wire_field_overlap` for each wire segment that enters
the text run of a visible Reference or Value on an ordinary symbol. Touching an edge
does not count. Ending at a field anchor does count if the wire enters the run: the
anchor is not an electrical attachment point. Power symbol Values are still reported
only as `wire_label_overlap`. Custom fields and free text are not checked for wire
crossings.

A wire through both a symbol body and one of its fields can report both `wire_overlap`
and `wire_field_overlap`.

Power classification uses the embedded `(power)` marker, not the library ID or
reference. A symbol with unresolved body and pin geometry is listed in
`bounds_unresolved`. If its definition is missing, a surviving visible Reference or
Value can still report as `wire_field_overlap`. If the definition still has the
`(power)` marker, a crossed Value remains a `wire_label_overlap`.

`a` gives the wire UUID and endpoints, `b` identifies the field in the same form as
`text_overlap`, and `bounds_b` gives the text run's bounds in millimetres. Existing
arguments and finding types are unchanged. Callers that group findings by type should
handle `wire_field_overlap`. Previously clean sheets can now report findings, which
are included in `overlap_count`.

### `check_schematic_overlaps` reports wires crossing label text (minor release)

The read-only check now returns `wire_label_overlap` when a wire segment enters the text
bounds of a local, global, or hierarchical label or the visible Value of a power symbol.
The check uses the text run, not a label's outline or flag. A wire that attaches at a
label's anchor without entering the run does not count. For a local label, a wire along
the baseline or meeting it from the side opposite the text does not count.

`a` contains the wire UUID and endpoints, `b` identifies the label or power symbol field
in the same form as `text_overlap`, and `bounds_b` gives the text bounds in millimetres.
Existing arguments and finding types are unchanged. Callers that group findings by type
should handle the new type. A previously clean sheet may now have findings, and
`overlap_count` includes them.

### `check_schematic_overlaps` reports wires crossing pin names and numbers (minor release)

The read-only check now returns `wire_pin_text_overlap` for each wire segment that
enters the run of a drawn pin name or number. Touching an edge does not count. A wire
ending on a pin's tip does not count unless it runs on into the text. A wire can report
`wire_overlap` for a body and `wire_pin_text_overlap` for the same symbol's pin text.

`a` gives the wire UUID and endpoints. `b` has `kind: "pin_text"`, the placed symbol's
`reference`, `unit` and `symbol_uuid`, the `pin_number`, `role` (`name` or `number`), the
drawn `text`, and the pin's tip in `tip_x` and `tip_y`. `pin_uuid` is the saved pin's
UUID when no other drawn pin shares its number, otherwise `null`. `bounds_b` gives the
text run's bounds in millimetres. A selected alternate's name replaces the library
name. Hidden pins, hidden names or numbers and empty text are not checked.

The response has a new key, `pin_text_unresolved`. It lists each symbol whose pin text
could not all be measured, with `reference`, `unit`, `symbol_uuid` and `reasons`, for
example `unsupported_stacked_pin_number` or `undefined_pin_alternate`. Such text is not
reported as clear. `bounds_unresolved` is unchanged and still covers body bounds only.

`compare_schematic_layout` counts the new type as `wire_pin_text_overlap` in the text
and pin visibility tier. It reports `pin_text_unresolved` as a diagnostic. If any pin
text is unresolved, that term is `null` and in `not_compared`. The other terms are
not affected.

Existing arguments and finding types are unchanged. Callers that group findings by type
should handle `wire_pin_text_overlap`. Previously clean sheets can now report findings,
which are included in `overlap_count`. The authoring tools' clearance reports do not
include the new type.

`check_schematic_page_fit` now places pin names inside at KiCad's default 0.508 mm when
a library symbol gives no `(pin_names (offset …))`, as KiCad does. It used to place them
outside, so its answer can change for such symbols.

### `check_schematic_wire_runs` measures drawn wire runs (minor release)

Pass `schematic` for one saved sheet. The `sch_readability` tool flags runs at least 100 mm
long or with at least 10 mm of extra wire over the direct orthogonal distance. This
includes a wire that doubles back along the same line without a bend. Both thresholds
are positive, absolute millimetres. Override them with `long_run_mm` and `detour_mm`;
they do not scale with paper size.

Findings list ordered segments with their saved wire UUIDs, endpoint status and the
sheet's net name if known, including pin-derived names. A bare crossing does not split
a run, and a near miss does not count as an attachment. Use `pin_geometry_resolved` to
check whether open ends could be established.
Pin-derived names use the owning project's symbol-unit notation when available and
KiCad's default notation otherwise.
Buses, diagonal and zero-length wires, and other sheets are not scored. A run that
returns to its start is skipped. If attachments divide a loop into runs with distinct
ends, each run is measured as usual.
A missing `schematic` returns `file_not_found` with its `path`. A file that does not
parse as a KiCad schematic returns `malformed_file` with its `path` and `reason`.
Unreadable wire segments count as skipped. Unreadable positions on labels, junctions,
no-connect markers or sheet pins return `malformed_file`.
The tool does not edit the sheet or establish that a shorter route would be safe.

### Schematic connection tools no longer draw zero-length wires (minor release)

When two verified, electrically connectable pins touch on the saved schematic,
`connect_pins` succeeds without writing. Check for `already_connected: true`
with `x` and `y` in millimetres instead of `connected` and `path`. If either pin
is electrically unconnected or cannot be verified, the tool refuses
with `plan_blocked`. Save any changes in KiCad before relying on this result.

`batch_connect_pins` reports those successes in `already_connected`, with
`pair`, `x` and `y` for each. `connected_count` still counts only drawn routes.
Read `errors` even on success: a batch can report an existing contact alongside
refusals. With no drawn routes, the batch writes nothing.

`add_schematic_connection` refuses a route if KiCad would read any leg as a
zero-length segment. Coincident coordinates alone do not prove a connection.

Separately, named-pin routes now refuse if the selected body style does not place
a requested pin at the resolved position, or if KiCad would read the proposed wire
end away from that pin. The latter can happen when the symbol origin and local pin
offset round differently from the final wire coordinate. The router does not move
either endpoint to compensate. Save the sheet in KiCad and inspect the pin positions
before retrying. Existing zero-length wires are not removed.

### Add `compare_schematic_layout` (minor release)

Load `sch_readability` to score a saved `schematic` sheet. Pass `baseline` to compare
two saved copies of the same sheet. The tool reads neither unsaved editor changes
nor other sheets. It writes nothing and does not run KiCad.

A missing or unreadable sheet returns `file_not_found` with its path. Invalid
schematic content returns `malformed_file` with the path and reason.

`score` is a vector, not a weighted total. With a baseline, `baseline_score`
reports the same fields and `delta` gives current minus baseline for each scored
term. `bounds_unresolved`, `wire_segments` and `power_symbols` are diagnostics,
not ranking terms. Unavailable terms are `null` and appear in `not_compared`.
`pin_contact` and `short_pin_wire` follow `find_pin_contacts` with its default
2.54 mm minimum. Without a baseline, `baseline_score`, `delta` and `verdict`
are `null`.

`blocked` means the comparison could not establish that the two sheets preserve
pin nets, symbol identity, saved PCB and BOM properties, or the embedded symbol
metadata described below. Use `verdict` for decisions and `reasons` for
human-readable details. For an intentional power-symbol
removal, pass its placed UUID in `removed_power_symbol_uuids`. Remaining pins
must keep their nets, and each named net must retain its name and scoped aliases.
The comparison does not check the ERC effect of removing a power symbol.

The comparison checks saved fields and export flags, including per-project and
per-path variant overrides and settings on child-sheet placements. It does not
open child sheets or project files. Moving field text on a placement with a
literal variant override is allowed when no unresolved inputs can affect exports.
When the saved root instance supplies an unambiguous reference, changing only
the superseded placed Reference does not itself change symbol identity.
The comparison uses saved rule-area outlines and placement bounds to compare
effective export flags and Component Classes. If it cannot prove a placement's
membership, it refuses the change. It also refuses edits when an attached
directive may assign a Netclass, since the comparison cannot prove those
assignments are unchanged.
For exported text, the comparison checks saved field, title, page and
same-sheet cross-reference inputs. It checks pin inputs without resolving the
exact pin name or alternate, and refuses a `NET_CLASS` expression if saved
connection inputs differ. A field move can pass with an expression whose
inputs stay equal. If expression equality cannot be proved, the comparison
refuses edits to possible saved inputs. It does not establish the value of
project variables or expressions in other sheets.

For each retained symbol, the comparison checks `lib_name`, the embedded
definition's jumper flag and groups, included library fields, and unit or
body-style records and names, including units not placed on the sheet. It checks
pin numbers, names, electrical types, positions, and saved order. It ignores
symbol drawings and pin-text formatting and does not read external libraries.
It does not compare embedded Description, `ki_keywords`, or `ki_fp_filters`;
see [#938](https://github.com/Copperpour/Copperpour/issues/938).

Use snapshots with the same schematic format version. KiCad can read identical
saved tokens differently across versions. When a symbol is retained, the
comparison refuses differing versions and reports both versions once. The exact
comparison can also block library-only edits that do not change an export, such
as spelling out a default unit name. Review deliberate library edits separately
before choosing a new baseline. See [#942](https://github.com/Copperpour/Copperpour/issues/942).

Otherwise `improved` means the first tier with a different sum went down and
no individual term in the first two tiers went up. The tiers, in order, are
connectivity-related findings, text and pin visibility, wire and power-symbol
clutter, then wire length in mm. `wire_field_overlap` counts the same crossings as
`check_schematic_overlaps` in the text and pin visibility tier. Moving a field clear
of a wire can improve the score without changing connectivity. `unchanged` means
every compared term tied; other comparisons are `not_improved`. The wire clutter
terms count simple bends, straight splits, diagonals, stacked wire pairs, and excess
supply symbols for the same rail on one drawn node, not across separate islands
joined by name.
`PWR_FLAG` does not count toward that redundancy term.

Compare alternative results of one authoring call, not the input with the new
connectivity. For idempotence, also check that the operation under test wrote no
bytes. An `unchanged` score alone does not prove that.

For clearance, check the actual items a call adds or moves. They must add no
`check_schematic_overlaps` finding (including `wire_label_overlap`), collinear
wire overlap or pin contact. A better sheet-wide score does not establish
clearance for an individual item. Wire-label overlaps and the wire-run measures
from #768 are not ranking terms in this version.

### `connect_to_net` tries to keep its stub and label clear (minor release)

The tool tries 2.54, 5.08 and 7.62 mm when `stub_length` is omitted. With
`direction: "auto"` (or no `direction`), it tries the allowed lengths outward before
turning across. An explicit direction or length stays fixed. A clear outward 2.54 mm
stub stays where it was. With `stub_length: 0`, the label stays on the pin and no wire
is drawn. If the permitted directions give different label orientations, `auto` can
turn the label to clear nearby items.

Use `label` and `wire` in the reply instead of assuming a 2.54 mm stub. The new
`stub_length` gives the length used in mm, and `text_overlaps` lists clearance findings
introduced by this call. It can include `collinear_overlap` beyond the kinds
`check_schematic_overlaps` reports. The shared clearance rule also checks `pin_contact`
when symbol pins change; `connect_to_net` does not move or add symbol pins.
An empty list means no measured findings. Like `check_schematic_overlaps`,
`bounds_unresolved` lists references whose symbol bounds could not be checked.
Missing bounds do not by themselves prevent a write. As before, `wire.x1` and
`wire.y1` retain the input precision for coordinate calls. `stub_length` measures
the saved wire at KiCad's precision.

If every candidate has a finding, the tool writes the first electrically safe
candidate and reports its findings. If none is electrically safe, it still returns
`plan_blocked` without writing.

`batch_connect_to_net` and `connect_passthrough` are unchanged.

### `create_footprint` writes the KiCad 10 format, and its outlines follow the body (minor release)

[#711](https://github.com/Copperpour/Copperpour/issues/711), as agreed on #704.

#### Format

`create_footprint` writes the format KiCad 10's footprint writer writes, the one
`upgrade_library` produces, so `kicad-cli fp upgrade --force` gives the file
back unchanged, UUIDs and the generator aside:

- `(version 20260206)` and `(generator_version "10.0")`, tab-indented as
  KiCad lays files out; `(generator "copperpour")` stays.
- Reference and Value as `(property …)` fields instead of KiCad 7's
  `(fp_text reference|value …)`, beside hidden, empty Datasheet and
  Description properties, as KiCad adds them.
- `(duplicate_pad_numbers_are_jumpers no)`, `(embedded_fonts no)`, a UUID on
  every item, `(fill no|yes)` instead of `(fill none|solid)`.
- Graphics and pads in the order KiCad sorts them, pad layers in KiCad's order
  (`"F.Cu" "F.Mask" "F.Paste"`), `(remove_unused_layers no)` on a plated hole,
  a pad rotation in [0, 360) (-90 is written as 270), lengths in whole
  nanometres without trailing zeros (`1.85`, not `1.8500`).
- No `(descr "")` when the description is empty.

A caller that read the file as text, for example looking for `fp_text`, reads
the properties instead. KiCad reads both, and an older KiCad cannot open the
new file; Copperpour targets KiCad 10 only.

#### Outlines

With `body_width` and `body_height`:

- the courtyard goes around the pads **and** the body, plus the clearance
  (it went around the pads only, so a wider body stuck out of it);
- the silk runs 0.11 mm outside the body, as line segments broken where they
  would come within 0.2 mm of a pad (it was a rectangle 0.15 mm outside the
  pads, under a wider body).

Without a body, both follow the pads as before. Pad rotation now counts in the
pad envelope: a pad rotated by 90° spans its height along X.

#### `body_height`

`body_height` was described as the body's height, but it has always been the
body's size along Y, seen from above, and it still is. Its description now says
so. Pass the 3D height to the model, not here.

### `create_footprint` supports silkscreen modes and side-specific courtyards (minor release)

Set `silkscreen` to `outline` (the default) for the generated front silk outline
and pin-1 dot, `pin1_only` for the dot alone, or `none` for neither. The
Reference stays on `F.SilkS`, and the fab chamfer is still generated. The
`pin1_marked` result reports whether a silk dot was written. It is false when
the mode suppresses the dot or no tested position fits inside the outline
with clearance from the pad extents.

Front copper gets an `F.CrtYd` and back copper gets a `B.CrtYd`. Through-hole
pads and pads on both copper sides get both. Footprints with only technical
pad layers retain the front courtyard. Each generated courtyard encloses the
pad envelope and the supplied body when present.

Footprints generated by `import_jlcpcb_part` use the same courtyard and
pin-1 placement rules with the default silkscreen mode.

### Atomic PCB updates for `move_schematic_objects_between_sheets` (minor release)

Moving schematic objects now also updates matching footprint paths, their saved sheet
names and filenames, and renamed nets on the project's same-named `.kicad_pcb`.
The board and sheets change in one transaction. Footprint UUIDs, placement, and routing
stay the same.

A PCB net rename must keep differential-pair membership and polarity. It must also
keep the project's explicit net assignments and match the same netclass patterns.
The tool refuses patterns it cannot compare reliably unless the wildcard matches
both net names.
Without a PCB, the existing restriction on netclass patterns other than `*` still
applies to schematic net renames.

Run a new dry run before applying. Review `affected_files`, `pcb_path_mapping`, and
`pcb_net_name_mapping`. If a board exists but `kicad-cli` is unavailable, the net mapping
is `null`. Make `kicad-cli` available and plan again; you cannot apply an unchecked plan.

The tool never rewrites the same-named `.kicad_dru`. It requires the file to stay
unchanged, or to stay absent if it does not exist. Use a regular file for custom rules;
the tool refuses symlinks and directories. Before renaming PCB nets, it checks
conditions and assertions for net-name dependencies. Before relinking a footprint
to another sheet, it checks them for sheet dependencies, even if no PCB net changes
names. That includes rules that use component classes when Board Setup can assign
them. If the tool cannot rule out the relevant dependency, it refuses the move and
names the rules file. With no PCB, custom rules do not block a schematic net rename.

### The library refresh and Update PCB's replacement take footprints with custom pads (minor release)

As agreed on [#679](https://github.com/Copperpour/Copperpour/issues/679), part 2:
`update_footprints_from_library` and Update PCB's footprint replacement take
footprints with custom pads too. A refresh compares each custom pad's anchor,
size and primitives with the library's, so a footprint placed from its library
plans no change, and a changed pad plans `pads`. Before, both refused them
("pad shape 'custom' is not supported by typed library refresh").

A custom pad with `(clearance convexhull)`, or a primitive the shared model
does not read, is still refused, as in live placement.

### New tool `delete_symbol_pin` (minor release)

[#716](https://github.com/Copperpour/Copperpour/issues/716). No tool could remove
one pin of a library symbol: a duplicate pin, as KiCad's symbol checker reports
it, could only be fixed by deleting the whole symbol and re-entering it, losing
its graphics, field positions and UUIDs.

`delete_symbol_pin` (toolset `library_maintenance`, as `library` is at its
size cap) removes one pin, chosen as
`edit_symbol_pin` chooses one: `pin_number`; `unit` and `body_style` when the
number is in more than one unit or body style; `pin_name`, or `pin_x` and
`pin_y`, when pins share a number in one unit and body style. The pin's block
and its line go; everything else in the library stays as written.

- **Answer:** `removed` gives the pin's number, name, type, style, unit, body
  style, position, angle, length and visibility. `derived_symbols` names the
  symbols that extend the symbol, directly or through other derived symbols:
  their pins are its, so they lose the pin too.
- **Refused before writing:** a choice that fits more than one pin
  (`ambiguous_target`, naming the candidates), a number the symbol does not have,
  a selector that matches none, and a derived symbol (`invalid_argument` on
  `symbol_name`, naming its root, whose pins it shows).

`add_symbol_pin` follows in a separate change, as agreed on #716.

### Wire deletion reads the wire's own UUID (patch release)

`delete_schematic_wire` and `batch_delete_schematic_wire` now find a wire by its
own UUID even if the saved UUID is unquoted or an earlier non-wire item shares
it. A UUID shared by multiple wires is not deleted. When nothing can be deleted
because of a duplicate wire UUID, these tools return `plan_blocked`. A batch
still applies its unambiguous requests and lists the blocked UUIDs in `errors`.
Repair duplicate UUIDs in the sheet before retrying those requests.

### Diagonal label and junction attachment (patch release)

Labels and junctions can also attach mid-span to diagonal wires. Junctions must be
exact; labels use KiCad's segment hit rule. The existing routing refusals for
near-axis diagonals are unchanged.

### `edit_component` renames board-owned footprints in place with `new_reference` and optional `kiid` (minor release)

`edit_component` now accepts optional `new_reference` and `kiid` arguments and reports `kiid` at the top level of its response, with `reference` now included in `before`, and in `changed` when it changes.

- `new_reference` renames a placed footprint in place in one KiCad undo step and proves the committed reference from a fresh readback by KIID.
- Renaming a footprint linked to a schematic symbol (non-empty `symbol_path`) is refused with `plan_blocked` so the board and schematic do not silently diverge; rename schematic-owned footprints via `edit_schematic_component` and `update_pcb_from_schematic`.
- A renamed footprint with no symbol link that takes a reference the schematic uses is adopted by the next `update_pcb_from_schematic`, which matches it by reference, as KiCad's Update PCB does.
- Renaming to a reference already carried by another footprint on the board is refused with `plan_blocked`.
- Optional `kiid` pins the exact footprint instance (and disambiguates duplicate board-only references such as `REF**`), refusing with `stale_target` if that KIID is absent or no longer carries `reference`.
- A `reference` several footprints carry, given without `kiid`, is refused with `ambiguous_target`; its `candidates` are their KIIDs and the message gives each one's position. It was a `handler_error` preflight refusal before.
- Existing callers that omit `new_reference` and `kiid` keep the same inputs and edit behavior.

### `edit_footprint_pad` changes a pad's layers (minor release)

`edit_footprint_pad` takes `layers`, the pad's new layers
([#710](https://github.com/Copperpour/Copperpour/issues/710)), for example to
give an SMD pad on `F.Cu F.Mask` back its `F.Paste` stencil opening. Before,
the only way was to rebuild the footprint with `create_footprint`, which gave
every item a new UUID.

- **Names:** the ones `create_footprint` accepts for a pad (`F.Cu`, `B.Cu`,
  `F.Paste`, `B.Paste`, `F.Mask`, `B.Mask`, `*.Cu`, `*.Mask`), checked by the
  same code.
- **Write:** the pad's `(layers …)` is replaced in place, so the pad keeps its
  UUID and every other child, and written as KiCad's footprint writer orders
  it: `*.Cu` for front and back copper, `*.Paste` and `*.Mask` for both sides,
  then the rest as `F.Cu`, `F.Mask`, `B.Cu`, `B.Mask`, `F.Paste`, `B.Paste`. A
  name given twice is written once. With `match_all`, every pad with the number
  changes.
- **Answer:** `layers` gives the previous and current layers as written; one
  object when every edited pad agrees, a list of the distinct changes otherwise.
- **Refused** as `invalid_argument` on `layers`: an empty list, a value that is
  not a list of strings, and any other layer name.

### New tool `edit_symbol_pins` (minor release)

[#868](https://github.com/Copperpour/Copperpour/issues/868). `edit_symbol_pin`
changes one pin per call, each call a revision-checked read and write of the
whole library, so a change to many pins of a symbol was many writes, and a
failure halfway left the symbol with some pins changed. A new length also kept
the connection point, so a longer pin grew into the body unless the caller
moved it outward by the difference, computed per pin from its angle.

`edit_symbol_pins` (toolset `library_maintenance`) takes `library_path`,
`symbol_name` and `pins`, a list of entries each with `edit_symbol_pin`'s
arguments for one pin: its selectors and the parts to set.

- **All or nothing:** every entry is checked before anything is written, in one
  read and one revision-checked write; a refused entry writes nothing, and the
  refusal names it (`pins[1].new_number`, or a message starting `pins[1]: `).
  Two entries choosing the same pin are refused.
- **As read before the call:** entries choose pins as the library reads before
  the call, so two pins can swap numbers. A new number is refused when another
  pin stands for it once the whole call is applied.
- **`keep`:** `"connection_point"`, the default, as `edit_symbol_pin` does, or
  `"body"`, with `length`: the connection point moves along the pin by the old
  length less the new one, so the end at the body stays where it is. It cannot
  go with `x`, `y` or `angle`.
- **Answer:** `pins`, in entry order, each with the pin's number as asked, name,
  unit, body style and `changes`, as `edit_symbol_pin` reports them; off-grid
  warnings in `warnings`.

`edit_symbol_pin` is unchanged.

### Embedded symbol definitions on replacement and library refresh (patch release)

`replace_component` removes the old embedded definition from the edited sheet when the
last placement stops using it. The successful response adds `removed_lib_symbol` with
the removed definition's name, or `null` when the call removed no definition. A
placement that draws from the old definition through a sheet-local `lib_name` keeps it
in use. Existing definitions are kept on sheets with multiple `lib_symbols` sections.

`replace_component` and `update_symbols_from_library` write new or refreshed embedded
definitions with KiCad-style nested layout. For callers inspecting the file, match
definitions structurally so files written by older releases still work. An unchanged
definition can retain its previous layout.

### Add `find_pin_contacts` (minor release)

Load `sch_readability` and call `find_pin_contacts` with `schematic` to examine one saved
sheet without KiCad. `contacts` lists coincident visible pins of distinct placed symbols
and the wires, junctions and labels at each contact. These wires are geometric
witnesses, not a statement that the net graph joins them to the pins.
`short_wires` lists unbranched
pin-to-pin runs shorter than `min_wire_mm` (default `2.54` mm when omitted or `null`;
`0` reports contacts only). Each run includes its endpoints, total length and wire UUIDs.
The check compares the length rounded to six decimal places in millimetres to the
supplied minimum.

Each contact is centered on a pin tip. All its members are within 0.01 mm of that
tip in each axis; a chain of nearby tips does not extend the group beyond that
tolerance. Wire joints and pin-to-wire attachments use the net graph's endpoint
identity, not the contact tolerance. A zero-length wire only counts as a run if its
position is shared by visible tips of different symbols. Hidden pins, including
hidden pins on older power symbols, do not make contacts or affect runs.
The response also includes `contact_count` and `short_wire_count`.

These are drawing-style findings, not overlap or electrical errors. No file changes;
other checks and tool calls are unchanged.

### `find_tools` searches the registered tool catalogue (minor release)

Call the always-visible `find_tools` with a non-blank `query` of up to 200
characters and an optional `limit` from 1 to 50 (default 20). It searches
registered KiCad tools by name and description, including tools from unloaded
toolsets. Each match includes `tool`, `toolset`, `description`, and `loaded`.
Call `load_toolset` with the reported toolset to expose its tools in `tools/list`.

Search is case-insensitive. It ranks exact names first, then names containing
all query words, then name substrings, then descriptions containing all query
words, then partial description matches by number of matched words. Ties follow
toolset registration order and then tool name. An empty `matches` array is a
successful search. `truncated` reports whether additional matches exist.
Searching leaves toolset load state and `tools/list` unchanged.

### `set_footprint_metadata` sets a footprint's Value (minor release)

`set_footprint_metadata` takes `value`, the new text of the footprint's Value
field ([#713](https://github.com/Copperpour/Copperpour/issues/713)). No library
tool could change it before: `rename_footprint` changes it only when it equals
the old name, so a footprint renamed in KiCad or by hand kept its old Value.

- **Write:** only the text changes, as KiCad's `FOOTPRINT::SetValue` changes
  it; the field's position, layer, effects and UUID stay. Both forms are read:
  `(property "Value" …)` and an older file's `(fp_text value …)`.
- **Answer:** `changes.value` gives the previous and current text when it
  changed.
- **Refused** as `invalid_argument` on `value`: a footprint without a Value
  field (the field is never created), and a `value` that is not a string.

### `set_footprint_models` keeps a model's visibility and opacity, and writes KiCad's layout (minor release)

[#715](https://github.com/Copperpour/Copperpour/issues/715). `set_footprint_models`
had no field for a model's `(hide yes)` or `(opacity …)`, and `replace` rewrote
every model of the footprint, so it dropped both without saying so.

- **Arguments:** each model takes `visible` (default true) and `opacity` (0 to 1,
  default 1), named as `set_placed_footprint_models` names them. They are written
  as KiCad writes them: `(hide yes)` only when hidden, `(opacity …)` with four
  decimals only when not 1, both before `(offset …)`.
- **`replace`:** a new model with the path of a replaced one that omits
  `visible` or `opacity` keeps that model's value (each replaced model lends its
  values once). A replaced model that was hidden or transparent and whose path
  no new model has is reported in the new `warnings`.
- **Layout:** the block is written as KiCad lays it out, each transform and its
  `(xyz …)` on its own line, in the file's own indentation, so a KiCad save no
  longer rewrites it. `kicad-cli fp upgrade --force` of a KiCad 10 file the tool
  changed gives it back unchanged.
- **Answer:** `warnings`, always present, lists what `replace` dropped.
- **Refused** as `invalid_argument` on `models`: an `opacity` outside 0 to 1 or
  not a number, a `visible` that is not a boolean.

`get_footprint_info` now lists `models`: each model's `path`, `offset`, `scale`,
`rotate`, `visible` and `opacity`, read as KiCad reads them (a bare `hide`, and
a legacy `(at (xyz …))` offset in inches, included).

### `update_footprints_from_library` verifies target identity, `parent` KIIDs, and preserved state from post-commit readback (patch release)

[#85](https://github.com/Copperpour/Copperpour/issues/85), part B:

- **Always reads back after apply:** `update_footprints_from_library` with
  `dry_run: false` now performs a fresh `GetItems(KOT_PCB_FOOTPRINT)` readback after
  every commit (not only when resetting text effects or changing net-tie pad groups) and
  derives each applied change's `preserved` flags from that observed readback rather than
  the request payload.
- **Parent-field compatibility (KiCad 10.0.6+):** observed on KiCad 10.0.8 (KiCad 10.0.6
  and 10.0.7 follow `board_types.proto` `Since: 10.0.6` and remain unobserved validation
  debt), KiCad preserves `FootprintInstance.parent` (the board KIID) and regenerates
  every rebuilt child's read-only `parent` KIID to the parent footprint's KIID. Apply
  verifies that every updated footprint is present by its exact KIID, kept its
  `FootprintInstance.parent`, has all child `parent` KIIDs pointing to it (and present on
  KiCad 10.0.6+ or whenever pre-update readback carried child parents), and preserved its
  planned instance state; any mismatch or failed readback returns
  `mutation_outcome_uncertain` instead of `status: "applied"`. On KiCad `< 10.0.6` when
  pre-update readback has no child parents, absent `parent` fields remain accepted while
  wrong non-empty child `parent` KIIDs are still flagged.
- **Pre-write refusal:** a board footprint missing its KIID is refused with
  `status: "conflict"` (`footprint_update_conflict`) before any IPC write.

### Placement and `update_footprints_from_library` carry user-text justification, mirror, bold, italic, line spacing and non-square sizes (minor release)

[#85](https://github.com/Copperpour/Copperpour/issues/85), part C:

- **Now refreshed:** `update_footprints_from_library`, and Update PCB's
  footprint replacement, take a library footprint whose `fp_text user` has
  `(justify …)` (`left`, `right`, `top`, `bottom`, `mirror`), `(bold …)`,
  `(italic …)`, `(line_spacing …)` or a font `(size height width)` whose
  height and width differ. Before, they refused it by name ("fp_text user
  effects clause 'justify' is not supported losslessly", "fp_text user font
  clause 'bold' …", "fp_text user non-square font size …"). In KiCad 10.0.8's
  stock library that unblocks 89 footprints. A placed text that has lost one of
  these effects plans `graphics`; one placed from an unchanged library plans
  `noop`.
- **Now carried by placement:** `place_component` and the other live placement
  tools give such a text the library's effects, and no longer list those
  clauses in `not_carried`. Before, the text was placed centred, regular and
  square.
- **Back side:** a library text with `(justify mirror)` reads unmirrored on a
  back-side footprint, as KiCad's flip leaves it.
- **Kept upright:** KiCad turns a keep-upright text that a rotation or a flip
  leaves at 180° or more back by 180° and swaps its justification, so `right
  bottom` at 270° is held as `left top` at 90°. The refresh now compares the
  two as the same text, for user texts and for justified fields alike, where it
  used to plan `graphics`, `metadata` or `text_effects` for them.
- **Still refused:** a font `(face …)`, any other `effects` clause, and a
  `justify` that names a side twice, two sides of one axis, or a value KiCad
  does not write (such as `center`).

### Freerouting discovery takes the highest JAR version in a directory (patch release)

When `route_specctra_dsn` or `check_freerouting` is called without `jar_path`
and one searched directory holds several Freerouting JARs, Copperpour now uses
the one with the highest version in its file name (`freerouting-2.6.0.jar`
over `freerouting-2.5.0.jar`, `2.10.0` over `2.9.0`, a release over a
`-SNAPSHOT` of the same version). It used to take the first in name order,
which kept an old JAR in use after a newer one was installed next to it. The
order in which locations are searched is unchanged. Pass `jar_path` to pin a
specific JAR.

### `get_installation_info` reports cached KiCad prerequisite health (minor release)

The result adds `prerequisite_health` with `source`, `checked_at_unix_ms`, and
observations for the KiCad CLI and IPC. The server records the startup
assessment in the background. Pass `{"refresh_prerequisite_health": true}`
to take a fresh sample with the current server configuration and cache it.

The existing `kicad` block now reports cached CLI evidence. With a blank
`kicad_cli` setting, that block keeps the viewer's installation discovery.
The health finding reports `disabled` for CLI-backed tools that honor the
blank value.
The existing `ipc` block reports an explicit endpoint, a single discovered
candidate, or recent routing evidence from live tools. Multiple automatic
candidates without routing evidence report `ambiguous` and may leave
`configured` false at startup. Live operations keep their endpoint
disambiguation and target checks. For communication and PCB readiness,
read `prerequisite_health.ipc`. Endpoints continue to be redacted.

### `get_symbol_info` lists every pin and counts pins as KiCad does (minor release)

[#712](https://github.com/Copperpour/Copperpour/issues/712), as agreed there.
`get_symbol_info` dropped every pin whose number another pin of the symbol had
already used, so a duplicate was hidden and `pin_count` was the number of
distinct pin numbers.

- **Pins:** every pin is listed, each with `unit` and `body_style` (the values
  `edit_symbol_pin` takes; `null` for a unit whose name KiCad would not read). A
  De Morgan symbol lists each pin once per body style.
- **Derived symbols:** a symbol that `extends` another shows its root's pins,
  as KiCad does; pins written on the derived symbol itself are not shown.
- **`pin_count`:** KiCad's count (`LIB_SYMBOL::GetPinCount`): the pins of every
  unit in body style 1, a pin of body style 0 included, a stacked number such
  as `[2,3,6,7]` counting once per pin; a run like `[1-1000000000]` is counted,
  never expanded. Correct symbols with one drawing per
  pin keep their count. It changes for:
  - stacked numbers, which counted once (`TL431D` 3 → 6): a fix;
  - a pin drawn in two units under one number, such as a shared clock or
    clear, which KiCad counts twice (`74LS78` 14 → 16), as its chooser and
    footprint filter do;
  - real duplicates, which were hidden (two pins 8 in one unit: 17 → 18).

  Of KiCad 10.0.8's 22,911 stock symbols, 72 change.
- **`warnings`:** new, present only when there is one: each pair of pins KiCad's
  symbol checker reports as duplicates (same number, unless both body styles
  are set and differ), with both pins' names, positions, units and body styles.
  Where stacked runs overlap, a pair is reported once for the overlapping range
  (`duplicate pin numbers 500-1000000000: …`), not once per number.

Callers that compared `pin_count` with a footprint's pad count see the
difference for shared pins; the warning names them.

### Pin routing recognizes hidden pin-tip contact (patch release)

`connect_pins` now returns `already_connected: true` with `x` and `y` when
verified hidden pins already connect by contact on the saved schematic. It
does not write a wire. `batch_connect_pins` lists these pairs in
`already_connected`; `connected_count` still counts only drawn routes.

No caller changes are needed. Both tools still refuse coincident `no_connect`
and `unconnected` pins, including selected alternates. For visible and hidden
pins alike, they now refuse coincident contact when a saved placement angle is
missing, nonnumeric or unsupported, or when a placement or library pin has
multiple position records. Saved instance paths must have a reference and a
unit, and their units must match the placed unit. If references differ, both
requested references must match the same applicable sheet path. In that case
the tools refuse noncanonical path spellings rather than risk confusing
two records for the same path. KiCad annotates each reuse of a sheet separately.

### `report_issue` and `discard_pending_reports` meta-tools and `[issue_reporting]` config (minor release)

Added optional Sentry issue reporting behind the default-on `issue-reporting` Cargo feature (omitted from `--no-default-features` offline builds):

- New meta-tools `report_issue` and `discard_pending_reports` (available via `call_tool` only when `call_tool_allow_writes = true`).
- New `[issue_reporting]` config keys (`enabled`, `capture`, `automatic`) and env overrides `COPPERPOUR_ISSUE_REPORTING=0` and `DO_NOT_TRACK=1`.
- Automatic sending is off by default; panics, `handler_error`, and `mutation_outcome_uncertain` results are scrubbed and stored locally as pending reports and surfaced via `pending_reports` in tool results and `initialize` instructions.

### Library footprint pad metadata is carried through live placement and refresh (patch release)

`update_footprints_from_library`, `place_component`, `place_component_array`,
`duplicate_component` and `update_pcb_from_schematic` now carry the
library's pad-local drill offsets, pad copper clearance, chamfered roundrects,
trapezoid deltas and unconnected annular-ring modes through KiCad's typed
footprint API. Explicit zero pad clearance follows the source KiCad file
version. Rerun a previous refresh dry run to obtain a new plan revision.

`repair_corrupted_footprints` carries this metadata on front-side repairs.
A legacy back-side repair that would rebuild this metadata returns `conflict`.

A refresh still reports `conflict` for unsupported library padstack clauses,
including per-layer padstacks, nested drill clauses other than `offset`, and
annular-ring removal on pads that KiCad cannot save with that mode.
If fresh post-commit readback cannot confirm the planned pads of a footprint
with this metadata, refresh reports `mutation_outcome_uncertain`.

### Library tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `list_library_footprints`, `get_footprint_info`,
`get_symbol_info`, `create_symbol`, `list_footprint_libraries`,
`list_symbol_libraries`, `register_footprint_library`, and
`register_symbol_library` now return structured JSON error bodies
(`{"message": ..., "error": {"kind": ...}}`) instead of plain-text
`handler_error` messages (#741).

The existing human-readable refusal text is preserved verbatim in `message`:

- `invalid_argument`: non-directory existing paths passed to
  `list_library_footprints`, malformed `lib_id` syntax or missing symbols in a
  resolved library (`get_symbol_info`), invalid `graphics` / `units[].graphics`
  / `pins` / `units[].pins` / `power_pins` arguments in `create_symbol`, and
  missing or unusable `project` paths in `register_footprint_library` and
  `register_symbol_library`.
- `file_not_found`: absent `library_path` directories
  (`list_library_footprints`), unresolved footprint paths or
  `Library:Footprint` identifiers (`get_footprint_info`), unresolved
  `Library:Symbol` libraries (`get_symbol_info`), and unreadable global or
  project `fp-lib-table` / `sym-lib-table` files (`list_footprint_libraries`,
  `list_symbol_libraries`). Unresolved `Library:Footprint` and
  `Library:Symbol` identifiers leave `absolute_path` empty (`""`).
- `malformed_file`: pads with missing or non-numeric `(at ...)` positions or
  unreadable definitions when `get_footprint_info` is called with
  `include_pads: true`.
- `conflict` and `stale_target`: `FootprintGraphicsError::Conflict` and
  `FootprintGraphicsError::StaleTarget` errors surfaced by `get_footprint_info`
  when `include_graphics: true` or `graphics_layer` is supplied.

Callers inspecting tool error text should read the `message` field of the JSON
error body or branch on `error.kind`.

### Live footprint edits refuse a footprint that owns groups (patch release)

KiCad 10.0.8 rebuilds a footprint from the message a tool sends when it
updates the footprint over the API, and that message carries no groups, so
every group the footprint owned was dropped while the tool reported success.
On a board open in KiCad, these tools now refuse instead, before anything is
written, when a footprint they would change owns a group:

- `move_component`, `rotate_component`, `set_component_placements`,
  `repeat_layout` (also with `dry_run: true`) and `align_components`;
- `edit_component` with an edit, `set_footprint_field`, `edit_footprint_field`
  and `set_footprint_field_style` (every footprint when `references` is
  omitted);
- `edit_board_footprint_graphic`, `set_pad_net`, and
  `set_placed_footprint_models` with `append`, `replace` or `remove`.

The refusal is `plan_blocked`, with one reason per footprint naming it, how
many groups it owns, and the KiCad PCB editor action that keeps them. A batch
is refused whole, naming every such footprint. `repair_corrupted_footprints`
reports a `footprint_children_not_carried` diagnostic per such footprint, so
its plan is a `conflict`. Membership of a board-level group is not ownership
and is not refused.

Each of these calls now reads the board once with `SaveDocumentToString`
before it writes. `flip_component`, which uses KiCad's own flip, and the
closed-board paths, which edit the board file, are unchanged. Make such edits
in KiCad's PCB editor, or ungroup the footprint's items first.

### Named net labels refuse anchors that miss pin tips (minor release)

`connect_to_net` and `batch_connect_to_net` no longer place a label or stub
at a named pin if KiCad would read its anchor away from the pin tip. This
can happen with a legacy saved symbol angle such as `90.5`. The single tool
returns `plan_blocked` without writing. The batch lists each skipped pin in
`errors` and saves any successful siblings. If it applies nothing and rejects
an anchor, it also returns `plan_blocked`. Correct or resave the symbol's
orientation in KiCad and retry only the skipped pins. Explicit coordinate
placement in `connect_to_net` is unchanged.

Nearby labels and wires no longer count as duplicates in the batch. If an
older call left an item off the tip, retrying after correcting the angle
puts the new connection on the pin and leaves the old item for you to remove.

### Named-pin routes reject repeated symbol positions (patch release)

`connect_pins` and `batch_connect_pins` refuse to draw a route if any placed
symbol on the saved sheet has more than one direct `(at ...)` record. KiCad
rejects a malformed second record and uses the last record when both are
valid; Copperpour's pin lookups use the first.

The refusal names the symbol in `plan_blocked` or the batch `errors` list
and does not write. Restore a loadable sheet or verify the position in KiCad
and resave it before retrying.

### Placement, Update PCB and `update_footprints_from_library` carry net-tie pad groups (minor release)

[#85](https://github.com/Copperpour/Copperpour/issues/85), part A:

- **Now carried by placement:** a library footprint's `(net_tie_pad_groups …)`, by `place_component`, `place_component_array`, `duplicate_component` and `add_mounting_hole` while the board is open in KiCad, and by `update_pcb_from_schematic` when it adds or replaces a part. Before, placement left the groups out and listed "footprint child 'net_tie_pad_groups' is not carried by typed placement" in `not_carried`, so a net tie reached the board as a footprint whose copper shorts its nets.
- **Now refreshed:** `update_footprints_from_library` takes such a footprint, which it refused by name ("footprint child 'net_tie_pad_groups' is not supported by typed library refresh"), and gives the placed footprint the library's groups, as KiCad's Update Footprints from Library does. A footprint whose groups differ from the library's, in their pads or their order, plans the new `changed_domains` value `net_ties`; one placed from an unchanged library plans `noop`. The apply reads the groups back from the board, and a board that does not hold them makes the result `mutation_outcome_uncertain`.
- **Older files:** a library footprint of format 20220815 or older whose keywords start with "net tie" has one group of every pad, as KiCad reads it.
- **KiCad 10.0.0:** its API stores a group's pad numbers joined with a space, which KiCad then reads as one pad, and its readback cannot show that. On 10.0.0, placement leaves the groups out and lists them in `not_carried` (Update PCB in a `not_carried` diagnostic), and the refresh and Update PCB's replacement refuse such a footprint as `unsupported_library_footprint` before writing.
- **Now refused:** a group KiCad's API would not give back as the library writes it refuses the footprint in each of these tools, naming the group, on the closed-board placement path too: a clause holding anything but quoted strings, a group that names no pad or has an empty pad number, a pad number with a backslash or whitespace in it, a group not written as its pad numbers joined with `", "` (such as `"1,2"`), a pad the footprint does not have, or a pad named twice. Before, placement listed the clause in `not_carried` and the refresh refused it by name.
- **Unchanged:** `repair_corrupted_footprints` keeps the board footprint's own groups, as it keeps the rest of its definition, and no longer lists the clause in `not_carried`. An Update PCB update of a part already on the board keeps its groups.

### New schematic wires are written with a stroke (patch release)

`add_wire`, `batch_add_wire`, and the stubs `add_power_symbol`,
`batch_add_power_symbol`, `connect_to_net` and `batch_connect_to_net` draw, wrote
each new wire without `(stroke …)`. KiCad reads such a wire, but tools that expect
every wire to have one, such as KiBot, fail on it
([#899](https://github.com/Copperpour/Copperpour/issues/899)). Each new wire now
gets `(stroke (width 0) (type default))`, the stroke KiCad 10.0.8 gives a new wire
and writes for it. Arguments and responses are unchanged. Wires already in a file
keep what they have: re-save a sheet with KiCad, or run `kicad-cli sch upgrade
--force`, to add the stroke to older stroke-less wires.

### IPC recovery steps and PCB guidance now recommend `open_board` (patch release)

When a live PCB tool fails because no PCB editor is listening at the endpoint
(`no_pcb_editor_at_endpoint`), no PCB documents are open (`no_open_documents`),
a different board is open (`wrong_document`), or the previously bound board is
no longer uniquely open (`stale_document`), `recovery.next_steps` now includes
an `agent` step recommending `open_board` (in the `verification` toolset)
ahead of the manual `user` fallback, instead of `open_project`.
`UnreachableReason::NoListener` also notes `open_board` alongside
`check_kicad_ui` and `launch_kicad_ui`. Error kinds, causes, `retry_safe`, and
non-target recovery branches are unchanged.

The bundled `kicad-pcb` skill and `copperpour` operating/troubleshooting
guidance likewise direct agents to call `open_board` before live PCB work when
the target board is not yet open.

### PCB board, zone, outline, and live-gate refusals carry structured `error.kind` envelopes (minor release)

Refusals from PCB board tools (`set_board_size`, `get_board_extents`,
`get_layer_list`, `add_layer`, `add_mounting_hole`, `add_zone`,
`add_copper_pour`, `import_svg_logo`), zone tools (`list_zones`,
`delete_zone`), `replace_board_outline`, file-only board writers guarded
against live KiCad (`set_board_stackup`, `set_design_rules`,
`set_predefined_sizes`, `copy_routing_pattern`, `place_decoupling_caps`,
`refine_placement_force_directed`, and netclass writers), and live-IPC board
writers (such as `set_component_placements`, `place_component`,
`flip_component`, `set_title_block`, and footprint/graphic writers) now return
structured JSON error bodies (`{"message": ..., "error": {"kind": ...}}`)
instead of plain-text `handler_error` messages (#741).

The existing human-readable refusal text is preserved verbatim in `message`:

- `invalid_argument`: non-canonical `layer_name` in `add_layer`, invalid
  `pad_connection`, missing or under-length `points`, and undeclared `net_name`
  on legacy boards in `add_zone` / `add_copper_pour`, SVGs without fillable
  `<path>` elements in `import_svg_logo`, missing/non-string `board` paths in
  `list_zones` / `delete_zone`, and live preflight argument refusals (missing
  or duplicate references, invalid rotation).
- `file_not_found`: missing board files in `get_board_extents`,
  `get_layer_list`, `add_mounting_hole` (file path), `list_zones`, and
  `delete_zone`.
- `malformed_file`: malformed board S-expressions in `get_board_extents`,
  `get_layer_list`, `add_layer` (missing or unbalanced `(layers)` block), and
  `add_mounting_hole` (file path or malformed resolved `.kicad_mod` library
  footprint).
- `plan_blocked`: non-segment `Edge.Cuts` outlines in `set_board_size`,
  exhausted inner copper layer IDs `1..=30` in `add_layer`, live `Edge.Cuts`
  shapes lacking UUIDs in `replace_board_outline`, and incomplete live
  preflight checks.
- `unsupported_capability`: live preflight refusals for unsupported footprint
  or board item types.
- `conflict`: file-only PCB writers (`set_board_stackup`, `set_design_rules`,
  `set_predefined_sizes`, `copy_routing_pattern`, `place_decoupling_caps`,
  `refine_placement_force_directed`, and netclass writers) refused when KiCad
  currently holds the exact board open, and concurrent revision conflicts in
  `add_mounting_hole`.
- `editor_unavailable`: live-IPC write refusals when KiCad's endpoint has no
  PCB editor open or does not implement `GetOpenDocuments`, with structured
  `recovery` guidance.
- `mutation_outcome_uncertain`: post-commit readback failures, missing
  footprints, or ambiguous references in `add_mounting_hole` (file path).
- `handler_error` with structured `recovery` guidance: live-IPC write
  rejections when KiCad answered with an error status or failed the live write
  (writers keep `handler_error` rather than `editor_unavailable`, matching
  other IPC write paths, because the editor was reachable and the mutation
  outcome is unknown).

Callers inspecting tool error text should read the `message` field of the JSON
error body or branch on `error.kind`.

### PCB component tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `place_component`, `move_component`, `rotate_component`,
`batch_place_components`, `flip_component`, `repair_corrupted_footprints`,
`get_component_pads`, `get_pad_position`, `place_component_array`, `align_components`,
`duplicate_component` (and sibling closed-board callers `place_decoupling_caps`,
`refine_placement_force_directed`, and `repeat_layout`) now return structured
JSON error bodies (`{"message": ..., "error": {"kind": ...}}`) instead of
plain-text `handler_error` messages (#741).

The existing human-readable refusal text is preserved verbatim in `message`
(except IPC-wrapped failures in `place_component_array` and `align_components`,
which now drop the `"IPC array error: "` / `"IPC align error: "` prefix and
route through structured envelopes with recovery guidance where applicable):

- `invalid_argument`: malformed `Library:Footprint` identifiers, missing
  footprints or pads (`get_component_pads`, `get_pad_position`), invalid or
  overflowing array dimensions and reference ranges (`place_component_array`),
  duplicate array target references (`place_component_array`), and invalid
  `references`/`axis` arguments (`align_components`).
- `file_not_found`: unresolved or unreadable library footprint files in
  `place_component`, `place_component_array`, and `duplicate_component`,
  including a source footprint whose saved id names no library
  (`duplicate_component`).
- `malformed_file`: unusable closed-board S-expressions (`ClosedBoardError::Unusable`),
  malformed library footprint files (`place_component`, `place_component_array`,
  `duplicate_component`), failed pre-6.0 `(module …)` upgrades
  (`place_component`), and pads with missing/invalid positions or unreadable
  definitions in saved boards (`get_component_pads`).
- `plan_blocked`: closed-board back-side (`B.Cu`) placement when the footprint
  cannot be mirrored without live KiCad (`place_component`).
- `editor_unavailable`: live-IPC-only refusals when KiCad is unreachable or
  does not hold the requested board (`repair_corrupted_footprints`,
  `place_component_array`, `align_components`).
- `conflict`: live KiCad reporting zero pads for a footprint when the saved
  board file has pads (`get_component_pads`).
- `wrong_document`, `wrong_project`, `ambiguous_open_board`,
  `ipc_outcome_unknown`, `ipc_batch_recovered`, and structured `handler_error`
  with recovery guidance: IPC target, rejection, and uncertain-outcome
  classifications in `place_component_array` and `align_components` via
  `ipc_failure_result`.

Callers inspecting tool error text should read the `message` field of the JSON
error body or branch on `error.kind`.

### Labels on pins no longer join lone passing wires (patch release)

A label on a pin or a no-connect flag does not name a lone passing wire. A label over
multiple wires can still join them. `add_schematic_connection` refuses a route into
the unrelated net before writing if joining it would short the nets.

### Add `plan_schematic_cleanup` (minor release)

Load `sch_readability` and call `plan_schematic_cleanup` with `schematic` and opposite
region corners `x1`, `y1`, `x2`, `y2` in millimetres. The optional `movable` list
defaults to empty. The tool considers branch-free pin-to-pin runs. It may move a
listed symbol along with power symbols and no-connect markers on its pin tips, or
move a listed power symbol onto a short stub. It can remove a listed redundant
power symbol only if the same rail is already driven on the drawn node.
An isolated power lead can also be rerouted without moving its power symbol,
including a `PWR_FLAG`. For a listed power symbol, the stub competes with the reroutes.
The region selects runs wholly inside the box and power contacts inside it. After
each step, the planner selects again with the same box on the in-memory sheet.
A carried power contact that enters the box can get a stub in the same preview.
A checked edit can extend beyond the box; those steps have
`extends_outside_region: true` and report the proposed positions.

The response is a preview of the saved sheet, not unsaved editor state. It returns
the same `revision` token as `list_schematic_texts`. Steps are ordered and include
the wire UUIDs to remove, old and new symbol and no-connect positions, the proposed
route, junction changes, any removed power symbol UUID, and the run length before
and after. `skipped` explains why eligible runs or listed power symbols stayed put.
Replay the steps in order. A later step can replace a wire introduced by an
earlier step, which lists the wire's ID in `wire_uuids_added`.
The preview stops when no further step qualifies. If more cleanup is possible
after 256 steps, it returns `plan_blocked` without a partial plan. Select a smaller
region and try again.

A new pin-to-pin run must be at least 2.54 mm long. Moving a power symbol onto a
stub uses the by-pin `add_power_symbol` rotation rule. If facing away from the
connected symbol would take a quarter turn, cleanup keeps the library direction
when it clears the surrounding drawing and pin corridors. It turns the power
symbol away when the library direction is blocked or would face back across the
connected symbol.

Each step must earn `improved` from `compare_schematic_layout` and pass its
preservation gate. Better score tiers take priority over shorter wire length.

The preview writes nothing and needs no KiCad process. It does not rename nets,
add labels or add sheets. Applying a plan is separate.

### `plan_schematic_split` measures a block's sheet interface (minor release)

Load `sch_readability` to call `plan_schematic_split` directly, or use `call_tool`.
Pass the saved `schematic` path and `symbols`, an array of `{"uuid": "...", "unit": 1}`
selectors for placed parts. Include every placed unit of a selected part. The reply
identifies the saved sheet instance and its file `revision`, excluding unsaved edits.
Unrelated unannotated references such as `R?` do not block a plan, but a selected
reference with multiple placements of the same unit still does.

The report counts each net in the saved sheet's graph once. A sheet pin, hierarchical
label or global name marks a declared exit or scope, not a verified connection through
another sheet. The report lists internal nets, boundary pins and scoped aliases, and
separates signal ports, rails and project-wide labels. A pin's `ordinal` is its
zero-based index in the resolved pin list for that placed unit, so stacked pins
with the same pin number can be distinguished. Confirm every suggested pin name
and direction. Suggested names preserve KiCad's active-low overbar (e.g. `~{SRCLR}`).
Keep existing global scope or stop; do not promote
a local signal to a global label. `recommendation` is `keep` when the block hides no
nets or exposes more signals than it hides. `split` is readability advice only.

`supporting_parts` lists two-terminal passive parts outside the selection that share
drawn wiring with it. `stranded_parts` identifies those without a nearby retained peer
or sheet port on their drawn islands. Distance is measured between pin endpoints.
A shared name alone never makes a part a candidate. Review `boundary_wires`,
`boundary_labels` and `boundary_power_symbols` before splitting. Wires include
the whole crossing island, not just the segments you might cut. Power symbols
on that island are listed separately from block-only power symbols.

The tool refuses reused or ambiguous sheet instances, even when different
placements share one path. It also refuses unresolved geometry or scopes,
buses, and conflicting port names. Pin names and direction use the saved active
alternate. The tool refuses a power name that requires text-variable expansion.
It does not run KiCad, resolve project-wide connectivity, or read the PCB.
No project files are written. Compare the finished design separately if you proceed.

### `kicad_plugin_init` and `--config` refuse invalid startup configuration (patch release)

`kicad_plugin_init` in the embedded `copperpour_plugin` library previously
returned `1` and silently substituted built-in defaults when an explicit
configuration path was empty or invalid UTF-8, when an explicit configuration
file was missing, unreadable, or malformed, or when a selected search-path file
was malformed. It now loads configuration synchronously before creating the
Tokio runtime or starting any transport:

- On failure, `kicad_plugin_init` returns `-1`, writes a structured JSON
  refusal line (`kicad_plugin_init: {...}` with `outcome: "failed"`,
  `started: false`, `defaults_substituted: false`, `origin`, and `error`) to
  `stderr`, records it in `copperpour_plugin::last_startup_refusal()`, leaves
  the plugin uninitialized so a later valid call can succeed, and starts no
  server.
- Passing `NULL` continues to use the default search path and falls back to
  built-in defaults only when no configuration file exists.
- The standalone `copperpour` binary now refuses a trailing `--config` with no
  value or a repeated `--config` flag instead of silently falling back to
  search-path discovery or ignoring the second path.

Callers that previously ignored the `kicad_plugin_init` return code or relied
on silent fallback from a broken configuration path must pass a valid file path
or `NULL` (Part of #741).

### Named-pin power symbols get a wire stub by default (minor release)

`add_power_symbol` with `reference` and `pin_number` now adds a straight 2.54 mm stub and
puts the power symbol at its end. Set `stub_length` to a multiple of 1.27 mm to change
the length, or to `0` to keep the old placement and automatic rotation on the pin tip.
An explicit `rotation` still wins. Coordinate placement with `x` and `y` is unchanged.
Only named pins accept a nonzero `stub_length`.

Without `rotation`, the symbol keeps its library direction where clear and faces away
from the pin's body when it would otherwise collide or point back at the symbol.
Successful by-pin placements report `wire` (or `null` at zero length), `orientation`
and `text_overlaps`. The overlap list includes collisions involving the new power value
or stub, and any neighbouring pin's stub corridor the symbol crosses. An automatic
fallback or a remaining corridor crossing comes with an `orientation_reason`. An empty
`text_overlaps` means no findings among the geometry that could be checked.
`bounds_unresolved` lists symbols whose drawing bounds could not be checked. Missing
drawing bounds do not block a stub when all pin positions are known. A pin already
connected to a net-naming power symbol still returns `already_connected` without writing.

`batch_add_power_symbol` keeps the shape and orientation of accepted bars. Pin tips
must line up exactly for a bar; a nearly aligned row uses separate stubs so none of its
pins are left disconnected. The obstacle check also catches undotted crossings and
directive labels. An unjoined pin gets its own
stub and the same automatic rotation as `add_power_symbol`. Its clearance reports
are in `groups[].symbol.text_overlaps` and `groups[].symbol.bounds_unresolved`.
An optional `rotation` in each `pins` entry applies to its own stub. Joined bars list
pins whose overrides were ignored in `groups[].ignored_rotations`. Look for
`wire_uuids` even when `joined` is false; that still means
the pin does not share a bar. `stub_length` must still be positive for a batch.

A blocked stub returns `plan_blocked` before writing that stub. In a batch, check
`errors` for blocked pins: other pins may have been placed. If no new stub can be
placed, the batch returns an error without writing. Inspect the reported obstacle and
change the layout or stub length before retrying only the blocked pins.
To place a single power symbol on an already-wired tip without adding another wire, use
`stub_length: 0`.

If any symbol on the sheet has no usable pin geometry, no new stub can be checked.
`plan_blocked` names the unresolved symbol. A batch lists each affected pin in `errors`
and writes nothing if all are blocked. Restore the embedded definition or explicitly
use `add_power_symbol` with `stub_length: 0` on a pin that can be resolved.

### Add `preview_block_placement` (minor release)

Load `sch_readability` to preview supporting-part placement around an anchor on one saved
schematic. Select the anchor and movable members by placed UUID and unit, assign bypass
capacitors to a specific anchor supply pin, and identify fixed objects by UUID. Membership
suggestions report the matching and competing pins separately from the proposed edits.

The tool reads one saved revision. It does not write, read unsaved editor state, or run
KiCad. The result gives the saved revision, score comparison, blockers, and any plan.
A missing placed UUID returns `stale_target`; duplicate placed UUIDs return
`ambiguous_target`. A wrong unit or unknown pin returns `invalid_argument` with the
argument path. `blocked` is a successful preview of a valid request that cannot meet
placement or routing constraints.

The preview's `wire_length_mm` is a ranking length and excludes verified mandatory
supply stubs. `comparison.excluded_supply_stubs` reports `baseline` and `candidate`,
each with the excluded `segments` as endpoint pairs and their total `length_mm`.
`compare_schematic_layout` still reports the full drawn length.

A `grouping_adds_wire` plan is a wiring tradeoff, not a cleanup. A `null` plan means no
edits are proposed. Recheck the revision and actual result before accepting changes.

The anchor's symbol pose is fixed. Its visible Reference and Value may be moved when
they interfere with the layout, unless the anchor UUID is explicitly fixed. A note can
move only if selected by UUID. Paired connectors are supported on the left or right only.
A connector must have a drawn path to its paired port; a shared rail name alone does not
establish a drawn path.

Plan poses and field positions are absolute, in millimetres and degrees. Replay field
moves as explicit placements rather than leaving KiCad's field autoplace enabled.
The plan identifies removals by UUID and specifies new wires and junctions by coordinates;
a caller that constructs a new sheet must allocate their UUIDs.

### The KiCad plugin drops manual MCP server controls (minor release)

The Copperpour action opens the settings dialog. Existing settings and the
optional native Specctra bridge continue to work. Claude Code, Codex, and
other clients configured with a stdio launch command start Copperpour
automatically.

If you previously used the plugin to launch an HTTP server, copy the plugin's
`settings.json`, set `"transport": "http"` in the copy so the server stays up with
stdin redirected from the null device, and pass the copy with `--config`. For
example, on macOS or Linux run
`copperpour --config /path/to/http-settings.json </dev/null`. Point your client
at the configured endpoint, which defaults to `http://127.0.0.1:3000/mcp`. Don't
set `"http"` in the plugin's own file if a client launches the installed binary
over stdio: that launch reads the same file and would no longer answer on stdio.

The plugin no longer reads or removes the legacy `server.pid` file or stages
binary and config copies on Windows. Stop any legacy plugin-launched process
still running before starting HTTP on the same address.

### `replace_component` switches sheet-local placements to the requested symbol (patch release)

`replace_component` now removes `lib_name` from each replaced placement. KiCad
uses the requested embedded definition instead of the previous sheet-local
copy. Other placements keep their own aliases. `removed_lib_symbol` can now
name the former sheet-local definition when it had no remaining users.
For sheets already affected by this bug, rerun the replacement on the affected
reference to clear the stale alias.

A selected placement with repeated `lib_id` fields returns `malformed_file`
without changing the sheet. Resave it in KiCad to normalize the fields before
retrying.

### Recheck revision-checked writes before replacement (patch release)

Tools that use the shared revision-checked file writer now compare the target's
bytes again after staging and just before replacement. An intervening save or
deletion detected by that check stops the write. The writer returns a conflict
for changed bytes, a missing file, or a target that becomes non-regular before
replacement. Tools keep their respective conflict response kinds.

A target that is not a regular file at the first check fails before staging
with a message naming the cause, not a conflict. Use the actual file path
rather than a symbolic link to the file; reloading will not fix the path.
Shared dispatch reports `invalid_write_target`. Configuration saves report
`invalid_configuration` and leave the link and its target untouched.
A case-only `rename_footprint` also checks its target before renaming.

A directory sync failure after replacement leaves the outcome uncertain.
Inspect the saved file before retrying. A no-write conflict and an uncertain
outcome after replacement require different recovery.

This does not change the guarantees of other write modes. A writer that ignores
Copperpour's lock can still save between the last check and the rename.

### Rigid moves preserve named nets without local pins (patch release)

`move_region` with `include: "all"` now returns `plan_blocked` before
writing if the move changes a named net, even when no pin on the moved
sheet witnesses the change. For example, moving a global label onto a
different named wire may join pins on other sheets. Move the label and
wire together, or keep their anchors separate if the nets should stay
independent. Arguments and result keys are unchanged.

### Label rotation refuses ambiguous positions (patch release)

`rotate_schematic_label` and `batch_rotate_labels` now return `ambiguous_target`
when several labels of the requested name share the requested position.
Nothing is written, including earlier entries in a batch. Choose the intended
UUID from `error.candidates` and retry with `uuid` instead of `net`, `x` and `y`.

### Copper routing edits report zone-refill guidance (minor release)

Successful `route_trace`, `route_pad_to_pad`, `add_via`, `delete_trace`,
`modify_trace`, and `route_differential_pair` responses add a `zone_refill`
object to the existing JSON body. It contains only a `remedy` string. The
tools neither inspect nor refill zones, so the field does not say whether
the board has zones or whether any fill is stale. Refusals and errors do
not include this field. All existing response fields are unchanged.

If the edited board has copper zones, await the edit and then run `run_drc`
on that board with `refill_zones: true` and `sync_live_board: true`. Or call
`refill_zones` on the live board first and await it, then save the board
before running DRC against the saved file. `refill_zones` does not save
the board itself.

The Specctra plan and apply responses keep their inventory-based
`zone_refill` fields (`required`, `zones`, `remedy`) unchanged.

### Schematic component tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `add_schematic_component`, `edit_schematic_component`,
`get_schematic_component`, `get_schematic_pin_locations`,
`add_component_annotation`, `group_components`, `update_symbols_from_library`,
`replace_component`, and `move_connected` now return structured JSON error
bodies (`{"message": ..., "error": {"kind": ...}}`) instead of plain-text
`handler_error` messages (#741). In `batch_place_components`, out-of-range
`unit` failures now report `"invalid_argument"` in `failures[i].kind` instead
of `"handler_error"`.

The existing human-readable refusal text is preserved verbatim in `message`:

- `invalid_argument`: out-of-range `unit` in `add_schematic_component`,
  `batch_place_components`, and `replace_component`; built-in property names
  passed to `add_component_annotation`; empty `references` in
  `group_components`; `unit` overrides on multi-unit components in
  `replace_component`; and invalid `fields`, `field_placements`, or missing
  multi-unit `unit` arguments in `edit_schematic_component`.
- `stale_target`: missing component references in `get_schematic_component`,
  `get_schematic_pin_locations`, `update_symbols_from_library`, and
  `replace_component`, plus missing target fields or units in
  `edit_schematic_component`.
- `malformed_file`: missing embedded `lib_symbols` definitions or unflattened
  `(extends ...)` stubs in `get_schematic_pin_locations`; malformed or missing
  `lib_id` blocks or inconsistent unit `lib_id`s in `replace_component`; and
  malformed symbol, property, or `(instances ...)` blocks in
  `add_component_annotation` and `edit_schematic_component`.
- `plan_blocked`: replacing a multi-unit component with a symbol that lacks one
  of its placed units in `replace_component`, adding a custom property to
  missing units when existing units mix private and public copies in
  `add_component_annotation` or `edit_schematic_component`, and zero-effect
  field edits in `edit_schematic_component`.
- `unsupported_capability`: calling unimplemented `move_connected`.

Callers inspecting tool error text should read the `message` field of the JSON
error body or branch on `error.kind`.

### Schematic hierarchy tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `add_hierarchical_sheet`, `edit_sheet`, `move_sheet`,
`delete_sheet`, `duplicate_sheet`, `get_sheet_hierarchy`,
`renumber_sheet_pages`, `import_sheet_pins`, `add_sheet_pin`,
`edit_sheet_pin`, `delete_sheet_pin`, and `validate_sheet_pins` now return
structured JSON error bodies (`{"message": ..., "error": {"kind": ...}}`)
instead of plain-text `handler_error` messages (#741).

The existing human-readable refusal text is preserved verbatim in `message`
(and in `error.reason` for `invalid_argument` refusals):

- `invalid_argument`: missing or duplicate sheet/pin names, invalid `pin_type`
  or relative `sheet_file`/`new_file` paths, parent-referencing or cyclic
  sheet placements, and empty field-change requests (`field: "fields"`).
- `file_not_found`: missing root, source, or child `.kicad_sch` files on disk.
- `conflict`: existing target files in `duplicate_sheet`, unreadable or
  over-depth descendant files during hierarchy relinking, and exhausted page
  numbers.
- `malformed_file`: a sheet missing its required `Sheetname` or `Sheetfile`
  property during `edit_sheet`.
- `plan_blocked`: `import_sheet_pins` when an edge cannot fit all pins without
  placing one past a sheet corner.

Callers inspecting tool error text should read the `message` field of the JSON
error body or branch on `error.kind`.

### Net label rename refusals carry structured `error.kind` envelopes (minor release)

`rename_schematic_net_label` refusals that were plain-text `handler_error` messages
now return structured JSON error bodies (`{"message": ..., "error": {"kind": ...}}`)
(#741). The human-readable text is unchanged in `message`.

- `stale_target`: the sheet holds no label the call names. `reason` repeats
  `message`. `target` names what the call asked for:
  - `label <uuid>` for a `uuid` selection;
  - `label '<net>' at (x, y)` for a `net` with `x` and `y`, whether no label has
    the name or none of them stands there;
  - `label '<net>'` for a `scope` selection.
- `malformed_file`:
  - a sheet of the hierarchy has a label or sheet pin with no readable name or
    position. `path` is that sheet and `reason` the defect;
  - the project's `.kicad_pro` could not be read or parsed for its bus aliases.
    `path` is the project file.
- `conflict`: the sheet's saved hierarchy does not place the given schematic,
  although its project's ownership check did. `paths` holds the schematic and
  the root. The ownership check already refuses an unplaced sheet as `conflict`.
- `file_not_found`: the schematic could not be resolved to a canonical path.

Callers matching tool error text should read `message` or branch on `error.kind`.

### Schematic wiring tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `delete_schematic_wire`, `batch_delete_schematic_wire`,
`split_wire_at_point`, `delete_schematic_net_label`, `rotate_schematic_label`,
`batch_rotate_labels`, `move_labels_by_offset`, `delete_no_connect`,
`batch_delete_no_connect`, `batch_add_no_connect` and `connect_to_net` now
return structured JSON error bodies (`{"message": ..., "error": {"kind": ...}}`)
instead of plain-text `handler_error` messages (#741). The human-readable text
is unchanged in `message`, except that `batch_add_no_connect` called without a
`positions` array now says `Argument 'positions' is invalid: missing or not an
array`, as other tools do.

- `stale_target`: the sheet holds no wire, label or no-connect the call names.
  `reason` repeats `message`. `target` names what the call asked for:
  - `wire <uuid>`, `wire (x1, y1)-(x2, y2)` or `wire through (x, y)`;
  - `label <uuid>`, `label '<net>' at (x, y)`, or `label '<net>'` for
    `move_labels_by_offset`, which takes no position;
  - `no_connect at (x, y)`;
  - `uuids` or `positions` when no item of a batch delete was found.
- `plan_blocked` (`operation: "delete_schematic_net_label"`): several labels of
  the name share the position. The tool takes no `uuid`, so remove the
  duplicates in Eeschema.
- `invalid_argument`:
  - `delete_schematic_wire` given neither `uuid` nor all four coordinates.
    `field` is `uuid` when no coordinate is given, else the first missing one.
  - `connect_to_net` given `reference` without `pin_number`, or the reverse.
    `field` names the missing one.
  - `batch_add_no_connect` without a `positions` array.
  - `batch_delete_no_connect` that deleted nothing while an item lacks numeric
    `x` and `y`: `field` is `positions[i]` for the first such item.
- `malformed_file`: `split_wire_at_point` parsed the wire but could not find
  its block in the text.

`split_wire_at_point` now finds a wire by its endpoints when the text search
for its uuid misses: an unquoted uuid, as KiCad wrote before version 8, or a
uuid an earlier item repeats. It used to refuse those wires.

Callers matching tool error text should read `message` or branch on
`error.kind`.

### Add `autoplace_schematic_fields` and opt-in `autoplace_fields` (minor release)

Load `sch_readability`, then call `autoplace_schematic_fields` on a saved `.kicad_sch`.
Pass only `schematic` to preview. Each symbol is identified by UUID, reference and unit.
The response lists old positions, proposed positions and skip reasons for its Reference
and Value fields. Review the proposals individually. To apply, pass the returned
`revision` and the selected fields' `approval` strings as `approvals`. A changed sheet
requires another preview. Only approved positions are written, in one revision-checked
write. Some proposed stacks need both fields to move. If an unapproved field would
obstruct an approved placement, the tool refuses the request without writing.

The preview reports whether a field matches the transformed library default or carries
KiCad's existing `fields_autoplaced` marker. Neither is consent to move a saved field.
A `do_not_autoplace` field is never offered for placement. An approved write clears
the symbol's autoplacement marker; Copperpour adds no marker of its own. The apply
response lists in `withdrawn_offers` any unapproved field of that symbol whose only
evidence was the marker; a new preview reports it as `positioned`.

The tool does not move wires or symbols. An eligible dedicated power lead can get a
`move_power_to_pin` suggestion instead. The proposed stub must also be clear of other
wires. Bus or tap contact on either route, unreadable bus or tap geometry, and new
field collisions block the advice. Unrelated readable buses and taps do not.
This is a drawing check, not an electrical bus membership check. Field
clearance covers wires, net labels, measured Reference and Value text, symbol bodies
and pins. It does not check other drawing objects, including free-text notes, sheet
boxes and pins, bus strokes and taps, or pin names and numbers.

An unreadable or non-quarter-turn saved symbol angle prevents field offers and power
advice on the sheet. The preview reports unmeasurable fields as `cannot_measure`.

`add_schematic_component` and `batch_place_components` (per component) accept
`autoplace_fields: true` to place newly created fields in the same write.
Their `autoplaced_fields` reports show saved positions and why a field moved or stayed.
Fields moved away from their library defaults are reported as `positioned` on later previews.
In a batch, the field readback follows request order. Opt-in single placement
uses the same junction checks as batch placement, so it does not join separate
wires at an undotted tee.
An unmeasurable saved angle leaves new fields at their defaults. The new symbol can
still be placed.
With `rotate_schematic_component`, that option first previews the prospective turn.
Repeat the same turn with its `revision`, `turn` token and `approvals` to write both
together. Pass an empty list to approve only the turn. The preview shows each unit's
old and proposed orientation. The apply response reports saved symbol positions
in `placements` and approved field positions in `approved_field_placements`. The
turn refuses newly introduced collisions
involving measured Reference or Value text, including those caused by carrying
unapproved fields, even if the layout score did not worsen. It also refuses a
new component overlap even when another overlap disappears. The layout and
electrical gate still applies. An unmeasurable saved angle blocks an opt-in turn
before writing.
Both apply paths report a conflict if the saved bytes changed since the preview,
even if they no longer parse as a sheet. An unsafe plan returns `plan_blocked`;
invalid approval IDs or turn tokens still return `invalid_argument`. On an uncertain
turn, inspect the saved sheet before retrying. `observed_before_uncertainty` lists
the turn and marker changes that could be verified.
Without the option, placement and rotation behave as before.
Explicit positioning through
`field_placements` clears the symbol's saved autoplacement marker; changing visibility
alone does not clear it.

### Schematic connectivity uses saved coordinates (minor release)

The shared schematic net graph no longer uses the 0.01 mm tolerance for
drawn labels on horizontal or vertical wires. It checks the wire and label
after rounding to KiCad's saved schematic coordinates (0.0001 mm units),
including KiCad's one-unit allowance for label attachment. For example, a
label at `y = 88.901` does not name a horizontal wire at `y = 88.9`, but a
label at `y = 88.9001` still attaches.
Labels on separate drawn islands can still join those islands by name.

Junctions must land exactly on a horizontal or vertical wire in saved
coordinates.

Wire endpoints, pins, and query points now use 0.1 µm node identity rather
than 1 µm. `trace_from_point` can return `net: null` one saved unit past a
wire end even when it lists the nearby wire. `compare_schematic_layout` can
now block a candidate that leaves a pin just short of a wire endpoint.

`trace_from_point` can still list a nearby label in `labels_here` within the
requested proximity tolerance. That list does not mean the label names the
wire. `get_connected_items` and the other net queries may now omit that label,
its name, or pins and wires formerly attributed to it. Net audits, the built-in
netlist summary, and schematic readability checks use the corrected membership
too. An unnamed net may be reported by its pin-derived name by tools that
already supply one. `check_schematic_wire_runs` uses the electrical net name
without adding a drawn cut at an off-wire label.

Routing, region moves, layout comparisons, label renames, and template wiring
verification use the corrected graph for their electrical checks.
When connection routing chooses a straight wire, it refuses endpoints that would
save as a diagonal. Align the endpoints before retrying. Route guards also refuse to
clear routes on sheets containing an almost horizontal or vertical diagonal wire,
because the saved-coordinate graph cannot verify those joins.
Pin-targeted power placement uses the saved pin tip to check for an existing
rail connection and to place a new symbol or stub.
Review a refusal before retrying: an edit that moves an off-wire label onto a
wire can change the net. To restore an intended connection, snap the label's
anchor onto the wire, save the schematic, and re-run the check. No arguments
or result keys change. Proximity-only checks keep their existing tolerance.

### `get_schematic_layout` can report note bounds (minor release)

Pass `include_notes: true` to get `notes` and `note_count` for the saved sheet. Each entry
identifies a top-level note by UUID and kind. Supported stroke-font notes at 0° and 90°
return estimated ink bounds in millimetres. Blank notes return `no_ink`. Text boxes,
other rotations, and unsupported styles or content (including text variables and
expressions) return `unmeasured` with a reason.
Both `no_ink` and `unmeasured` have `bounds: null`.

Omit `include_notes` or pass `false` to keep the previous response. Other values,
including `null`, are rejected. `bounding_box` still covers symbols and their pins only.
The estimate uses KiCad's default stroke font and plot settings. It does not account
for project-specific font or pen settings. Small rounding differences can accumulate
on long lines. The bounds are not a page-fit verdict.

### Check schematic page fit (minor release)

Load `sch_readability` and call `check_schematic_page_fit` with `schematic`, a path to
one saved `.kicad_sch`. It does not read unsaved editor changes, move items, or
resize the page.

- `drawing_sheet` identifies the built-in or project-configured worksheet. Custom
  worksheet names can be relative to the project or start with `${KIPRJMOD}/`.
  An unresolved setting never falls back to the built-in worksheet.
- `drawing_area` gives the inner frame and title-block rectangles in millimetres.
  For a custom sheet, Copperpour needs the conventional repeated frame and a
  rectangle marked `rect around the title block`. If the area cannot be established,
  `drawing_area_unavailable` explains why. Neither rectangle is used for findings
  unless both can be recognized.
- `findings` gives each conflicting item's UUID, kind, bounds, `frame_overflow_mm`
  by side, and `title_block_intrusion`. The frame is measured at the stroke
  centreline. Wires and buses use centrelines; other items use saved geometry
  and stroke-font bounds. An enclosing box can prove that a curve or symbol
  shape clears the title block. If the box overlaps but the check cannot
  establish whether the ink does, the item is reported as unmeasured.
- `fits` is `false` when any finding exists, `true` only after a complete check
  with no findings, and `null` otherwise. See `coverage_complete`, `measured_count`,
  and `unmeasured` for missing coverage. A partly measured item can appear in
  both `findings` and `unmeasured`. Its reported bounds cover the parts that
  were measured.

This is not a KiCad renderer. It does not resolve intersheet references, wrapped
text boxes, library-symbol graphic text, decorated pins, pin alternates, stacked
pin numbers, local-power icons or DNP overlays. Text estimates do not cover all
project fonts, pen widths, label or overbar ratios, or custom multi-unit
suffixes. Where netclasses have differing wire widths, a junction or bus-entry
stroke may need connectivity information to determine its plotted width.
Custom paper sizes, images and unsupported text styles, variables and glyphs
also prevent a full check. A reused sheet is not rendered separately for each
placement; differing References and units are flagged as unmeasured.

`get_schematic_layout`, `check_schematic_overlaps` and `set_schematic_page` are
unchanged.

### Schematic net names prefer global over local power drivers (patch release)

When a saved net carries both a global and a local power symbol, schematic tools now
report the global power name even if the local name sorts first. A global label still
outranks both power drivers. Arguments, response keys, pin membership and authored
aliases are unchanged. Use the reported name for display, not as an electrical identity.
You can still look up a net by either authored alias.

This affects `get_pin_net_name`, `get_pin_connections`, `get_component_nets`,
`trace_from_point`, `get_connected_items`, `check_schematic_wire_runs`, and the per-pin
names in `export_netlist_summary`. The export's top-level `nets` list and
`list_schematic_nets` still list authored names. `audit_decoupling`, `audit_connections`,
`audit_power_rails`, and `run_design_review` use the corrected name in affected findings.

`compare_schematic_layout` still blocks changes to a local alias and reports which alias
changed. It no longer also reports a primary rename or a change to the retained global
alias when that global power driver remains the winner. Existing routing refusals may
name the conflicting net differently; the rule for what a route may join is unchanged.

Hierarchy reports from `audit_power_rails` and `run_design_review` pool only globally
named rails across sheets. A power pin crossing a wire without a junction does not name
the wire, and a power symbol's selected passive pin alternate is not a power driver.

Where hidden `power_in` pins on ordinary symbols already name nets, they now outrank
local power symbols, matching KiCad's `SCH_PIN::IsGlobalPower`; this affects
`compare_schematic_layout`, `plan_schematic_cleanup`, `preview_block_placement`, and
`check_connector_pin_signals`, plus the per-sheet decoupling checks in
`audit_decoupling` and `run_design_review`.

### Automatic schematic routing prefers the clearer elbow (minor release)

`connect_pins`, `add_schematic_connection`, and `batch_connect_pins` now prefer the
elbow that crosses fewer symbol bodies, then fewer label and field text runs. A tie
still favors horizontal-first. An elbow that would join another net is never used,
and straight routes are unchanged.

The same endpoints can now produce a vertical-first elbow even when horizontal-first
is electrically safe. Read `path` in `connect_pins` and `add_schematic_connection`
results instead of assuming the corner. `batch_connect_pins` still reports counts
and errors; inspect the sheet if you need the drawn paths.

### Automatic schematic routing allows local label baselines (patch release)

`connect_pins`, `add_schematic_connection`, and `batch_connect_pins` no longer
count a wire along a local label's baseline as a text crossing. These tools may
choose a different elbow for the same endpoints. Read the returned `path` on
single connections, or inspect the saved schematic after a batch.

### Schematic symbol writers require quarter turns (minor release)

Use an exact multiple of 90 degrees for `rotation` in `add_schematic_component`,
`batch_place_components`, `rotate_schematic_component`, and `add_power_symbol`
with either selector. Values such as `90.5` and `45` no longer write a symbol.
Equivalent turns such as `-90` and `450` still work. The response reports what was
saved, including the canonical angle and mirror pair for a reflected symbol.
Field text angles are separate and unchanged.

- The `x` + `y` handler for `add_power_symbol` now returns `invalid_argument`
  on `rotation` for non-numeric values it previously ignored on direct calls.
  The MCP schema already refused those values.
- `batch_place_components` lists rejected entries as `invalid_argument` in `failures`
  and can save the valid entries. Correct and retry only the failed entries.
- `batch_add_power_symbol` refuses the call with `invalid_argument` naming
  `pins[i].rotation` if it would use an invalid override to place a symbol. Joined
  bars still list unused overrides in `ignored_rotations`. When stacked pins share
  an individual stub, their overrides must be valid and agree.
- `connect_pins` and `batch_connect_pins` also refuse a route that would join an
  unrelated pin at the position KiCad reads from a legacy saved orientation.
  They still try the other elbow when only one is blocked. If the saved sheet
  contains a symbol angle KiCad cannot load, repair the sheet before routing.
  Verified pin contact on a loadable sheet still returns `already_connected`
  without writing.
- `rotate_schematic_component` and `mirror_schematic_component` return
  `plan_blocked` without writing if a selected unit already has a non-quarter-turn
  angle. Open the sheet in KiCad and correct or resave its orientation before retrying.
  If KiCad cannot open the sheet, restore a loadable copy first.

### Opt-in labels-versus-wires advice and exchange (minor release)

`check_schematic_wire_runs` accepts an optional `label_advice` object. Existing
calls still return the same fields. Pass a positive `label_advice.long_run_mm`;
there is no default for advice. Supply either:

- `region: {"min": [x1, y1], "max": [x2, y2]}` to select runs whose drawing
  touches the rectangle, including runs that pass through it; or
- `wire_uuids: [...]` with the complete set of saved wire UUIDs for one run.
  UUIDs shared by more than one measured run do not select either one.

Coordinates are in millimetres. Optional `blocks` entries pair a `name` with
a `bounds` rectangle in the same format. The advisor doesn't infer blocks from
drawn outlines.

The opt-in `label_advice` response includes the selected runs' geometry, pin and
label endpoints, and crossings of foreign nets and caller-supplied blocks. The
label choice distinguishes reusing an ordinary local label from asking the
caller for a name. Choosing a name for an unnamed net changes its netlist name.
`consider_labels` requires a qualifying length and either a foreign crossing
or a passage through a supplied block. Detours at or above the check's
`detour_mm` threshold (10 mm by default) recommend rerouting first.
The advisor reports run endpoint distance separately. When it suggests labels,
it estimates the spacing using reusable anchors and default stubs without
checking placement clearance. The tool reads the saved schematic; it never
adds a label, renames a net, or writes a file.
Both tools report unreadable schematic paths as `file_not_found`, with the
path. Invalid schematic contents still report `malformed_file`.

Load `sch_readability` to use `exchange_schematic_wires_and_labels`. Omit
`revision` to preview one edit on a standalone sheet. For `direction: "wire_to_labels"`,
pass the exact `wire_uuids` of the run and use `local_name` only if the net is
unnamed. Optional `anchors` supplies the two final label positions in measured
start/end order. Explicit anchors must be exactly representable in KiCad's 0.0001 mm
schematic units. If a chosen stub cannot clear, the edit refuses rather than
moving that anchor. For `direction: "labels_to_wire"`, pass two `label_uuids`;
the first is kept if removing both would split the net or change its name.
To apply, send the same edit with the preview's `revision`. If the preview
reports a `rename`, pass its exact `from` and `to` as `acknowledge_rename`.
Symbolic links and other non-regular schematic targets report
`invalid_write_target` before the tool opens them. After `conflict`, preview again. After `mutation_outcome_uncertain`, re-read
the saved sheet before retrying: the edit may already be on disk.
Unknown selectors and invalid arguments report `invalid_argument`. If the
requested edit can be built but cannot be verified safe, the tool reports
`plan_blocked` with the reasons.
The exchange refuses when variable-expanded labels prevent it from proving
net names. A reverse bridge joins labels on wire ends or bare pin tips. It
cannot add a leg to a junction, a pin with a wire already attached, or an
existing through-run. New stubs and bridges stay outside the bounding
rectangles of buses and bus entries. The exchange refuses when KiCad
rounding leaves pin connectivity unproven.
New stubs and bridges use KiCad's default wire stroke. Retained wires are unchanged.
Electrical label taps use KiCad's saved-coordinate attachment rules; anchor reuse
still requires exact contact.
The forward edit refuses a cut that would strand a junction away from a pin,
or leave a label or wire end dangling. It removes a pin junction only when the
retained wiring no longer needs that dot.

The preview includes before and after measurements from
`compare_schematic_layout`. A better score does not authorize an edit.

The preview revision binds the saved schematic and its project-file input.
Apply rereads both, then replaces only the schematic with the same
revision-checked writer as `apply_schematic_cleanup`. The writer's final recheck
covers only the schematic. A concurrent project edit after the reread can
affect generated names, not the bytes written.

### New tool `set_symbol_graphics`; `get_symbol_info` lists graphics (minor release)

[#867](https://github.com/Copperpour/Copperpour/issues/867). No tool could change
the drawing of an existing library symbol: a body rectangle that had to grow with
its pins could only be redrawn in KiCad's symbol editor, and `get_symbol_info`
did not list a symbol's graphics.

**`get_symbol_info`** answers two new keys:

- `graphics`: each item the symbol draws, unit block by unit block in file order,
  with its `unit`, `body_style`, `index` within them and `item` in
  `create_symbol`'s vocabulary (`rect`, `line`, `poly`, `arc`, `circle`; also
  `bezier`, `text` and `text_box`, which that vocabulary cannot write). Beside the
  item, `private`, `stroke_type` (other than `default`), `stroke_color`,
  `fill_color`, the `fill` of a line or arc, and a `fill` the vocabulary cannot
  write (`color`, `hatch`, `reverse_hatch`, `cross_hatch`; the item's own `fill`
  then reads `none`), only when the file has them. So a listed `rect`, `line`,
  `poly`, `arc` or `circle` can always be written back. A derived symbol lists
  its root's graphics.
- `revision`: the library file's revision.

**`set_symbol_graphics`** (toolset `library_maintenance`) takes `library_path`,
`symbol_name`, `revision`, `unit`, `body_style` and `mode`:

- `append` with `graphics` writes the items after the unit's last shape, and
  writes the unit block when the symbol has none for that unit and body style
  (a unit the symbol has, or 0; body style 1 or one it has).
- `replace` with `index` and one item writes that item in place of the graphic.
- `delete` with `index` removes the graphic.

Items are written in KiCad 10's layout, and every other byte of the file stays as
it was. KiCad's next save may order a unit's items by position.

- **Answer:** `added`, or `previous` and `current`, or `removed`; `graphics`, the
  unit's list after the edit; the new `revision`; `derived_symbols`, the symbols
  that show the change; `warnings` for a point off the 1.27 mm grid (rectangle
  corners, line and polygon points, arc ends, circle centres) and for what a
  replaced graphic had that the new item does not carry.
- **Refused before writing:** a revision the file no longer has
  (`stale_target`), a derived symbol (`invalid_argument` on `symbol_name`, naming
  its root), an index the unit does not have, a unit or body style the symbol
  does not have (for `append`: a unit beyond its units, a body style it lacks),
  an item outside the vocabulary, and arguments the mode does not take.

### `set_symbol_properties` reorders custom fields (minor release)

[#717](https://github.com/Copperpour/Copperpour/issues/717). No tool could move a
field: putting `Manufacturer` before `Manufacturer Number` took three calls of
renames, and only worked when both fields looked alike.

`set_symbol_properties` takes `field_order`, a list of custom field names. The
named fields go first among the custom fields, in that order; the others keep
their order after them. Each field moves whole, with its value, position,
visibility and text effects, as KiCad's Symbol Properties dialog moves fields;
KiCad keeps the order a file gives (fields take ordinals in read order).

- **Same call:** the order applies to the fields as the call leaves them, so a
  field set in `fields` or renamed in `rename_fields` can be named.
- **Answer:** `field_order` gives the custom fields' order before and after.
  An order already in place writes nothing.
- **Refused** as `invalid_argument` on `field_order`, before writing: an empty
  list or not a list, an empty name, a name given twice, a mandatory field
  (KiCad always writes them first), a `ki_*` name (written after the custom
  fields), a name also in `remove_fields`, and a name the symbol does not carry
  after the call's other changes.

### `set_symbol_properties` places library fields (minor release)

[#867](https://github.com/Copperpour/Copperpour/issues/867). No tool could move a
library symbol's field: when a body grew, its Reference and Value overlapped it
until they were moved by hand in KiCad's symbol editor.

`set_symbol_properties` takes `field_placements`, keyed by field name, as
`edit_schematic_component` does for placed symbols. Each entry may set `x`, `y`,
`rotation` and `hide`; an omitted part stays as the file has it.

- **Coordinates** are the symbol's own, as the library file and
  `create_symbol` use them: millimetres from its origin, with y up.
  They are rounded to KiCad's 0.0001 mm. `rotation` is written in
  [0, 360), rounded as KiCad keeps an angle (six significant digits: three
  decimals from 100 degrees, four below), so `33.3333333` is written as
  `33.3333`.
- **Hiding** writes `(hide yes)` before the field's `(effects …)`, as KiCad 10
  writes it. **Showing** takes out every flag that hid the field, the KiCad 6
  to 8 `hide` inside `(effects …)` included.
- **Same call:** fields are named as the call leaves them, so a field set in
  `fields` or renamed in `rename_fields` can be placed (by its new name).
- **Answer:** `field_placements` gives each named field's placement before and
  after. A placement already in place writes nothing.
- **Refused** as `invalid_argument` before writing: an empty object, an entry
  that sets nothing or an unknown key, a non-numeric coordinate, a non-boolean
  `hide`, a `ki_*` name, a name in `remove_fields`, a name `rename_fields`
  renames away, and a name the symbol does not carry after the call's other
  changes.

### `flip_component` and `find_component` refuse a reference several footprints share, and take `kiid` (minor release)

A reference two or more placed footprints carry, such as two `REF**` logos or
mounting holes, no longer flips or finds whichever footprint KiCad lists first.

- `flip_component` and `find_component` take an optional `kiid`, as
  `edit_component` does. Without it, a shared reference is refused with
  `ambiguous_target`; its `candidates` are the footprints' KIIDs, sorted, and
  the message gives each one's position. A `kiid` no footprint carries, or one
  carried under another reference, is refused with `stale_target`. Both are
  refused before anything is written.
- With KiCad closed, `flip_component` reads `kiid` as the footprint's `uuid`
  (or `tstamp`) in the board file and refuses a shared reference the same way;
  that was an `invalid_argument` refusal before, and still is where the
  footprints' UUIDs are missing or repeated.
- `find_component` also returns the footprint's `kiid`.

Pass one of the `candidates` as `kiid`, or give the footprints distinct
references.

### The Specctra custom-rules refusal states its reason (patch release)

`export_specctra_dsn` still refuses a board with a sibling `.kicad_dru`, and
`apply_specctra_ses` and `plan_specctra_ses_import` still refuse a reverse
manifest that records `custom_rules`. Their messages now say why: custom DRC rules
are not carried to the router, so Copperpour cannot vouch for routes against them.
Freerouting routes only to what the DSN carries, whichever exporter wrote it.

The import refusal no longer reads "manifest does not describe the supported
first routing profile"; that message remains for the manifest's other profile
fields. Error kinds, arguments and response keys are unchanged. Callers that
matched the old message text should match the new one (#75). The v0.17.0 note on
native Specctra export order said the export refusal named an SES-import reason;
that reason is superseded by this one.

Import still refuses on the manifest's record, not on the rules file. When a
`.kicad_dru` appears only after export, `apply_specctra_ses` applies the session,
as before; when `drc.project_rules_applied` is `true`, its candidate DRC reports
violations of the project's current rules.

### The Specctra round trip accepts SMD pads on the far side of their footprint (minor release)

`export_specctra_dsn` used to refuse an SMD pad on the outer copper layer
opposite its footprint with `unsupported SMD pad <ref>-<number>: copper
layers are [F.Cu]`. An example is the anchor pad under a bottom-side
connector, which reinforced connector footprints stitch through the board.
Such a pad is now exported:

- **The pad itself:** it goes on `B.Cu` in the footprint's front image.
- **Bottom footprints:** placing the image on the back flips the pad onto
  `F.Cu`, just as it flips the footprint's own pads from `F.Cu` onto `B.Cu`.
- **Front footprints:** a pad on `B.Cu` stays on `B.Cu`.

The padstack in the manifest lists `"layers": ["B.Cu"]`. An SMD pad on an
inner layer, or on more than one copper layer, is still refused. The manifest
schema is unchanged by this.

### `export_specctra_dsn` accepts fill-only rule areas (minor release)

`export_specctra_dsn` no longer refuses a board with a rule area that allows both
tracks and vias, where only `copperpour`, `pads` and/or `footprints` are
`not_allowed` (part of [#81](https://github.com/Copperpour/Copperpour/issues/81)).
Such an area puts no constraint on routing: a router places no copper fill, and
pads and footprints are placement and DRC rules. It is not written to the DSN.
The omission is explicit:

- The schema-5 manifest records it in `rule_areas` with the new `kind`
  `fill_only`, its `layers` and `outline_um`, like the other kinds. The manifest
  schema version does not change. `plan_specctra_ses_import` and
  `apply_specctra_ses` still refuse a manifest whose inventory differs from the
  live board, and accept SES copper across a `fill_only` area.
- The `export_specctra_dsn` response has two new fields: `rule_areas_not_exported`,
  one `{label, layers, reason}` per fill-only area, and `native_keepouts_dropped`.
  `capabilities.rule_areas` still counts every rule area, fill-only ones included.
- With `native_bridge_mode` `prefer` or `require`, KiCad 10.0.8 and older write each
  fill-only area as a full `keepout` per layer (KiCad#25959). Adoption removes
  exactly those keep-outs (same layer and outline) from the native DSN before
  correlation and counts them in `native_keepouts_dropped`. Any other keep-out
  difference is still refused.

Refill and DRC enforce the area after apply: refill keeps copper fills out of it,
and DRC checks the pad and footprint flags. Rule areas with room `placement`
enabled, a net, a cutout or non-straight edge, or off-grid vertices remain
refused.

### The Specctra round trip accepts non-plated holes (minor release)

`export_specctra_dsn` no longer refuses a footprint with a non-plated hole
(`np_thru_hole`), such as the centre and locating-peg holes of a key switch,
a stabilizer's holes, or a stock mounting hole. These used to fail with
`footprint contains an unnumbered pad` or `pad <ref>-<number> has type
'np_thru_hole'`. Each hole is written in its footprint's image as
`(keepout "" (circle signal <diameter> <x> <y>))`: a keep-out on every signal
layer. As in KiCad's own exporter, the diameter is the drill plus twice the
board's minimum hole clearance (`min_hole_clearance` in the project file,
KiCad's 0.25 mm default when the file or key is absent). The router keeps its
own clearance from the circle, so its routes keep the hole clearance KiCad's DRC
checks. A `min_hole_clearance` that is not a non-negative number refuses the
export. A footprint made only of holes,
such as `MountingHole_3.2mm_M3`, now exports as an image with no pins instead
of failing with `footprint '<reference>' has no pads`.

A hole is still refused when it is not a plain round keep-out:
- an oval drill;
- a drill offset or shape offset;
- copper around a non-plated hole (a pad larger than its drill on a copper
  layer).

The reverse manifest moves to schema 6. Each component lists its holes in the
new `holes` array (`{"pad_number", "pad_uuid", "x_nm", "y_nm", "drill_um"}`).
`pad_number` may be empty. The position is the hole's place in the image, in
nanometres with Specctra's Y-up axis. A component without holes omits the
array. `apply_specctra_ses` and `plan_specctra_ses_import` compare that list
with the live board's and refuse the session when a hole was added, removed,
moved or resized since the export. They still read a schema 1 to 5 manifest,
which never records a hole.

### `score_placement`, `get_placement_overview`, `check_clearance`, `get_component_pads`, and `get_pad_position` adopt the shared `board_source` contract and provenance (minor release)

`score_placement`, `get_placement_overview`, `check_clearance`, `get_component_pads`, and `get_pad_position` now resolve their board state through the shared `board_source` seam ([#58](https://github.com/Copperpour/Copperpour/issues/58)):

- **New argument:** Each tool accepts optional `board_source` (`"auto"` default, `"live"`, `"saved"`). `"auto"` prefers the exact board open in KiCad and falls back to the saved `.kicad_pcb` file only when no live board was positively identified and the board was not previously observed live during the current server session; `"live"` requires the exact board open in a reachable KiCad; `"saved"` intentionally inspects the last-saved file without consulting KiCad and discloses that unsaved editor state is excluded.
- **Refusal and staleness policy:** Once the exact board has been identified in KiCad, a failed live query returns `editor_unavailable` with recovery guidance instead of an untyped error or a silent saved-file answer. If a board was observed live earlier in the session and KiCad is later lost or closed, `board_source: "auto"` refuses with `unsafe_file_fallback` rather than reporting the saved file as current; pass `board_source: "saved"` to inspect the saved snapshot explicitly. When reading from disk, `check_clearance` now shares `read_consistent` with `score_placement` and `get_placement_overview` and returns structured `file_not_found` if the board file does not exist.
- **Provenance fields:** Every successful response retains its existing `source` field (`"ipc"` or `"saved_file"` on `score_placement`, `get_placement_overview`, and `check_clearance`; `"ipc"` or `"file"` on `get_component_pads` and `get_pad_position`) and adds `sources` and `source_evidence`:
  - `score_placement`: `sources: { "placement": "ipc" | "saved_board" }`
  - `get_placement_overview`: `sources: { "placement": "ipc" | "saved_board", "net_groups": "project_file" | "argument" | "unavailable", "groups": "derived" }`
  - `check_clearance`: `sources: { "clearance": "ipc" | "saved_board" }`
  - `get_component_pads`: `sources: { "pads": "ipc" | "saved_board" }`
  - `get_pad_position`: `sources: { "pad": "ipc" | "saved_board" }`

### Saved-snapshot provenance disclosure on Stage 4b analysis and rule-inspection tools (minor release)

`audit_manufacturing`, `validate_for_manufacturing`, `estimate_cost`, `check_3d_models`, `run_design_review`, `get_design_rules`, `get_predefined_sizes`, and `list_custom_rules` now report observed `sources` and `source_evidence` fields disclosing their saved-snapshot boundary ([#58](https://github.com/Copperpour/Copperpour/issues/58)):

- **No selector or refusal change:** These tools continue to read saved files on disk (and, where applicable, run `kicad-cli` against the saved `.kicad_pcb`) without consulting KiCad IPC. Existing response fields and error shapes are unchanged.
- **Additive `source_evidence`:** Every successful response adds `source_evidence` with `board_state` (`"saved_board"`, `"project_file"`, `"unavailable"` when `run_design_review` was given an unreadable board and DRC could not run, or `null` when `run_design_review` is called without `board`), `excludes_unsaved_editor_state: true`, `reason` (`"saved_snapshot_only"`, `"saved_snapshot_only_with_editor_lock"`, `"saved_snapshot_only_with_uninspectable_lock"`, `"saved_snapshot_only_after_live_observation"`, or `"no_board_supplied"`), and `detail`.
- **Additive per-domain `sources`:**
  - `audit_manufacturing`: `{ "board": "saved_board" }`
  - `check_3d_models`: `{ "footprints": "saved_board" }`
  - `estimate_cost`: `{ "board": "saved_board", "copper_layers": "saved_board" | "argument" | "unavailable", "cost_estimate": "derived" }`
  - `get_design_rules`: `{ "rules": "project_file" }`
  - `get_predefined_sizes`: `{ "track_widths": "project_file", "via_dimensions": "project_file" }`
  - `list_custom_rules`: `{ "rules": "custom_rules_file" | "unavailable", "user_layers": "saved_board" }`
  - `validate_for_manufacturing`: `{ "board": "saved_board", "drc": "kicad_cli" | "unavailable" }` (included in both the tool response and any `output` report file)
  - `run_design_review`: `{ "schematic": "saved_schematic" }` when `board` is omitted, or `{ "schematic": "saved_schematic", "board": "saved_board" | "unavailable", "drc": "kicad_cli" | "unavailable" }` when `board` is supplied

### Saved-snapshot and mixed-source provenance on Stage 5 CLI, render, and export tools (minor release)

`export_gerber`, `export_pdf`, `export_svg`, `export_3d`, `export_netlist`, `export_position_file`, `export_dxf`, `export_gencad`, `export_ipc2581`, `export_odb`, `get_board_2d_view`, `export_manufacturing_package`, and `generate_jlcpcb_order_link` now report observed `sources` and `source_evidence` fields disclosing their saved-snapshot or mixed-source boundaries ([#58](https://github.com/Copperpour/Copperpour/issues/58)):

- **No selector or refusal change:** CLI export and render tools continue to run `kicad-cli` against saved files on disk without implicit KiCad saves or IPC queries; `export_manufacturing_package` keeps its existing `board_source` and `project_settings_source` fields and `generate_jlcpcb_order_link` keeps its existing `board_source` field alongside the canonical `sources` and `source_evidence` keys.
- **`get_board_2d_view` metadata text block:** `get_board_2d_view` now returns a JSON text content block (`board`, `width`, `height`, `sources`, `source_evidence`) followed by the existing PNG image content block, the form `render_schematic_png` (`inline: true`) and `get_placement_overview` use. Read the image from the second block.
- **Additive per-domain `sources`:**
  - `export_gerber`: `{ "board": "saved_board", "layers": "argument" | "saved_board", "gerbers": "kicad_cli" }` (plus `"drill": "kicad_cli"` when `drill_file` is true)
  - `export_pdf`: `{ "board": "saved_board", "layers": "argument" | "saved_board", "pdf": "kicad_cli" }`
  - `export_svg`: `{ "board": "saved_board", "layers": "argument" | "saved_board", "svg": "kicad_cli" }`
  - `export_3d`: `{ "board": "saved_board", "model_3d": "kicad_cli" }`
  - `export_netlist`: `{ "board": "saved_board", "netlist": "kicad_cli" }` for IPC-D-356, or `{ "schematic": "saved_schematic", "netlist": "kicad_cli" }` for schematic netlist formats
  - `export_position_file`: `{ "board": "saved_board", "positions": "kicad_cli" }`
  - `export_dxf`: `{ "board": "saved_board", "dxf": "kicad_cli" }`
  - `export_gencad`: `{ "board": "saved_board", "gencad": "kicad_cli" }`
  - `export_ipc2581`: `{ "board": "saved_board", "ipc2581": "kicad_cli" }`
  - `export_odb`: `{ "board": "saved_board", "odb": "kicad_cli" }`
  - `get_board_2d_view`: `{ "board": "saved_board", "render": "kicad_cli" }`
  - `export_manufacturing_package`: `{ "board": "ipc" | "saved_board", "project_settings": "project_file" | "unavailable", "gerber_layers": "argument" | "ipc" | "saved_board", "gerbers": "kicad_cli" | "unavailable", "drill": "kicad_cli" | "unavailable" }` (plus `"positions": "derived" | "kicad_cli" | "unavailable"`, `"schematic": "saved_schematic" | "unavailable"`, and `"bom": "kicad_cli" | "unavailable"` when `include_assembly` is true)
  - `generate_jlcpcb_order_link`: `{ "board": "ipc" | "saved_board", "project_settings": "project_file" | "unavailable", "gerbers": "kicad_cli", "drill": "kicad_cli", "drc": "kicad_cli" | "unavailable" }` (plus `"schematic": "saved_schematic"`, `"bom": "kicad_cli"`, `"positions": "derived"` when `include_assembly` is true)

### Per-domain saved-schematic provenance on manufacturing packages and design review (minor release)

`export_manufacturing_package`, `generate_jlcpcb_order_link`, and `run_design_review` now attach an additive `source_evidence.schematic` object whenever they read a saved `.kicad_sch` file ([#58](https://github.com/Copperpour/Copperpour/issues/58)):

- **Shape:** `source_evidence.schematic` carries `schematic_state: "saved_schematic"`, `excludes_unsaved_editor_state: true`, `reason` (`"saved_snapshot_only"`, `"saved_snapshot_only_with_editor_lock"`, or `"saved_snapshot_only_with_uninspectable_lock"`), and `detail`.
- **Manufacturing packages (`export_manufacturing_package`, `generate_jlcpcb_order_link`):** Attached whenever `include_assembly` is true and a `schematic` path was supplied, including on the live JLCPCB IPC snapshot path where the top-level `source_evidence.board_state` is `"ipc"`. `generate_jlcpcb_order_link` carries forward the schematic evidence observed when the package exported the BOM. Omitted for fabrication-only exports or when no `schematic` was supplied.
- **Design review (`run_design_review`):** Attached on both board-supplied and schematic-only calls so a KiCad editor lock on the saved schematic is disclosed alongside the board evidence.
- **Backwards compatibility:** Existing top-level `source_evidence` fields (`board_state`, `excludes_unsaved_editor_state`, `reason`, `detail`), `sources`, and error kinds are unchanged.

### A stale IPC selection no longer implies a board is closed (patch release)

When discovery sees several possible editors, a Ping response does not prove which
one holds the requested board. If the selected listener disappears, Copperpour
checks the other candidates for that board. If a candidate's state remains unknown,
Copperpour refuses the operation rather than using the saved file or an unverified
editor. Close extra editors or restore IPC before retrying.

When several candidate paths stay the same, discovery can reuse a route for 250 ms
even if that editor stops listening. It does not cache the boards open in each
editor. An explicit `ipc_address` or `KICAD_API_SOCKET` still takes precedence.

Without an `open_board` selection, each board call checks multiple candidates in
parallel, even if discovery found a route. This avoids treating one editor's reply
as evidence about the others. A slow or inaccessible sibling can delay the answer
or cause an `ambiguous_open_board` refusal. A selected editor that cannot answer
the board query may also produce that refusal instead of an endpoint-only error.

During multi-candidate recovery, if Copperpour cannot access the selected endpoint,
it reports that transport failure and does not fall back to the saved board. A
Project Manager reply does not override a board lock or an unresolved live-board
observation.

### `update_pcb_from_schematic` treats the footprint of a symbol excluded from the board as one with no symbol (minor release)

A symbol marked **Exclude from board** (`on_board no`) whose footprint was
still on the board made the sync refuse everything as
`on_board_exclusion_conflict`. The sync no longer returns that code. As
KiCad's Update PCB does, it treats that footprint like one whose symbol was
removed, and syncs the rest of the schematic:

- It is kept, counted in `coverage.board_only_preserved` and listed in
  `footprints_without_symbols`.
- With `delete_footprints_without_symbols: true` it is deleted, under the same
  rules as any other footprint without a symbol: never a board-only one, and a
  locked one kept with a `footprint_locked_not_deleted` note.
- Its link to the schematic is left as it is, as for a footprint whose symbol
  was removed.

The excluded symbol claims a footprint by its identity, or by reference only
when the footprint has no identity, as a symbol on the board does.

Each `footprints_without_symbols` entry and each `delete` change has a new
`reason` field: `symbol_removed` or `excluded_from_board`. Callers that
handled `on_board_exclusion_conflict` by deleting the footprint with
`delete_component` can drop that step, or pass
`delete_footprints_without_symbols: true`.

### `update_pcb_from_schematic` names the footprints without a symbol and deletes them on request (minor release)

A board footprint that no schematic symbol matches is still kept and counted in
`coverage.board_only_preserved`. The dry run and the apply now also list those
without the board-only attribute (KiCad's "Not in schematic") under
`footprints_without_symbols`, each with its `reference`, `kiid`,
`footprint_id` and `locked`. Callers that read the response need no change.

The new argument `delete_footprints_without_symbols` (default `false`)
deletes those footprints in the sync's commit, as KiCad's **Delete footprints
with no symbols** does:

- Each deletion is a change with `kind: "delete"` (`kiid`, `reference`,
  `footprint_id`), part of the plan and its revision, and counted in the new
  `coverage.footprints_deleted`. A plan with only deletions is `ready`, not
  `noop`. Deleted footprints are no longer counted in `board_only_preserved`.
- A footprint with the board-only attribute is never deleted.
- A locked footprint is kept and listed, with a `footprint_locked_not_deleted`
  note that refuses nothing.
- A plan with a conflict deletes nothing.
- The apply reads the board back and reports a footprint KiCad did not delete
  as `board_readback_differs`; it is counted in `board_only_preserved.applied`
  rather than `footprints_deleted.applied` and listed in
  `footprints_without_symbols`.

Pass the same value to the dry run and the apply. An apply that sets it
without the dry run having set it is refused as `stale_plan_revision` when the
plan would delete something.

A readback after the commit that cannot finish, of the footprints the sync
sent or of those it deleted, no longer fails the call with a handler error:
the commit stands, so the apply answers `applied` with an
`apply_readback_unchecked` note for each, and the result is an error. Do not
apply the plan again; check the board instead.

### `update_pcb_from_schematic` moves the vias and zones of a net that leaves the schematic (minor release)

An acknowledged routed pad net change (`acknowledged_net_changes`) used to
move only the pads and the tracks KiCad's commit carried with them. Vias and
copper zones that reach the pads only through a zone stayed on the old net,
even when that net was no longer in the schematic.

The plan now moves each via and copper zone whose net no schematic pin
carries, as KiCad's Update PCB does (`updateCopperZoneNets`):

- A zone takes the new net of a pad connected to it before the update. If no
  such pad changes net, it takes the net its old net's pads move to. The pads
  connected to a zone are read from KiCad 10.0.1+; with an older KiCad the
  second rule alone applies and a `zone_pads_not_read` note says so.
- A via takes the net its old net's pads move to.
- Each move is listed in the new `copper_net_changes`
  (`kind`: `via` or `zone`, `kiid`, `name` for a named zone, `from`, `to`),
  counted in `coverage.copper_net_changes`, and part of the plan revision. The
  apply sends the moves in the sync's commit, reads the board back, and
  reports one KiCad left elsewhere as `board_readback_differs` with its
  `kiid`, not counted in `coverage.copper_net_changes.applied`. A readback
  that cannot finish is an `apply_readback_unchecked` note on the `applied`
  response, which is then an error.
- A via or zone on such a net that no planned pad leads off stays, with a
  `via_net_not_in_schematic` or `zone_net_not_in_schematic` note naming it
  (`kiid`). These notes refuse nothing and can appear on any plan. An item
  on no net is left alone without a note.

No second acknowledgement is needed: the moves follow from the acknowledged
pad changes, and the dry run shows them. Per-net `routed_copper` counts are
unchanged; with the vias and zones following their net, a complete move
shows in them again. Diagnostics gain an optional `kiid`, present only on the
notes above.

### `update_pcb_from_schematic` matches every unit of a multi-unit symbol and syncs keyed footprints (minor release)

Three cases that made the dry run a `conflict` with `changes_count: 0`, so that
nothing else was synced, are handled as KiCad's Update PCB handles them:

- **A footprint linked to a unit other than the first.** A multi-unit symbol has
  one UUID per placed unit, and KiCad links a footprint to any of them. Only the
  first was read, so the footprint looked like another symbol's
  (`reference_identity_conflict`). It is matched now, and keeps its link. Two
  footprints linked to two units of one symbol are a `duplicate_board_identity`
  conflict that names both.
- **A pin KiCad left unconnected, on a footprint that has no pad for it**, such as
  a keyed header whose pin at the key has a no-connect flag. Such a pin is alone on
  KiCad's `unconnected-…` net, or has a no-connect pin type, and connects nothing.
  It no longer counts as a missing pad (`footprint_pad_missing`), for a footprint
  on the board, an added one or a replacement, and the change's `pad_nets` name
  only the pads the footprint has.
- **A footprint on the board without a pad a connected pin needs.** It is skipped
  and listed in `skipped_footprints` with its `footprint_pad_missing` diagnostic,
  as an added part that lacks a pad already was, and every other part is synced.
  With nothing else to apply, the dry run is still a conflict with that
  diagnostic.

Callers that relinked such footprints in KiCad, or synced with KiCad's Update PCB
(F8) instead, can sync with the tool. A caller that read a `footprint_pad_missing`
diagnostic for a footprint on the board finds it under `skipped_footprints` now.

### `update_pcb_from_schematic` sets each footprint's symbol-unit mapping (patch release)

The sync now gives each footprint it adds or updates its symbol's unit
mapping, the `(units …)` block that records which pins belong to each unit,
from the exported netlist, as KiCad's Update PCB does
([#682](https://github.com/Copperpour/Copperpour/issues/682)). KiCad's API
carries the mapping from 10.0.8.

- A footprint whose mapping is missing or differs from the netlist's is
  planned as an update. Footprints an earlier sync placed have none, so the
  next sync of such a board plans an update for each of them.
- Each planned `add` and `update` change has a `symbol_units` list, one
  `{name, pin_numbers}` per unit in the netlist's order.
- A footprint that owns groups, reference points or variants and differs only
  in its mapping is left out with a `footprint_sheet_not_updated` note, as one
  that differs only in its sheet is.

On KiCad before 10.0.8 the sync is as before: it neither compares nor sets the
mapping, `symbol_units` is empty, and each footprint it adds or updates gets a
`symbol_units_not_carried` note in `diagnostics`, which refuses nothing.
KiCad's Update PCB from Schematic sets the mapping there.

### `transform_pcb_items` moves or turns board items and groups together (minor release)

Load `pcb_copper` for the new live-only `transform_pcb_items` tool. Give
`references` (footprints) and/or `uuids`, each entry nonempty and given once,
and either `offset: {x, y}` in millimetres or `rotation` in degrees
(counterclockwise as KiCad shows it) with `origin: {x, y}`.

It moves footprints, vias, straight and arc tracks, board texts, text boxes,
graphics, zones and rule areas as one rigid block, as KiCad's own move or turn
would. A group's UUID stands for every member, through the groups inside it;
groups need KiCad 10.0.7 or newer, which sends a group's lock. A footprint's
own pad or field given with its footprint moves with it. Nothing is stretched
or rerouted.

Refused before anything is written, every reason in one `plan_blocked`:
dimensions, barcodes, reference images, tables and other types, by name; a
footprint's child given without its footprint; a group moved only in part, a
locked group, and a group holding nothing or an item that is not moved; a
teardrop zone, which KiCad rebuilds; a tuning pattern and its tracks; a
graphic's hatch fill and a zone's hatch smoothing, which KiCad's API would
drop; a text box or rounded rectangle, or a footprint holding one, turned by
an angle that is not a multiple of 90°; missing, ambiguous, duplicate and
locked targets; a destination outside KiCad's coordinate range.

`dry_run` defaults to `true` and returns `footprints`, `vias`, `tracks`,
`arcs`, `texts`, `text_boxes`, `graphics`, `zones` and `groups`, each with its
count; `boundary_connections`, the unselected copper and pads the move leaves
behind on the same net (`boundary_connection_count` counts all, at most 100
rows); and `copper_check`, which refuses a pad landing on another net's via,
track or arc, whichever moved. Apply with `dry_run: false` and the dry run's
`plan_revision` as `expected_plan_revision`.

Apply uses one KiCad commit and undo step. Every target and touched group is
read back whole; the nets of tracks, vias and arcs are compared across the
board, and a net KiCad changed is put back by a second commit, reported as
`plan_blocked`; the board text is compared with the plan's. Anything else
unconfirmed is `mutation_outcome_uncertain` with `uuids` to inspect. Responses
carry the shared `outcome` metadata.

No board is saved, no zone refilled and no DRC run; a zone's fill is carried
as it was and is stale until refilled. Footprint children turned by an odd
multiple of 45° can land 1 nm from where earlier releases of the placement
tools put them, now where KiCad puts them. On KiCad before 10.0.8 a live
footprint update can drop the footprint's
[unit metadata](TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit).

### Unexpected tool arguments include schema hints (patch release)

A schema refusal for an unexpected property can append a suggested field name
or list the fields declared at that point in the input schema. This applies to
direct calls and calls through `call_tool`. The structured error retains
`error.kind: invalid_argument` and identifies the rejected property in
`error.field`. Use those fields for programmatic handling and display
`error.reason` or `message` as diagnostic text.

For `create_footprint`, provide the destination in `output` and the footprint
name in `name`. For `delete_schematic_net_label`, provide the label name in
`net` and its position in `x` and `y`. For `add_component_annotation`, provide
one custom property as `key` and `value`.

### `update_pcb_from_schematic` resolves excluded-symbol instances from this hierarchy (patch release)

When a symbol marked Exclude from board (`on_board no`) has `(instances)` entries for
another project ahead of — or instead of — this project, `update_pcb_from_schematic` now
resolves the symbol's path and reference from this schematic hierarchy rather than every
`(project …)` block in `(instances)`. Footprints linked to those symbols are now labelled
with `reason: "excluded_from_board"` instead of `"symbol_removed"`, and
`coverage.skipped_by_flag` no longer double-counts foreign-project instance records. No
caller changes are required.

### `update_symbols_from_library` embeds a definition the sheet lacks (minor release)

A placed symbol repointed at another library symbol has no copy of the new
definition in `lib_symbols`, and `update_symbols_from_library` refused it with
"has no embedded definition to update"
([#46](https://github.com/Copperpour/Copperpour/issues/46)). It now embeds the
library's definition and lists the lib_id in a new `added` array, with
`added_count`. `dry_run` reports it without writing. Arguments are unchanged.

These cases are still listed in `errors`, and nothing is embedded for them:

- a lib_id that no library resolves. The error includes the lookup message and
  suggestions `add_schematic_component` gives;
- a library symbol that lacks a unit placed on the sheet by any part drawn
  from it, selected or not, as `replace_component` refuses;
- a lib_id the selected parts draw only from sheet-local copies named by
  `(lib_name …)`, which this tool does not refresh. Its error text changed.

The pin-move check compares an embedded copy with the library, so it does not
apply to an added definition. KiCad draws a symbol whose definition is missing
without pins, so embedding one orphans nothing, but its pins may land on wires
drawn for the previous symbol. A response with a non-empty `added` carries a
`hint` to check those connections, for example with ERC.

The step that embeds a definition, shared with `replace_component`, found
`lib_symbols` by its text, so a title or property quoting "(lib_symbols" before
the section received the definition instead. It now finds the section itself,
and reports a definition as embedded only when the sheet holds it, leaving the
sheet unchanged otherwise. `update_symbols_from_library` lists a symbol it
resolves but cannot place in `errors` as such.

### Verification tool refusals carry structured `error.kind` envelopes (minor release)

Refusals from `set_predefined_sizes`, `get_predefined_sizes`, `launch_kicad_ui`,
`open_board`, `copy_routing_pattern` and `check_clearance` now return structured
JSON error bodies (`{"message": ..., "error": {"kind": ...}}`) instead of
plain-text `handler_error` messages (#741). Every refusal keeps its
human-readable text verbatim in `message`.

- `file_not_found`: `set_predefined_sizes` and `get_predefined_sizes` when the
  sibling `.kicad_pro` does not exist. `path` and `absolute_path` name the
  missing project file.
- `invalid_argument`:
  - `set_predefined_sizes` when neither `track_widths` nor `via_dimensions` is
    given (`field: "track_widths"`), when either list is not an array, when an
    entry has the wrong type or is non-positive/non-finite (`track_widths[i]`,
    `via_dimensions[i]`, `via_dimensions[i].diameter`,
    `via_dimensions[i].drill`), or when a via's diameter is not greater than
    its drill (`via_dimensions[i]`).
  - `check_clearance` when `mode` is neither `"anchor"` nor `"courtyard"`
    (`field: "mode"`).
- `editor_unavailable`:
  - `launch_kicad_ui` (`editor: "kicad"`) when spawning KiCad fails or the
    launched process exits during startup or IPC polling.
  - `open_board` (`editor: "pcb"`) when spawning KiCad's PCB editor fails or
    the launched editor exits before reporting the board.
- `malformed_file`: `copy_routing_pattern` when the board has an unbalanced or
  unparseable S-expression, or a top-level segment, arc or via lacks a UUID or
  readable defining coordinates. `path` names the board file and `reason`
  describes the structural defect.

Callers matching tool error text should read `message` or branch on
`error.kind`.

### Windows IPC discovery includes `api-<pid>.sock` pipes and case-insensitive `open_board` path matching (minor release)

Windows IPC endpoint detection (`detect_ipc_endpoint` / `candidate_endpoints`)
now enumerates sibling `api-<pid>.sock` named pipes in `\\.\pipe` alongside
the default `api.sock`, matching Linux and macOS behavior. If two answering PCB
editors bind separate pipes on Windows, detection now reports ambiguity rather
than silently picking `api.sock`.

In `open_board` on Windows:

- A configured `ipc_address` matching KiCad's default socket path is recognized
  case-insensitively and across `/` and `\` separator spellings instead of
  refusing with `editor_unavailable`.
- When `open_board` times out while another responsive endpoint (`api.sock`,
  such as the KiCad Project Manager) answers without the requested board, the
  `note` explains that KiCad 10 on Windows does not bind a fallback
  `api-<pid>.sock` pipe beside `api.sock` and advises opening the board from
  the running Project Manager or closing the other KiCad instance and retrying.

## v0.17.0

### New `search_3d_models` and `check_3d_models` tools (minor release)

No existing tool names, arguments, or responses change. Two read-only tools
complete discovery and pre-export checks around 3D models:

- `search_3d_models` (`library` toolset) searches KiCad's bundled `3dmodels`
  directories and/or `<project_dir>/3dmodels` for `.step`, `.stp`, `.stpz`, `.stp.gz`, `.step.gz`,
  `.igs`, `.iges`, `.wrl`, `.wrz`, `.x3d`, `.idf`, and `.emn` files, returning `${KICAD*_3DMODEL_DIR}/...` or
  `${KIPRJMOD}/3dmodels/...` paths usable with `set_footprint_models` and
  `set_placed_footprint_models`.
- `check_3d_models` (`pcb_export` toolset) audits a `.kicad_pcb` file on disk
  for placed footprints with missing `(model ...)` entries or unresolvable model
  files before running `export_3d`, skipping `dnp` and `board_only` footprints
  unless `include_dnp` or `include_board_only` is set.

The audit reads the saved board, including hidden models; unsaved editor changes
are not included. Embedded `kicad-embed://` models resolve against footprint or
board `embedded_files` entries. Search follows KiCad's OCE, VRML and IDF plugin
formats; OBJ files are not loadable by KiCad and are excluded. Search returns an
absolute path whenever a variable path cannot resolve back to the discovered file.

### `add_board_text` adds `thickness`, `mirror`, `bold`, and `italic`, and aligns file/IPC default thickness (minor release)

`add_board_text` now accepts optional `thickness` (mm, positive, default `round6(size * 0.15)`), `mirror` (boolean, default `false`), `bold` (boolean, default `false`), and `italic` (boolean, default `false`), and returns all four resolved fields in both `source: "ipc"` and `source: "file"` responses.

When `thickness` is omitted, the file fallback now writes `round6(size * 0.15)` instead of hardcoded `0.15`, matching the IPC path at all font sizes. Non-positive or non-numeric `size` and `thickness` values and non-boolean style flags are refused with `invalid_argument` before touching IPC or disk. Pass an explicit `thickness: 0.15` if you relied on the old fixed 0.15 mm stroke at non-unit sizes on the file path.

### `add_rule_area` adds live KiCad rule areas in the `pcb_rule_areas` toolset (minor release)

The new `pcb_rule_areas` toolset provides `add_rule_area` for creating netless KiCad rule areas (keep-out zones) on one or more enabled copper layers of a live board open in KiCad (`ZT_RULE_AREA`, `RuleAreaSettings`).

- Accepts `layers` (specific enabled copper layers or `"*.Cu"`), either `points` or `rect` geometry in millimetres, optional `name`, and KiCad's five keepout flags (`keepout_tracks`, `keepout_vias`, `keepout_pads` defaulting to `true`; `keepout_copper_pours`, `keepout_footprints` defaulting to `false`).
- Requires a live KiCad PCB Editor holding the exact requested board (no closed-board file fallback in this increment); validates enabled layers before opening a commit, verifies post-commit readback by KIID, refills copper zones afterward (reporting an `applied_but_not_refilled` partial outcome if refill fails), and uses the shared `outcome` envelope.
- Creating a rule area does not run autorouting. The [Specctra rule-area profile](#the-specctra-round-trip-keeps-rule-areas-as-keep-outs-minor-release), added by [#81](https://github.com/Copperpour/Copperpour/issues/81), supports straight routing keep-outs with whole-micrometre vertices and lists the forms still refused by export.

### `add_schematic_net_label` refuses a label shape KiCad cannot load or draw (patch release)

`shape` is now one of `input`, `output`, `bidirectional`, `tri_state` and
`passive`, the shapes the sheet-pin tools take. Any other value is refused as
`invalid_argument` on `shape`, through the schema and in the handler, and
nothing is written. On a global or hierarchical label it used to be written as
given: KiCad 10 then could not load the sheet, and a parent sheet's netlist left
its parts out, or, for `dot` or `round` on a hierarchical label, kicad-cli
crashed plotting it. On a `net_label` it was ignored; it is refused
there too.

Omitted, `shape` is still `input`, and a `net_label` given one of the five
still writes none, so a call that sends the schema's default with a plain label
is unchanged. Issue: [#479](https://github.com/Copperpour/Copperpour/issues/479).

### `add_via` validates drill and pad geometry before IPC (patch release)

`drill` and `pad_size` must be numbers that round to positive nanometre sizes,
with `drill` strictly smaller than `pad_size` after rounding. Invalid sizes and
malformed present values (including null) now return `invalid_argument` naming
the field before any IPC call. Previously these could reach KiCad or silently
select defaults. Omit the fields to keep the 0.4 mm drill and 0.8 mm pad defaults;
otherwise supply valid geometry. Board design rules may require larger sizes
or annular rings; this check does not replace DRC.

### `apply_copper` makes blind, buried and micro vias (minor release)

Each item of `vias` takes three optional keys, named as `query_vias` reports
them ([#423](https://github.com/Copperpour/Copperpour/issues/423)): `via_type`,
one of `through` (the default), `blind`, `buried` or `micro`, and `start_layer`
and `end_layer`, the copper layers the drill spans, in either order: both, or
neither for a through via. KiCad tells a blind via from a buried one by its
span, and keeps a through via on F.Cu to B.Cu, so the span must be the type's:
`blind` has exactly one end on F.Cu or B.Cu, `buried` neither, and `through`
spans F.Cu to B.Cu; `micro` may join any two layers. A span that is not its
type's, a layer the board does not have, a missing end, or one layer at both
ends is refused as `invalid_argument` on that item's field before anything is
sent.

Each via in the dry run's plan and in the applied read-back carries `via_type`,
`start_layer` and `end_layer`, the end nearer F.Cu first; the read-back takes
them from KiCad. These keys were refused before as additional properties. Calls
that leave them out make the through vias they made before, though a
`plan_revision` that a dry run returned before this change no longer matches.

### `apply_specctra_ses` checks the candidate under the project's rules (minor release)

The candidate DRC of `apply_specctra_ses` now applies the source board's
project: the netclasses of its `.kicad_pro`, the custom rules of its
`.kicad_dru`, and its schematic for the parity check. Before, kicad-cli read
the project from files named like the candidate, which a new candidate never
has, so the candidate was checked against KiCad's defaults and `drc.clean` could
be `true` on a board whose project DRC fails (#312).

kicad-cli runs on a temporary view of the project directory (symbolic links)
in which the board under the source board's name is the candidate; nothing in
the project is written. `drc` adds `project_rules_applied`: `true` when the
project's rules applied, `false` only without symbolic links (some Windows
setups), where the candidate is checked on its own as before.

Callers may see violations, unconnected items or schematic parity differences
that the previous candidate DRC did not report. They are the ones `run_drc` on
the source project reports for the same board.

### `apply_specctra_ses` reports DRC `errors`, `warnings`, and `findings` separately (minor release)

`apply_specctra_ses` previously set `drc.clean` to `false` whenever `drc.violations` was non-zero, even if the only finding was a warning (such as `via_dangling`), and omitted the findings list.

`drc` now separates errors from warnings and lists the findings (in the same `rule`, `severity`, `description`, `pos`, `items` shape as `run_drc`), ordered with errors before warnings and bounded to 50 entries:

- `drc.errors`: count of `error`-severity findings across `violations`, `unconnected_items`, and `schematic_parity`.
- `drc.warnings`: count of `warning`-severity findings across those categories.
- `drc.clean`: `true` when `drc.errors == 0`, `unconnected_items == 0`, and `schematic_parity_violations == 0` (warnings alone no longer mark `clean` as `false`).
- `drc.findings`, `drc.shown`, `drc.truncated`: bounded list of findings and truncation metadata.
- `drc.violations` remains the total count of entries in KiCad's `violations` array for backwards compatibility.

Callers gating on `drc.clean` will now see `true` when an import has only warnings; callers that want to inspect or fail on warnings should check `drc.warnings` and `drc.findings`.

### `apply_specctra_ses` takes `skip_creepage` (minor release)

`apply_specctra_ses` accepts the optional boolean `skip_creepage` that
`run_drc` already takes (default `false`). The candidate DRC now reads the
source project's custom rules (#312), creepage constraints included, and
KiCad checks creepage single-threaded over every net pair: on a large board
that one DRC can take minutes to hours. When `true`, the candidate is checked
against the project's `.kicad_dru` without its `creepage` constraints; every
other rule, the netclasses and the schematic parity check still apply, and the
project directory is never written.

`drc` adds `creepage_skipped`, `true` only when constraints were actually left
out: `false` when `skip_creepage` is off, when the project has no creepage
constraint, and without symbolic links (some Windows setups), where the
candidate is checked on its own. A non-boolean `skip_creepage` is refused as
`invalid_argument` before KiCad is asked. Calls that leave `skip_creepage` out
are unchanged; run the full DRC before manufacturing.

### `apply_template` executes its connection map (minor release)

`apply_template` previously only placed components despite promising wiring. It now
connects resolvable map entries using short wires and local net labels, with the
same collision checks as `batch_connect_to_net`. Component spacing allows room
below tall symbols; the response reports the resulting positions.

Inspect `connections_made` (verified against saved connectivity),
`connections_unresolved` (entries or pins that could not be wired), and
`unconnected_pins` (placed pins not wired by this call). An unresolved entry does
not prevent independent entries from being connected. `joined_existing_nets`
names verified joins to nets present before placement, including generated
internal names. Applied explicit mappings acknowledge their destination names.
Shared-pin chains are normalized into one net; a connected explicit name takes
precedence over generated names. Generated names use the actual reference and
pin number, so distinct pins with the same library name stay separate. Malformed
`net_mappings` and blank destination names now produce `invalid_argument` before
placement instead of silently using the original net.

`connections_to_wire` remains as a deprecated copy of the mapped connection guide
for compatibility; it is **not** a list of outstanding work. Use the new result
fields before deciding what still needs wiring. Pins absent from a connection
map remain unconnected; this tool does not infer missing circuitry or add
no-connect flags.

Placement and each net are separate revision-checked writes. A failure after
placement reports `mutation_outcome_uncertain` with placed references and any nets
already written. Inspect the saved sheet and finish remaining connections; do
not reapply the template, which would place another copy.

### `audit_decoupling` picks supply pins by electrical type (patch release)

`audit_decoupling`, and with it `run_design_review`, chose the pins to audit
by name alone. It now audits every `power_in` pin, whatever its name
(`IOVDD`, `VREG_IN`), and applies the name list only to pins typed
`unspecified` or `passive`. A pin of any other type is not audited even when
its name matches, so a bidirectional `3V3_EN` and a `power_out` `3V3` are no
longer reported. Nor is a pin under a no-connect flag, a ground pin (its name
or a name of its net is a ground name as KiCad's ERC reads one: containing
`GND`, or `EARTH`, `EARTH_…`, `VSS` or `VSSA`), or a power symbol's pin. A
hidden `power_in` pin is on the net its name names, as KiCad nets it, so a
capacitor on that rail decouples it. `total_power_pins` and `pass_count` count
the pins audited. Issue: [#120](https://github.com/Copperpour/Copperpour/issues/120).

### Unmodified Claude/Codex guidance auto-updates on upgrade and drift notices use a runnable `init` path (patch release)

`copperpour init` now writes a sibling manifest
(`~/.copperpour/.installed-manifest-claude.json` or
`~/.copperpour/.installed-manifest-codex.json`) recording the SHA-256 digests of
installed skills, references, and agents plus managed Claude hook entries
([#731](https://github.com/Copperpour/Copperpour/issues/731)).

When an upgraded MCP server scans an `out_of_sync` Claude or Codex install whose
manifest version matches `.installed-<client>`:

- Unmodified files and managed sole-handler hook entries matching the recorded
  manifest (and newly bundled files) are updated atomically in place. If all
  items become `current`, `.installed-<client>`, `.installed-manifest-<client>.json`,
  and `.guidance-checked-<client>` advance without emitting `guidance_notice`.
- User-modified files, user-deleted files, user-edited or shared hook entries,
  symlinks, and legacy installs without a matching manifest are left untouched.
  Remaining drift emits `guidance_notice` naming any locally modified files
  (`(locally modified: ...)`).
- Drift notices now include the serving executable's runnable path (quoted when
  needed) instead of bare `copperpour init` whenever bare `copperpour` on `PATH`
  does not resolve to the serving binary (e.g. KiCad PCM plugin installs).
- `copperpour init` skips rewriting unchanged files and reports updated vs.
  unchanged skills, agents, and hooks in its progress output and final summary.

### `batch_add_schematic_net_label` adds several labels in one write (minor release)

The new `sch_batch` tool takes `labels`, each entry with the arguments
`add_schematic_net_label` takes: `net`, `x`, `y`, `rotation`, `label_type`
and `shape`. A sheet's interface of hierarchical labels is one call instead of
one per signal:

```json
{
  "schematic": "interface.kicad_sch",
  "labels": [
    {"net": "SDA", "x": 96.52, "y": 99.06, "rotation": 180,
     "label_type": "hierarchical_label", "shape": "bidirectional"},
    {"net": "SCL", "x": 96.52, "y": 101.6, "rotation": 180,
     "label_type": "hierarchical_label", "shape": "input"}
  ]
}
```

`shape` is one of `input`, `output`, `bidirectional`, `tri_state` and
`passive`, the shapes `add_sheet_pin` takes, and defaults to `input` on a
global or hierarchical label; a `net_label` given one is refused. Every entry
is checked before the file is read, so a malformed one refuses the whole call
with `invalid_argument` naming it (`labels[1].x`) and nothing is written.

The labels are written in one revision-checked write. A save made after the
read, or KiCad's lock on the sheet or on its project's root, refuses the call as
`conflict` with nothing written. `added` is read back from the written file: per
label its `net`, `label_type`, `shape` (`null` on a `net_label`), `x`, `y`,
`rotation` and `uuid`, in request order, with `added_count`. A write that fails
after it may have replaced the file, a file that cannot be read back, or one that
does not hold exactly the requested labels beside the ones it had returns
`mutation_outcome_uncertain`; reload and inspect it before retrying.

### `batch_add_power_symbol` dots the corner a two-pin group's symbol sits on (patch release)

A group whose pins end on two points puts its power symbol on the first stub's
end, a corner of the bar, where the stub, the bar and the power pin meet. That
corner now gets a junction dot, as eeschema draws one at three or more exits,
and it is listed in `junctions_added`. KiCad joined the pins there without the
dot, so no net changes. Groups of one point, or of three or more, are
unchanged. Issue: [#376](https://github.com/Copperpour/Copperpour/issues/376).

### `batch_rotate_labels` counts only the labels it rotates (patch release)

A `labels` item missing `rotation`, or naming a label that is not at its
`x` and `y`, used to be counted in `rotated` and left as it was
([#724](https://github.com/Copperpour/Copperpour/issues/724)). An item missing
`net`, `x`, `y` or `rotation` is now refused as `invalid_argument` naming it,
such as `labels[1].rotation`, as `batch_add_junction` refuses a position
missing a coordinate. A label that is not there refuses the call naming the
item, and two items naming the same label are refused as `invalid_argument`.
In every case nothing is written: the batch is now one read and one write, as
its description says. A call whose labels are all found, each named once,
behaves as before.

### Batch schematic edits support field text placement and unit selection (minor release)

Each `batch_edit_schematic_components.edits[]` entry now accepts
`field_placements` and `unit`, with the same schema, placement parser, and writer
as `edit_schematic_component`. This moves field text without moving symbol bodies
or changing field values. For example:

```json
{
  "schematic": "amplifier.kicad_sch",
  "edits": [
    {"reference": "R1", "field_placements": {"Value": {"x": 12.5, "y": 34.5, "rotation": 90}}},
    {"reference": "U1", "unit": 2, "field_placements": {"Value": {"hide": true}}}
  ]
}
```

Coordinates are absolute schematic millimetres, not offsets from the symbol.
Omitted placement attributes retain their existing values. A position (`x` or
`y`) on a part with several placed units requires a positive `unit` selector.
Rotation and visibility changes without `unit` apply to every placed unit.
A supplied unit selects field text only: values, footprints, custom fields, and
DNP remain whole-component edits. A DNP edit with `unit` but no nonempty
`field_placements` is refused for that entry, as in the single-component tool.

Successful placement entries add `unit_count` and `units` from the saved-file
readback. Each unit includes `field_placements`, keyed by field name with
`x`, `y`, `rotation`, and `hide`, plus its UUID and other existing component
readback data. `units` includes every placed unit, even when only one was edited.
Existing batch response fields, including the per-field `fields` array and
`updated_count` (successful edit entries), keep their meanings. Multiple entries
can place text on different units of the same component; their readbacks show the
final saved state, including values or DNP set by later entries.
`updated_unit_copies` and `created_unit_copies` continue to count property-value
writes and creations; text placements are reported through `changes` and `units`
rather than added to those counters.

The batch plans in memory and commits once through the existing revision-checked
atomic writer. Atomic publication does **not** mean every requested edit succeeds:
inspect `errors` as well as `updated`. Missing fields/units, empty per-field placement specs,
and a missing selector for a multi-unit position are reported in `errors`; other
valid field changes and entries can still apply. With `field_placements`,
non-positive or out-of-range integer unit selectors refuse that entry before its
value/DNP edits. Invalid schema types or unknown placement attributes refuse the whole call
before the handler runs. No missing field is created by `field_placements`; use
`fields` with `create_missing: true` to create a custom field in the same batch.

A field on a particular placed unit may receive a placement assignment only once
per batch. An overlapping assignment refuses **all placements in the later
entry**; its otherwise valid value/field/DNP edits may still apply. Combine that
field's position, rotation, and visibility in one placement spec.

Malformed source placement data or a failed prospective readback refuses the
whole write. A mismatch in the component/placement readback after publication returns
`mutation_outcome_uncertain`, naming the schematic and entries carried in the
write. Reload and inspect those entries before retrying; do not replay the whole
batch merely because verification failed. Editor-lock and revision-conflict
protections remain in force, including locks held on a parent/root sheet.

### DRC and library responses expose consistent truncation metadata (minor release)

`get_drc_violations` now accepts `limit` (default **50**), like `run_drc`.
Both return `shown` (the number of entries in `violations`) and `truncated`
(whether more severity-filtered violations exist). `limit: 0` returns counts
without violation rows. Raise `limit` when a larger sample is needed, or supply
`output` to publish the complete JSON report, including all reported categories
and severities. The limit affects presentation only: the complete DRC still runs,
`filtered_count` and existing total/category/error/warning counts remain complete,
and missing categories remain unchecked (`null`), not checked zeroes.

`list_symbols_in_library` adds `shown` alongside its existing `truncated` flag.
Its `count` remains the full number of symbols; the default limit remains **100**.

`search_symbols` and `search_footprints` add `shown` and `truncated`, with the
existing default limit of **50**. Their existing `count` still counts returned
matches and equals `shown`; it is **not** a full catalogue total. Search looks
for one extra match to establish `truncated`, including across libraries, then
stops. If no extra match exists, proving that may visit all remaining registered
libraries. `limit: 0` returns no matches and reports whether any match was found.
Search metadata covers the libraries successfully searched; unreadable or missing
libraries retain the existing skip behavior. Result order and search scope are
unchanged; this adds neither pagination nor exhaustive catalogue accounting.

All five tools accept non-negative integer limits, including JSON spellings such
as `1.0`. Negative, fractional, null, boolean and string limits produce `invalid_argument`
at both the served schema and direct handler boundaries. In particular, negative
limits no longer fall back to a default, and `1.0` applies a one-entry limit.
Limits bound entry counts,
not response bytes or nested violation items.

### `open_schematic_viewer` uses the browser service; standalone Tauri viewer deprecated (minor release)

> Later superseded by [standalone viewer retirement](#standalone-tauri-schematic-viewer-retired-minor-release):
> the owner waived the planned release grace period and approved immediate removal.
> Statements below about retention describe this earlier phase only.

The tool name and required `schematic` argument remain. An optional `open_browser`
boolean defaults to true; false starts/reuses the service without launching a
browser. Malformed present values, including null, are refused. The service uses
the server's configured `kicad-cli` or normal discovery and reads saved files.
It applies the hierarchy/snapshot restrictions documented in the viewer README.

Successful responses retain `launched`, `viewer`, `schematic` and `note`.
`launched: true` now means the loopback browser service started or was reused;
`viewer` is `"browser"` rather than a standalone executable path. `schematic`
is the canonical root path. New fields are `url`, `reused`,
`browser_launch_requested`, `browser_launch_succeeded` and `browser_launch_error`.
The browser fields report the OS opener's observed exit, not proof that a browser
window became visible. A failed/timed-out opener leaves the service usable and
returns its URL with a diagnostic; use it manually rather than starting duplicates.
With `open_browser: false`, both launch booleans are false and the error is null.
Root resolution, render or bind failure returns a tool error without a success URL.

The URL includes a fragment credential; treat it as a private local capability.
One viewer is reused per canonical root in a `ToolContext`. It lives until that
MCP server context ends; closing a browser tab does not stop it. Dropping the
context signals shutdown of listener, watcher and render processes. With stdio, the
context ends when its connection closes. The stateless HTTP transport shares one
context across clients; disconnecting a client does not stop viewers, which remain
until HTTP server shutdown. A later server context gets a new URL; old URLs cannot reconnect to it. For headless/SSH use, forward the
printed port to the same local port, preserving the printed `127.0.0.1` origin;
Host/Origin validation rejects other ports or hostnames. The service makes no
outbound network requests and remains available in offline builds.

The documented `schematic-viewer` binary and `--kicad-cli` flag remain available
but are deprecated. Keep its packaging and CI through one shipped release
containing this notice. A later removal PR must wait until that release has
shipped; this change does not remove Tauri or provide an automatic fallback to it.

### Shared browser viewer service (minor release; phase two of #242)

> Later superseded by [standalone viewer retirement](#standalone-tauri-schematic-viewer-retired-minor-release):
> the owner waived the planned release grace period and approved immediate removal.
> Statements below about retention describe this earlier phase only.

This phase adds a development browser service in `copperpour-viewer`, accessible
through its Rust API and `browser_viewer` example. It does not switch
`open_schematic_viewer`, deprecate Tauri, remove `schematic-viewer`, or change
that binary's arguments. The MCP default switch and its response migration belong
to phase three; Tauri retirement must wait for the release/deprecation window.

The existing `crates/schematic-viewer/frontend/index.html` source path remains
available; it and the adjacent new `viewer.js` are shared by both adapters.
The installed Tauri binary still embeds its frontend and needs no external HTML
files. There is no source-asset path retirement in this phase.

Browser instances use a launch-bound root, authenticated loopback endpoints and
SSE snapshots. They read saved files through temporary snapshots. Outside-root or
parent-traversing child references and failed snapshot copies are refused in this
path. The legacy Tauri engine retains its existing behavior. See the viewer crate
README for the service, lifecycle, security boundaries and local testing command.

### Browser viewer startup and listener recovery (minor release)

The browser viewer retries transient listener accept errors instead of terminating
its HTTP service. Connection errors retry immediately; other errors are logged
and retry after one second. Shutdown interrupts the backoff. Authentication,
loopback binding and bounded ownership of accepted connections are unchanged.

An unchanged hierarchy renders once at startup. Source timestamps and lengths
are observed before discovery reads and compared after watcher installation;
changed sources receive a catch-up refresh. Changed project settings invalidate
all sheets, and unavailable revision metadata conservatively triggers catch-up.
Treat `revision` as an opaque change marker: it remains 1 at unchanged startup
until an actual update or explicit refresh, rather than advancing to 2 for a
redundant second full render. SSE still sends the current snapshot on connection.

Existing refusal of child paths containing `..` remains, including paths such as
`sub/../child.kicad_sch` that resolve inside the root. Tests now pin that refusal
and its diagnostic independently of the later outside-root check.

### Bus connections and pin analysis require a unique placed pin (minor release)

`get_pin_connections` and its alias `get_pin_net_name` now return
`ambiguous_target` with candidates (unit, UUID and position) when a reference and
pin number name more than one placed pin. Missing components, pins or embedded
symbol definitions return `stale_target`. Previously these tools reported the
first matching pin, or a free-text missing-target error.

`connect_pins_to_bus` uses the same strict resolver and honors sheet-local
`lib_name` definitions. Ambiguous or stale items are skipped and described in
`errors`; valid items still connect. A call with no valid items leaves the file
unchanged. Its arguments and response shape are unchanged.

Give placed symbols unique references before retrying ambiguous items. For a
pin shared by multiple placed units, use explicit-coordinate wiring and bus
entry tools for the intended candidate instead. Retry only skipped bus items;
successful items have already been applied.

### New always-visible meta-tool `call_tool` (minor release)

`call_tool(name, arguments)` runs a tool by name, whether or not its toolset is
loaded and whether or not the client lists it, and returns that tool's own
result. Arguments are checked against the target's schema as in a direct call,
and the call log records the target's name. `tools/list` does not change. A
client that never re-fetches its tool list after `load_toolset` can reach the
read-only tools of every toolset through it. No caller needs to change
anything.

By default `call_tool` runs only tools on a reviewed read-only list: queries,
listings and checks that write no file, change nothing in KiCad or in the
server's session, and send nothing over the network. Any other target is
refused before it runs, with the new error kind `tool_not_permitted` (`tool`,
and `reason` `writes_not_enabled`). That includes `load_toolset` and
`unload_toolset`, a tool that plans by default and applies on request, and a
check that can write its report to a path the caller names. Call such a tool
directly under its own name. `call_tool` never runs itself or `reload_server`
(`reason` `never_through_call_tool`).

The new server configuration key `call_tool_allow_writes` (default `false`)
lets `call_tool` run the other tools as well. Only the operator can set it, in
`copperpour.toml` or `settings.json`; no argument of `call_tool` does. An MCP
client asks for approval per tool name, so allowing the gateway may allow
mutating targets without their usual individual approval prompts. Turn the key
on only for a client that cannot call those tools directly and whose user
accepts that.

### `check_schematic_overlaps` reports a wire through a symbol's body as `wire_overlap` (minor release)

`check_schematic_overlaps` compared symbol drawings and pins, labels and text,
and nothing looked at wires, so a wire drawn straight through a symbol's body
reported clean. A wire whose ends sit on a crystal's two pin tips, drawn through
its body, joins both pins in KiCad and reported clean. It now reports each schematic
wire that passes through the drawn body of a placed symbol as an entry of
`"type": "wire_overlap"`. `a` names the wire, `{"kind": "wire", "uuid", "x1",
"y1", "x2", "y2"}` as `list_schematic_wires` writes its ends, and `b` the symbol,
`{"kind": "symbol_body", "reference", "unit", "symbol_uuid"}` as `text_overlap`
does, with `bounds_b` the body's bounds. Wires in any direction are checked.

The body is the symbol's drawings without its pins, the box `text_overlap`
compares text against. A wire counts when the middle of its run inside that box
lies strictly within it, so a wire along an edge, one that only touches an edge,
and one ending on a pin tip outside the body are not reported. Nor is a
wire with an end on one of the symbol's own pin tips that does not head back
toward the pin's root, because a symbol's drawing can reach past a pin's tip,
as KiCad's stock `Device:LED` does with its emission arrows. A wire from the
tip toward the root is reported, and a zero-length pin, such as a power
symbol's, exempts nothing, so a wire from its tip into its own drawing is
reported. A wire leaving a tip square to the pin is exempt even where it crosses the drawing that reaches past the tip, as one from the LED's cathode tip down across an emission arrow would; that is the limit of the rule. Buses and graphic lines are not checked, and a symbol whose geometry is not resolved is
skipped, as it is for `text_overlap`; it is still named in `bounds_unresolved`.

Entries are counted in `overlap_count` and listed in `overlaps` with the others,
so a sheet that reported clean may now report. `component_overlap`,
`label_overlap` and `text_overlap` entries are unchanged. Issue:
[#504](https://github.com/Copperpour/Copperpour/issues/504).

### Schematic writes respect the root editor lock (patch release)

Every tool that writes a schematic sheet now also checks the KiCad editor lock of
the project that owns it, `~<project>.kicad_sch.lck` beside the root schematic,
before it writes. Eeschema locks only that root and saves every sheet from memory,
so a child sheet was written while the project was open, and the change was lost
on Eeschema's next save. A present or unreadable root lock now refuses the write
with `conflict` naming the root, and leaves every file unchanged.
`delete_schematic_component` refuses earlier, in its document binding, with
`stale_target`. A sheet that more than one project could own is refused while any
of those projects is open. If the owning project cannot be determined, for
example because its directory is unreadable, the write is refused as well.

Save and close Eeschema before retrying a refused write. Remove a stale lock only
after confirming no editor owns it. Annotation dry runs and calls that change
nothing remain read-only and can run while the project is open.

### Claude `PreToolUse` hooks and bundled agents match `mcp__Copperpour__*` (patch release)

`copperpour init` now writes Claude `PreToolUse` hook matchers of the form
`mcp__(copperpour|Copperpour|konnect|Konnect)__(...)` instead of
`mcp__(copperpour|konnect)__(...)`, and both bundled Claude agents
(`kicad-schematic-build-agent` and `kicad-design-review-agent`) now allow
`mcp__Copperpour__*` and `mcp__Konnect__*` alongside the lowercase prefixes
([#737](https://github.com/Copperpour/Copperpour/issues/737)).

Claude Desktop's `.mcpb` extension registers tools under its capitalized
`display_name` (`mcp__Copperpour__<tool>`) in Claude Desktop's Code tab, which
missed the previous case-sensitive lowercase-only matchers and agent tool
allowlists. Unmodified installs carrying a matching install manifest upgrade
automatically on the next server start; older or customized installs report
`stale_matcher` / `different` and refresh on `copperpour init`.

### Closed-board footprint edits report late KiCad locks as `unsafe_file_fallback` (patch release)

`move_component`, `rotate_component`, `set_component_placements`,
`flip_component`, `place_decoupling_caps`, and
`refine_placement_force_directed` now hand writer and I/O errors from
`ClosedBoardError::into_result` back to dispatch instead of wrapping them in an
untyped error. When a `~<board>.kicad_pcb.lck` file appears between the
pre-write gate and the atomic rename, callers now receive
`unsafe_file_fallback` (matching other board writers). Other failures to read,
parse or write the board surface as `handler_error`. Retry only after confirming no KiCad
process holds the board and the lock is gone.

### Placement and component-list results are compact by default (minor release)

`add_schematic_component`, `add_power_symbol` and `batch_place_components` now
return a compact entry per placed part: `reference`, `uuid`, `lib_id`,
`value`, `footprint`, `x`, `y`, `rotation` and `unit`, plus `mirror_x`,
`mirror_y`, `dnp`, `unit_count`, `in_bom` or `on_board` only when they differ
from the default. The single-part tools also keep `schematic`, and their
`junctions_added`, `added_power` and `lcsc_catalog`. The full readback
(`fields`, `units`, `field_placements`, `instance_paths`, `project`, `added`,
`datasheet`) is still verified after every write; pass `verbose: true` to have
it returned as before.

`list_schematic_components` now leaves out of each row's `properties` the
fields the row already carries (`Reference`, `Value`, `Footprint`), empty
fields, and `Datasheet` and `Description`. Pass `verbose: true` for every field,
or read one part with `get_schematic_component`.

### A reference on another sheet is refused with that sheet's file (patch release)

`get_component_nets`, `get_pin_connections`, `get_connected_items`,
`get_schematic_component`, `get_schematic_pin_locations` and
`replace_component` read one sheet file. When the reference is not on it but
is on another `.kicad_sch` file in the same directory, the refusal still starts
with `Component '<ref>' not found`, now followed by ` on this sheet (…)` and
the file to pass as `schematic`. A reference recorded only for another
instance of a sheet placed more than once also names the reference that file
saves the symbol as. A reference on no sheet keeps the plain message.

### `connect_passthrough` refuses a stub that joins another net (patch release)

`connect_passthrough` now checks its 2.54 mm stub with `clear_stub_direction`
before writing, matching `connect_to_net`:

- With `direction: "auto"` (the default), a stub that would end on or run over a
  terminal of another net turns across instead of joining it.
- With a named `direction`, or with `direction: "auto"` when every direction
  would join another net (or when placed symbol pin geometry cannot be
  resolved), `connect_passthrough` refuses with `plan_blocked` and writes
  nothing.
- A stub that meets a pin or label already on the requested net still succeeds.

### Generate approximate package STEP models with `create_3d_model` (minor release)

The new `model_3d` toolset contains `create_3d_model`. It creates a new AP214
STEP file from an explicit rectangular body and optional pin-row boxes, or
from an unambiguous saved footprint F.Fab rectangle (F.CrtYd fallback only
when F.Fab has no outline) and a supplied height. No CAD runtime dependency,
network access or existing-tool rename is introduced.

Output uses millimetres, Y-up coordinates and independent, unfused solids.
The tool reports the source used and solid bounds/colours; it never attaches
the model or modifies the source footprint. Existing output paths are
refused with `conflict`; a failed post-write readback reports
`mutation_outcome_uncertain`. `call_tool` requires write permission.

Read [the usage and validation guide](3d-model-generation.md) for exact
limits, approximation semantics, defaults, recovery and the independent
KiCad/OCCT test. Runtime success establishes exact file readback, not CAD
validation or physical fit. Existing callers need no changes.

### `create_footprint` refuses an existing `.kicad_mod` unless `replace_existing` is true (minor release)

`create_footprint` now refuses with `conflict` when `output` already exists on
disk instead of silently overwriting it. Pass `replace_existing: true` to
replace an existing `.kicad_mod` file (checked with `write_if_unchanged` against
the bytes read before writing). `import_jlcpcb_part` passes
`replace_existing: true` automatically so part re-imports keep working.

### `create_schematic` reports ownership and unlinked schematic conflicts carry a structured remedy (minor release)

`create_schematic` now resolves project ownership after writing the new `.kicad_sch` file and adds an `ownership` object to its JSON response (`status`: `"standalone"`, `"owned"`, `"unlinked"`, `"conflict"`, or `"unknown"`). Creating an unlinked sheet inside a project directory remains a success (not an error); when `status` is `"unlinked"`, the response includes `candidate_roots` and `next_calls` with the exact `add_hierarchical_sheet` invocation(s) required before writes to that sheet will succeed.

When a schematic write or read fails with `error.kind == "conflict"` because the sheet is unlinked inside a project whose candidate hierarchies parsed cleanly, the conflict error now preserves `error.kind` and `error.paths` while adding a structured `recovery` object (`cause: "unlinked_schematic"`, `next_steps` naming `add_hierarchical_sheet`, and `evidence.next_calls`) and naming `add_hierarchical_sheet` in `message`. Callers that only match `error.kind == "conflict"` require no changes.

### Custom pad shapes and the corner ratio in the library footprint tools (minor release)

As agreed on [#675](https://github.com/Copperpour/Copperpour/issues/675):

- **`edit_footprint_pad`:**
  - `roundrect_rratio` (0..0.5) sets a roundrect pad's corner ratio and is reported as `roundrect_rratio` with `previous` and `current`. It is refused on a pad of another shape unless the same call sets `shape: "roundrect"`.
  - `shape` also takes `"custom"`, which needs `custom_shape`: `anchor` (`circle` or `rect`), `clearance` (`outline`, the default, or `convexhull`) and `primitives` in `set_footprint_graphics`' items, in the pad's own coordinates.
  - `custom_shape` alone redraws a pad that is already custom. It always replaces the whole primitive list, written as KiCad writes it, with coordinates, radii and widths rounded to KiCad's 1 nm grid. The answer reports `custom_shape` as read back from the pad as written.
  - `custom_shape` on a pad that is not custom, without `shape: "custom"`, is refused on `custom_shape`. So is `shape: "custom"` without it.
- **`create_footprint`:** a pad with `shape: "custom"` needs `custom_shape`, and `custom_shape` is refused on any other shape. Before, `shape: "custom"` wrote a custom pad without primitives.
- **`get_footprint_info` with `include_pads`:** a custom pad also has `custom_shape`, in the form the two tools take. A pad the model cannot read has `custom_shape_unreadable` with the reason instead, for example a polygon with arc segments in its outline.

KiCad's single-polygon rule for custom pads is left to its DRC (`DRCE_PADSTACK_INVALID`). Callers that never use the new arguments need not change their calls.

### Live placement and Update PCB place footprints with custom pads (minor release)

As agreed on [#679](https://github.com/Copperpour/Copperpour/issues/679), part 1:

- **Now placed:** footprints with custom-shape pads, by `place_component`, `place_component_array` and `duplicate_component` while the board is open in KiCad, and by `update_pcb_from_schematic` when it adds a part. Each pad's anchor and primitives are built as KiCad builds them from the library. Before, all of these refused such a footprint ("custom-shape pads are not supported by KiCad 10's typed placement path").
- **Still refused:** a custom pad with `(clearance convexhull)` refuses the footprint as before, now naming the pad ("custom pad '1': its (clearance convexhull) has no field in KiCad 10's pad message ..."), with `unsupported_library_footprint` in Update PCB. So does a primitive the shared model does not read, such as a polygon with arc segments in its outline.
- **No longer in `not_carried`:** live placement no longer lists a custom pad's shape, options or primitives there.
- **Unchanged until part 2:** `update_footprints_from_library`, and Update PCB's footprint replacement, still refuse custom pads by name ("pad shape 'custom' is not supported by typed library refresh").

Callers that refused or worked around such footprints can now place them directly.

### Portable skills installation target (patch release)

`copperpour init`, `status`, and `uninstall` now accept `--skills-dir <absolute path>`
and the `COPPERPOUR_SKILLS_DIR` environment variable. The flag takes precedence,
and the variable is ignored when `--client` is given.
With either override, these commands operate on portable skills only, without
writing Claude agents, hooks, or client-profile installation markers. Without an
override their client-specific behavior is unchanged. The option is not a server
startup or double-click installer setting.

Keep the target's `.copperpour-skills.json` ownership marker. Custom uninstall
preserves modified/unowned files and the target root. Custom init refuses to
replace locally edited files and any file the marker does not list. Files that a
later release no longer bundles are removed by init or uninstall unless edited. See README's Managing skills
section for other clients and update instructions.

Installer-only `--client gemini`, `--client cursor`, and `--client antigravity`
(alias `agy`) select ownership-checked, skills-only roots at `~/.gemini/skills`,
`~/.cursor/skills`, and `~/.gemini/config/skills` respectively. Precedence is
explicit `--skills-dir`, then the preset directory; `COPPERPOUR_SKILLS_DIR` applies
only without `--client`.
Use the same target when checking or removing an installation. These presets do
not register an MCP server or change server-startup client selection. Existing
`claude` means Claude Code; existing `codex` also covers the desktop app. Claude
Desktop skill uploads remain a separate workflow.

### DRC no longer writes or deletes `<board>.drc.json` (patch release)

`run_drc`, `get_drc_violations`, `design_review`,
`validate_for_manufacturing`, `pcb_board_outline` and the candidate DRC of
`apply_specctra_ses` now have `kicad-cli` write its report to a temporary
directory of their own. An existing `<board>.drc.json` beside the board is left
untouched; before, the DRC overwrote it and then deleted it, or, through a
project view (`skip_creepage`, the SES candidate), overwrote the project's copy
with the view's report.

`apply_specctra_ses` no longer refuses with `conflict` when
`<candidate>.drc.json` exists, and no longer deletes that file on rollback; it
still refuses when the candidate board itself exists. Nothing for callers to
change.

### `run_drc` reports per-rule counts and accepts a rule include list (minor release)

`run_drc` adds `by_rule`, keyed by exact reported rule names:

```json
{"by_rule": {"clearance": {"errors": 7, "warnings": 2}}}
```

Counts cover the complete result after severity and rule filtering, before the
display `limit`. `limit: 0` still returns the breakdown. Each bucket counts errors
and warnings, as the existing global counters do; informational rows remain in
`filtered_count`/`violations` when requested with `severity: "info"`. A rule with
only informational rows has a bucket with zero errors and zero warnings.

Pass an optional `rules` array to inspect a subset without repeated findings
from other rules consuming the returned sample:

```json
{"board": "/absolute/project/board.kicad_pcb", "rules": ["clearance"], "limit": 10}
```

Names match case-sensitively against the response's `rule` values. Omitted
`rules` includes all names; `rules: []` includes none. Duplicate names are
coalesced and unknown names yield no matching rows. A malformed present list,
including `null` or any non-string item, returns `invalid_argument` before DRC
or report work. The new `rules_filter` field is the sorted unique effective
selection, or `null` when the argument was omitted.

`filtered_count`, global `errors`/`warnings`, `by_rule`, the displayed list,
`shown`, and `truncated` all use both filters. Existing calls without `rules`
keep their previous counts/order and gain the new metadata. Full-report
`total_violations` and category counts retain their existing unfiltered meanings;
missing categories remain `null`/`categories_not_reported`, not checked zeroes.

Rule selection does not reduce KiCad's checks, change synchronization/refill
behavior, or filter the complete optional `output` report. It reduces response
content; it does not make the DRC engine run faster.

### `edit_component` sets DNP and the BOM and position-file exclusions (minor release)

`edit_component` changed only a placed footprint's value. It now also takes
`dnp`, `exclude_from_bom` and `exclude_from_pos_files`, each optional; every
property not named is kept. Before, these flags could be set on a board only
through the schematic and `update_pcb_from_schematic`.

An edit is one KiCad undo step, and the answer is a fresh read of the
footprint, as `edit_footprint_field` answers. This applies to a value edit as
well, which before was neither a single undo step nor read back:

- The answer keeps `reference`, `value` and `footprint`, and adds `dnp`,
  `exclude_from_bom`, `exclude_from_pos_files`, `linked_to_schematic`,
  `status` (`applied` or `unchanged`), `applied`, `source`, `changed`,
  `before`, `undo` and `warning`.
- A request the footprint already holds sends nothing and answers `unchanged`.
- A fresh read that does not hold the request is a `mutation_outcome_uncertain`
  error instead of success.
- `warning` says that KiCad 10 replaced the footprint whole, and, for a
  footprint linked to a schematic symbol, that `update_pcb_from_schematic` sets
  `dnp` and `exclude_from_bom` from the symbol again.

A call naming no property reports the footprint, as before, with the new keys.

`reference`, `value` and `footprint` keep their names and formats (`footprint`
is `Library:Entry`, as `list_footprints` writes it), and a missing reference
or a footprint without a value field is refused with the same text as before.
One refusal is new: a reference that more than one footprint carries is
refused before anything is sent ("Footprint reference 'R1' is ambiguous:
KiCad returned 2 matches"); before, the first of them was reported or edited.

### `edit_component` sets and reports a footprint's lock (minor release)

`edit_component` takes `locked`, optional: `true` locks a placed footprint and
`false` unlocks it, as KiCad's own lock. Before, no tool set or cleared the
lock, though `auto_place_from_schematic` and `refine_placement_force_directed`
hold a footprint KiCad marks locked. As with the other properties, the edit is
one KiCad undo step and the answer is a fresh read.

The answer adds `locked`, at the top level and in `before`, and `changed` can
name it. A call naming no property reports the lock too. Issue:
[#39](https://github.com/Copperpour/Copperpour/issues/39).

### New `pcb_text` toolset lists and edits placed board text and footprint fields in place (minor release)

No tool could change a piece of text already on the board without deleting
and re-adding it, and none could change a placed footprint's Reference or
Value text beyond its position. Four tools make up a new `pcb_text` toolset
(`load_toolset("pcb_text")`). All need the board open in KiCad; each edit is
one undo step, is read back from KiCad afterwards, and keeps every property it
was not asked to change.

- `list_board_texts` lists board-level text items with their UUID, raw text
  (`${VARIABLE}` kept), position, angle, size, thickness, font, layer,
  alignment and KiCad's bounding box.
- `edit_board_text` moves, rotates, resizes, re-layers, re-words or restyles
  one of them by UUID: `mirrored` (or `mirror: "auto"` to match its layer
  side), `horizontal_alignment`, `vertical_alignment`, `bold`, `italic`,
  `keep_upright`, `knockout`, `locked` and `font`.
- `list_footprint_fields` lists the Reference, Value and other fields of one or
  every placed footprint, with the same attributes.
- `edit_footprint_field` makes the same edits to one placed footprint's
  Reference or Value field, and can show or hide it.

No existing call changes. `pcb_board`, already at the 20-tool cap, keeps its
tools.

### Schematic component edits preserve private fields (patch release)

`edit_schematic_component` now updates existing private fields in place instead of planning a public duplicate and returning `ambiguous_target`. `batch_edit_schematic_components` also updates existing private fields with the default `create_missing: false`.

When an edit adds a missing copy to another unit, the new copy is private if all existing copies are private. If the existing copies disagree and a copy is missing, the tool reports an error for that field and writes none of its copies. A unit with duplicate field names is still refused. `remove_fields` still refuses to remove a private field.

### `edit_sheet` relinks symbol instances and resolves owning `project_name` (patch release)

`edit_sheet` with `new_file` previously changed only the parent sheet's
`Sheetfile` property, leaving symbol instance paths in the old and new child
files stale so subsequent writes failed with `stale_target`. It now validates
that `new_file` is an existing relative `.kicad_sch` path whose subtree is
readable and acyclic, updates symbol instance paths across both the old and new
subtrees in one journaled transaction (leaving an unplaced old file
untouched), and verifies readback on every relinked file. Its answer gains
`relinked_symbol_instances`, the number of symbol instance records it changed
in those files (0 when `Sheetfile` is unchanged).

`edit_sheet`, `get_sheet_hierarchy`, and `renumber_sheet_pages` also now
default `project_name` to the owning project instead of the schematic file's
stem, so nested parents report and renumber page entries under the owning
project and its hierarchy path. `edit_sheet` and `renumber_sheet_pages` refuse a
`project_name` that disagrees with the owning project, and
`renumber_sheet_pages` refuses a parent schematic placed more than once.

### `edit_symbol_pin` shows or hides a pin (minor release)

`edit_symbol_pin` takes `hidden`: `true` hides the pin and `false` shows it,
as KiCad's pin dialog does. Without it, a pin's visibility is left as it is.

- **Write:** every hide marker of the pin is removed, and a hidden pin gets
  one where KiCad writes it, after `(length …)`: `(hide yes)`, or a bare
  `hide` in a library older than format 20241004, which KiCad 8 can still
  open. A pin already as asked is left as written.
- **Read:** as KiCad reads a pin, a bare `hide` hides it and the last
  `(hide yes|no)` decides.
- **Answer:** `changes.hidden` gives the previous and current visibility when
  it changed.
- **Refused** as `invalid_argument` on `hidden`: anything but `true` or
  `false`.

A hidden pin stacked on another, such as an exposed pad's extra pin, is drawn
over that pin once shown; move it with `x` and `y` in the same call.

### `edit_symbol_pin` chooses between pins that share a number (minor release)

`edit_symbol_pin` chose its pin by `pin_number`, narrowed by `unit` and
`body_style`, and refused two pins with one number in the same unit and body
style as pins it "cannot tell apart". Such pins are the duplicates KiCad's
symbol checker reports, and renumbering one of them is the fix.

- New selectors, which only choose the pin and change nothing: `pin_name`, the
  pin's current name, and `pin_x` with `pin_y`, its current connection point
  in mm. `name`, `x` and `y` still set new values.
- Pins sharing a number in one unit and body style are now an
  `ambiguous_target` whose candidates give each pin's name and connection
  point, so a caller can pick one. Before, this was a `handler_error`.
- Pins that share number, name and connection point stay refused as before.
- A selector that matches no pin is `invalid_argument` on `pin_name` or
  `pin_x`; `pin_x` without `pin_y`, or the reverse, is `invalid_argument` on
  the one missing.
- The answer also carries `pin_name`, the chosen pin's name before the edit.

### `export_manufacturing_package` lists JLCPCB hand-fitted parts on their own (minor release)

A footprint with KiCad's `exclude_from_pos_files` attribute that is not DNP is
fitted, but not by the placement machine: a through-hole connector soldered
after JLCPCB assembly, for example. The JLCPCB CPL already left it out, but the
BOM, read from the schematic, still listed it, so the package ended with
`JLCPCB BOM/CPL designators do not match: missing from CPL [...]` and was
reported incomplete.

For `fab_house` `jlcpcb` with assembly, such a part now leaves the BOM as it
leaves the CPL, and is written to `BOM-hand-fitted-<board>.csv` beside it, with
the BOM's columns, so it is still bought. A BOM row grouping both kinds is cut
in two, each with its own quantity. `files_generated` describes the new file
with the type `bom_hand_fitted` and its `designators`; it is not in `files`,
as it is not uploaded, and `generate_jlcpcb_order_link` uploads the BOM without
these parts.

A footprint that also has `exclude_from_bom`, or is not in the schematic (a
mounting hole), is not a hand-fitted part. The BOM is unchanged when the board
has no hand-fitted part, and for every other fab house. A
`BOM-hand-fitted-<board>.csv` left in the output directory by an earlier JLCPCB
export is removed when the board no longer has a hand-fitted part. If the list
cannot be written, the BOM is left as KiCad wrote it, a warning says so and the
package is reported incomplete.

Callers that marked hand-fitted parts DNP to keep them out of the assembly
files can set `exclude_from_pos_files` instead (`edit_component`), and clear
DNP.

### `export_netlist` exports IPC-D-356 from the board and KiCad netlists from the schematic (patch release)

`export_netlist` ran `kicad-cli sch export netlist` on the given file whatever
the format. That command does not load a `.kicad_pcb` and has no IPC-D-356
format, so both documented formats failed on a board
([#155](https://github.com/Copperpour/Copperpour/issues/155)).

- `format: "ipc"` (also `ipcd356`, `ipc-d-356`, `d356`) now runs
  `pcb export ipcd356` on the board. Given a `.kicad_sch` it is refused as
  `invalid_argument` on `board`.
- A schematic netlist format (`kicad`, `kicadxml`, `cadstar`, `orcadpcb2`,
  `spice`, `spicemodel`, `pads` or `allegro`, or the aliases `kicadsexpr`,
  `sexp`, `xml` and `orcad`) given a `.kicad_pcb` is exported from the
  `.kicad_sch` of the same name beside the board, and the response names that
  file in a new `source_schematic` field. When no such
  schematic exists the call is refused as `invalid_argument` on `board`
  before kicad-cli runs. A `.kicad_sch` path works as before.
- Any other format name is refused as `invalid_argument` on `format` before
  kicad-cli runs. It used to reach kicad-cli, which failed with
  `Invalid format`.

### `export_schematic_svg` honours the `output` filename (minor release)

`export_schematic_svg` used `output` only as a directory: kicad-cli names SVG
files after the schematic (`<stem>.svg`, one per sheet), so the caller's
filename was discarded and two exports of same-stem schematics into one
directory overwrote each other. The tool now behaves like
`export_schematic_pdf`: `output` names the root SVG file, and each child sheet
of a hierarchy is written beside it as `<output stem>-<sheetname>.svg`,
keeping kicad-cli's per-sheet convention under the caller's name
([#25](https://github.com/Copperpour/Copperpour/issues/25)).

The response keeps `exported`, now the requested root path, and adds `files`:
every published path, root first, then child sheets sorted by name. Callers
that reconstructed `<schematic stem>.svg` must read `exported` or `files`
instead. `get_schematic_view` also writes into its per-schematic
`<temp>/copperpour-schematic-views/<hash>/<stem>.svg` slot directory rather than
the shared parent directory, so two schematics with the same file stem no longer
overwrite each other's view.

### `field_placements` entries now report `drawn_orientation` and document symbol-relative rotation (minor release)

`units[].field_placements.<name>` in schematic component responses (such as
`edit_schematic_component` and `batch_edit_schematic_components`) now includes
`"drawn_orientation"`: `"horizontal"` or `"vertical"`. KiCad stores a field's
`rotation` relative to its parent symbol, so on a 90° or 270° symbol
`rotation: 90` draws horizontally and `rotation: 0` draws vertically; the
`field_placements` schema now documents this explicitly.

### `edit_schematic_component` and `batch_edit_schematic_components` normalise `field_placements` rotation and return `malformed_file` on corrupt placement/unit data (minor release)

- `field_placements.<name>.rotation` is now normalised into `[0, 360)` with `rem_euclid(360.0)` before writing to the schematic and before readback verification (for example, `450` writes and reports `90`, and `-90` writes and reports `270`), the form `rotate_schematic_component` writes. KiCad itself keeps an angle such as `450` as written.
- Unit-scoped `field_placements` now reads each placed symbol's direct `(unit N)` child instead of scanning raw block text, ignoring `(unit …)` text inside quoted property values. A missing, duplicated, or non-positive/unparseable `(unit …)` child is refused instead of silently defaulting to unit 1.
- Malformed-file aborts during `field_placements` planning now return a structured error with `error.kind: "malformed_file"` (`path`, `reason`) instead of an untyped plain-text error (`handler_error`), while keeping the existing message text. Callers branching on `error.kind` can distinguish a corrupt schematic from a concurrent-edit `conflict` or a missing target.

### `file_not_found` reports `absolute_path` and `get_installation_info` reports `working_directory` (patch release)

When a tool refuses on a missing file or directory, the structured `file_not_found`
error now reports `absolute_path` alongside the requested `path`. Relative paths
resolve against the server process's working directory (`std::env::current_dir()`),
which the MCP client sets upon launching Copperpour. When `path` is relative,
`absolute_path` reports `cwd.join(path)`; when `path` is already absolute, both fields
report that path.

Additionally, `get_installation_info` now includes `working_directory` in its `runtime`
response section, allowing clients and agents to discover the server's working
directory without guessing.

Callers should pass absolute filesystem paths to avoid resolving against an unexpected
working directory. Existing callers matching on `error.kind == "file_not_found"` or
reading `error.path` require no changes.

### Tool calls surface installed-guidance drift notice (`guidance_notice`) and defer recording until a tool runs (patch release)

When installed Claude or Codex guidance is `out_of_sync` for a new
`(install marker, embedded guidance bundle)` pair, the MCP server now attaches
the one-line drift notice as a top-level `guidance_notice` string on
non-`get_guidance` tool call responses in that drifted session (in addition to
including it in MCP `initialize` `instructions`), and writes
`~/.copperpour/.guidance-checked-<client>` for that `out_of_sync` client only
when the session's first non-`get_guidance` tool call delivers the notice
([#722](https://github.com/Copperpour/Copperpour/issues/722)).

Previously, `.guidance-checked-<client>` was written during `initialize` and
the notice appeared only in `initialize` `instructions`, where clients with
large multi-server system prompts could overlook it and where a non-KiCad
session that initialized the server without calling any Copperpour tool consumed
the one-time notice before any KiCad work ran.

`get_guidance` responses are unchanged (preserving byte-for-byte parity with
`resources/read`), and subsequent sessions whose installed guidance is
`current`, `not_installed`, or already recorded for the current
`(marker, bundle_digest)` pair see no `guidance_notice` field.

### `set_footprint_metadata` accepts `allow_soldermask_bridges` (patch release)

`attributes` now accepts `allow_soldermask_bridges`, which KiCad writes in a
footprint's `(attr …)` block, as on its stock solder jumpers. It was refused, so
an attributes edit on such a footprint removed the flag
([#119](https://github.com/Copperpour/Copperpour/issues/119)). `attributes` still
replaces the whole block: list the flag to keep it. Leaving it out drops it
without the warning given for an attribute the argument does not accept;
`changes` still shows it under `previous`.

### Footprint refresh refuses pads and graphics on missing inner copper layers (patch release)

`update_footprints_from_library` reports `footprint_update_conflict` if a selected footprint has a library pad, graphic, custom property, or reference point on an inner copper layer that the live board does not have. This now applies to front-side footprints as well as back-side footprints. No footprints in the batch are written. Correct the library layers or the board stack as appropriate, then run a new dry run before applying.

`update_pcb_from_schematic` reports `unsupported_library_footprint` for the same conflict when replacing an existing footprint. New footprint placement is unchanged.

### Library refresh compares keep-upright text angles modulo 180° (patch release)

`update_footprints_from_library` now compares angles of `keep_upright` footprint user texts, custom properties, and reset `Reference`/`Value` fields modulo 180° instead of 360°. Back-side footprints flipped left-to-right (`FLIP_DIRECTION::LEFT_RIGHT`, KiCad 10's default) no longer plan spurious `graphics`, `metadata`, or `text_effects` updates when KiCad keeps a keep-upright text 180° from the angle refresh builds. Text with `keep_upright` disabled (`(unlocked yes)`) continues to compare modulo 360°.

### Library refresh refuses footprints that own groups (patch release)

`update_footprints_from_library` now reads the live board before it reports or applies a replacement, and returns `status: "conflict"` with `footprint_children_not_carried` if a footprint it would replace owns a group, which KiCad 10.0.8's API drops. Nothing in the plan is applied. Refresh such footprints with KiCad's Update Footprints from Library. A footprint that is only a member of a board-level group is unaffected.

### Footprint unit-mapping warnings name the affected KiCad versions (patch release)

The descriptions for `edit_component`, `edit_footprint_field`, and `set_footprint_field_style`, and the live warnings from `edit_component` and `set_footprint_field_style`, now explain that whole-footprint IPC writes can drop symbol-unit mapping on KiCad 10 before 10.0.8. The warning is still returned after the same live writes; its text is not a report that the mapping was lost. Tool inputs, response fields, and edit behavior are unchanged. Callers need not change their calls.

The live warnings link to [Troubleshooting](https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit) for checking a board edited on an affected version and recovering missing mappings. Upgrading does not restore missing mappings.

### `check_freerouting` and `route_specctra_dsn` start errors keep the exception header (patch release)

When Freerouting's MCP server fails to start, no `.freerouting.log` keeps its
stderr, and the error ended with the last 12 lines of it. A Java stack trace
names the failure in its first lines, so a long trace lost them. The error now
puts the header of the last stack trace in front of those 12 lines when they
leave it out: the last line that names an error (`ERROR`, `Exception` or
`Error`), with the line just before it when that one names an error too, each
cut to 500 characters, then a `...` line. Errors of a run that wrote a
`.freerouting.log` are unchanged.

### `get_board_info` exposes live query failures and source evidence (minor release)

`get_board_info` now uses the shared board-reader source policy. Once the exact
board is identified in KiCad, failures reading its title block, enabled layers or
nets return an error instead of a successful answer from a possibly older saved
file. Retry the live read, or explicitly request `board_source: "saved"` to inspect
the saved snapshot. The optional selector accepts `auto` (default), `live`, and
`saved`, matching other board readers.

Existing metadata fields and `source: "ipc" | "file"` remain. New `sources` keys
identify `metadata` and `paper` independently, and `source_evidence` explains the
board observation and any saved-file fallback. Paper settings still come only
from the saved file; on a live answer with an unreadable file their provenance is
`unavailable` and their values remain null. `board_source: "live"` requires live
metadata, not live paper settings.

This supersedes the `get_board_info` fallback-policy exception documented in
`require-net-response.md` for #464/#469.

### `get_installation_info` reports the IPC endpoint the tools dial now (minor release)

`get_installation_info` reported only the address resolved at startup, as
`source: "resolved_server_config"`. With socket rediscovery, a KiCad started or
restarted after the server is found on every IPC call, so the report could say
`endpoint: null` while every tool was talking to KiCad, or name a socket the
calls no longer used.

The `ipc` block now reports what the next IPC call dials, from the same
decision the calls make:

- `endpoint`: that address, redacted as before, or `null` when nothing is
  dialled.
- `source`: `resolved_server_config` (the startup address, as before),
  `detected_at_call_time` (a socket found now), `ambiguous` (several sockets
  qualify and not exactly one answered a Ping, so none is dialled), or
  `unresolved` (nothing to dial).
- `candidates`, new: the redacted sockets an `ambiguous` detection found;
  empty otherwise.
- `configured` is unchanged: whether an address was resolved at startup.

With rediscovery on, the report looks for KiCad's socket the way an IPC call
does: file metadata, and a Ping to each candidate only when several qualify.

A caller that read `source` as always `resolved_server_config` should accept
the three new values; one that read `endpoint: null` as "KiCad is not
reachable" can now rely on it meaning that nothing is dialled.

### New tool `get_placement_overview` in the `placement` toolset (minor release)

Describes a footprint placement as numbers: airwire (ratsnest) length in total,
per net and per footprint, the longest airwires with their pads, crossings
between nets, parts outside the outline, and per net group (the project's
netclasses, or `net_groups`) its nets, parts, region, the other parts inside
that region and the closest pads of other nets. `image: true` adds
a picture as an image block. It reads the board live from KiCad when open
there, else the saved file, as `score_placement` does. No caller needs to
change anything.


How nets are matched:

- **Netclass groups** (the default) use the patterns in the project file's
  `net_settings.netclass_patterns`, matched as KiCad matches them: against
  the whole net name, as a wildcard pattern or as a regular expression,
  whichever names the net. `VCC` does not name `/power/VCC`, and `A.B` names
  `AxB`. A net in several netclasses is in each of those groups.
- **Where it can name fewer nets than KiCad** (measured against pcbnew
  10.0.7): a pattern with a brace, and an expression the Rust `regex` crate
  does not accept (look-around, `\Q...\E`), are matched as wildcards only.
  Netclass directives placed in the schematic are not read, so a net assigned
  only that way is in no group.
- **`net_groups` and `skip_nets`** patterns also match a sheet-local net by
  the name after its last `/`: `G_A` names `/Output stage/G_A`.

`call_tool` can run it: it only reads.

### `get_symbol_info` reads a `.kicad_sym` file by path (minor release)

`get_symbol_info` took only `lib_id`, resolved through the project and global
symbol library tables, so a library no table registers could not be read; a
path in `lib_id` was taken as a library nickname. It now also takes
`library_path`, a `.kicad_sym` file, with `symbol_name`, as the library editing
tools do and as `get_footprint_info` takes a `.kicad_mod` path.

- `lib_id` is no longer required: give it, or `library_path` with
  `symbol_name`. Giving both, `library_path` without `symbol_name`, or
  `symbol_name` with `lib_id` is refused as `invalid_argument`; a missing file
  is `file_not_found`.
- An answer read by path carries `library_path` instead of `lib_id` and
  `library`, with the same `name`, `pin_count`, `pins` and `properties`.

Calls with `lib_id` are unchanged.

### `get_symbol_info` refuses `project_dir` with `library_path` (patch release)

`project_dir` resolves a `lib_id`'s library through the project's symbol
library table. With `library_path`, which names the file itself, it was
accepted and ignored. It is now refused as `invalid_argument` on
`project_dir`, as `lib_id` with `library_path` and `symbol_name` with `lib_id`
are. Leave `project_dir` out when naming the symbol by `library_path`.

### Installed-guidance drift probe re-checks once when the embedded bundle changes (patch release)

`~/.copperpour/.guidance-checked-<client>` now keys its cached drift state on
both the install marker and a SHA-256 digest of that client's embedded guidance
bundle (skills, references, and for Claude, agents and hook matchers).

Previously, the cache key included only the install marker, so upgrading the
`copperpour` binary (either to a newer release or a newer dev build) never
re-scanned installed guidance or emitted the MCP `initialize` drift notice.

Callers of `initialize` and `get_installation_info` see no schema changes. On
the first start of an upgraded binary whose embedded guidance changed (or when
upgrading over a pre-change cache file without `bundle_digest`), `checked`
reports `"now"` with per-file detail and `initialize` includes the one-line
drift notice if `out_of_sync`. Subsequent starts with the same marker and
embedded bundle stay quiet (`checked: "earlier"`).

### `add_hierarchical_sheet` and `duplicate_sheet` allocate project-wide free page numbers (patch release)

`add_hierarchical_sheet` and `duplicate_sheet` now walk the owning project's
entire sheet hierarchy (across all top-level sheets and every placement of
reused child sheets) and assign the lowest unused positive page number `>= 2`
(page 1 remains reserved for the root), instead of scanning only the immediate
parent schematic. Previously, adding or duplicating a sheet inside a child
schematic could collide with page numbers already used elsewhere in the project.

If the hierarchy contains a reference cycle or an unreadable top-level sheet,
both tools now refuse the write with `conflict`, naming that file, before modifying any file. Callers that relied
on parent-local numbering or expected gaps not to be reused should inspect the
committed `sheet.page` in the tool response or run `renumber_sheet_pages` to
impose depth-first sequential numbering.

### `import_jlcpcb_part` attaches 3D models and reports partial failures (minor release)

`include_3d` still defaults to `false`. Non-boolean values are refused with
`invalid_argument` before downloading or writing anything.

With `include_3d: true`, the importer resolves the model UUID and transform from
EasyEDA's `outline3D` SVGNODE. It prefers STEP payloads with complete Part-21 envelopes, otherwise
converts OBJ to KiCad-scaled VRML (`.wrl`). Both paths require finite OBJ bounds
to establish the model's placement; a STEP-only download is refused rather than
attached at a guessed origin. STEP bytes are preserved, including non-UTF-8 strings. Envelope checks detect incomplete responses;
they are not a full CAD geometry validator. WRL fallback provides mesh
visualization, not a STEP solid for mechanical exports.

Models are saved under `${KIPRJMOD}/3dmodels/<footprint>-<content-hash>.<ext>`
with verified, create-only atomic publication. Identical regular files can be
reused. Conflicting files, directories and symlinks are never overwritten.
The generated footprint receives its converted offset/rotation through the
existing revision-checked `set_footprint_models` writer.

Successful responses include `model_3d.status: "attached"`, `uuid`, `format`,
`kicad_path`, `path`, `offset_mm`, and `rotation_degrees`. An absent model UUID
reports `status: "not_available"` without downloading or publishing a model.

A failed requested 3D stage now returns `isError: true` and `success: false`,
rather than an overall success with a discarded download/write error. Existing
structured `conflict` and `mutation_outcome_uncertain` errors are retained.
`model_3d` reports `status: "error"` or `"uncertain"`, the failing `stage`
(`download`, `prepare`, `publish`, or `attach`), model identity/path when known,
`retry_safe: false`, and recovery guidance. Unclassified writer errors are
conservatively uncertain; they do not prove that nothing changed.

The import is a multi-file operation, not one atomic transaction. Its symbol
and footprint may already have been created when the model stage fails.
`imported` identifies those paths, states that rollback was not attempted, and
reports schematic placement as `"not_attempted"`. A successfully published model
is retained if footprint attachment fails. Inspect the reported library files,
model and footprint before retrying; repair only the incomplete stage rather
than blindly repeating the import or assuming rollback.

### `copperpour init` replaces Claude hooks from other Copperpour executable paths (patch release)

Running `copperpour init` for Claude now replaces existing Copperpour-managed `PreToolUse` hook handlers registered by another `copperpour` or `konnect` executable path (in either current `hook` or legacy `skill` form), rather than appending a second set of hooks alongside them. User-authored neighboring handlers and unrelated commands are preserved.

`copperpour status` and `get_installation_info` correspondingly report `different` (`duplicate_handler`) when a hook from another `copperpour`/`konnect` executable sits beside the current executable's hook. Running `copperpour init` removes the duplicate and restores `current` status. `copperpour uninstall` remains scoped to the current executable's own hook commands.

### Dev-build install markers, `copperpour status`, and guidance drift notices include build commit (patch release)

When Copperpour is built from a Git checkout, so that its build script reads
the commit from `.git/HEAD`, `copperpour init` now writes
`<version>+<8-char-commit>` (for example `0.16.1+f5b12f82`) into
`~/.copperpour/.installed-<client>` instead of the bare crate version.
`copperpour status` and MCP `initialize` guidance drift notices display the
same `<version>+<8-char-commit>` label.

Release builds, whose builders pass the commit in `COPPERPOUR_BUILD_COMMIT`,
and builds without Git metadata (such as Nix) keep the bare `<version>`
label. This distinguishes development builds on the same crate version from
releases and from one another while remaining a valid SemVer build-metadata
string accepted by older `copperpour` binaries. `get_installation_info`'s
`build.version` and `guidance.bundle_version` fields are unchanged.

### `get_installation_info` probes the configured CLI executable (patch release)

For a nonempty `kicad_cli`, `get_installation_info` now uses the same executable
resolution as CLI tools and the schematic viewer. An explicit missing path is
reported in `kicad.cli_path` with `probe_status = "launch_failed"` and a null
version, rather than reporting another installed KiCad. Bare names still use
PATH and installation discovery; an empty value retains installation discovery.

Correct an unusable configured path and restart the server before checking again.
No argument or response-key changes are required.

### Automatic IPC discovery selects the PCB editor socket beside Project Manager (minor release)

When KiCad's Project Manager listens on `api.sock` (answering `GetOpenDocuments` with
`AS_UNHANDLED`) alongside a PCB editor on `api-<pid>.sock`, automatic IPC discovery
(`detect_ipc_endpoint`, used when `ipc_address` and `KICAD_API_SOCKET` are unset) now
probes answering candidates with `GetOpenDocuments(DOCTYPE_PCB)` and selects the unique
PCB editor endpoint instead of refusing as `ambiguous_endpoint` (#87).

When multiple PCB editors are running and discovery remains ambiguous, board-targeted
IPC tools (`update_pcb_from_schematic`, `get_board_info`, `get_board_stackup`, etc.)
probe those candidates in parallel for the exact requested board: a unique holder is
used (when no other candidate is undecided), and multiple holders of the same board are
refused as `ambiguous_target`. Explicitly configured `ipc_address` and
`KICAD_API_SOCKET` values remain authoritative and are never overridden.

### IPC recovery reports per-item create and delete rejections (minor release)

On tools that return shared IPC recovery, look in `recovery.evidence` for the failed command and KiCad's per-item status. `CreateItems` reports `rejected_items` with zero-based `reply_index`, status names, and KiCad's messages, along with `requested_count` and `reported_created_count`. `DeleteItems` reports `rejected_items` with their KIIDs and status names, as well as `reported_deleted_kiids`, `unclassified_kiids` for rows with unknown statuses, and sorted `unreported_kiids` for requested items with no result row. Reported success describes the reply, not persistence. A missing row does not prove KiCad skipped the item.

Use `recovery.mutation_outcome` and `recovery.evidence.rollback` together. The overall outcome stays `unknown`. `not_established` does not rule out partial application. `confirmed` means KiCad acknowledged dropping the named commit, not that Copperpour independently verified the whole operation left the board unchanged. Both use `recovery.cause: "kicad_api_rejection"` and link to [item rejection troubleshooting](TROUBLESHOOTING.md#kicad-rejected-items-during-an-ipc-write). `unconfirmed` returns `ipc_outcome_unknown` and retains the original rejection evidence. Inspect the live board before retrying any unknown outcome. Write, rollback and fallback policy are unchanged.

Tools using the shared live-write path may now return structured JSON instead of plain text for per-item rejections. These include `set_board_size`, `add_board_outline`, `delete_graphics`, `add_mounting_hole`, `add_board_text`, `add_zone`, `add_copper_pour`, and `import_svg_logo`. Continue accepting plain text for other IPC errors. Routing tools using shared IPC recovery may also change from `recovery.cause: "unknown"` to `"kicad_api_rejection"`; use the structured fields rather than matching the old message prefix. `update_pcb_from_schematic` returns structured IPC recovery for these rejections instead of labeling them preflight conflicts.

Delete evidence requires KiCad to send deletion result rows. The empty-reply behavior on KiCad 10 is unchanged, and the deletion evidence tests use simulated replies.

`apply_specctra_ses` also returns structured IPC recovery for item rejections. If compensating deletion fails after the import was published, its item evidence is under `recovery.evidence.compensating_deletion`. A confirmed drop there describes the cleanup commit only; the import outcome is still unknown.

### Verify live PCB readback before reporting success (minor release)

An empty, correctly typed `GetNets` reply still means there are no nets. A reply with a different protobuf type does not.

Deleting a trace, via, or footprint requires a readable inventory of the bound board showing that the original item is gone. An unreadable inventory does not prove absence. A footprint delete sends no write if the requested reference is empty, missing, or ambiguous, or if the inventory has an unreadable footprint reference. A KiCad status that prevents the initial read is retained as evidence in the no-write refusal.

After KiCad acknowledges a write, Copperpour checks the assigned KIID and pose for initial footprint creation, and the original KIID and pose for a single-footprint move. Via placement checks the assigned KIID, position, and net before reporting success. On a net mismatch it requires a readable position and keeps the existing cleanup behavior. Via moves check the original KIID, destination, and observed net. If required readback cannot verify the write, Copperpour returns `ipc_outcome_unknown` with the board and any known item identity. Inspect the live board before retrying.

These checks do not verify via dimensions, footprint children or groups, the subsequent flip or model lookup during placement, batch alignment, or straight-trace creation. Write acknowledgement handling and rollback policy are unchanged.

### Runtime IPC failures return structured `recovery` guidance (minor release)

Non-error health diagnostics (`check_kicad_ui`, `open_project`) that report
`ipc_failure` now include an additive `ipc_failure.recovery` object, and IPC
error responses returned through the shared helpers (`ipc_failure_result`,
`ipc_target_error_result`, `ipc_uncertain_result`, `ipc_recovered_result`,
`ipc_unserved_result`, and `editor_unavailable` IPC boundaries) now include an
additive top-level `recovery` object alongside `message` and `error`.

Each `recovery` object contains:
- `cause`: stable machine-readable cause (`not_configured`, `ambiguous_endpoint`,
  `no_listener`, `access_denied`, `handshake_failed`, `kicad_not_ready`,
  `no_open_documents`, `wrong_document`, `ambiguous_document`,
  `unresolved_document_identities`, `stale_document`, `ipc_outcome_unknown`,
  `ipc_batch_recovered`, `no_pcb_editor_at_endpoint`, `preflight_refusal`, `kicad_api_rejection`, or `unknown` when unclassified);
- `observed` and `evidence`: what was actually observed without guessing from
  message text;
- `mutation_outcome`: `"none"`, `"unchanged"`, or `"unknown"`;
- `retry_safe` and `retry_prerequisites`: `retry_safe` remains `false` whenever
  prerequisites apply or outcome/safety is unknown;
- `next_steps`: ordered steps tagged with `actor` (`"agent"` or `"user"`) and
  optional `tool`;
- `troubleshooting_url`: optional link to `docs/TROUBLESHOOTING.md` when an IPC troubleshooting step applies.

`ipc_failure.kind`, `ipc_failure.message` and `ipc_failure.note` are unchanged,
and so is `error.kind`, with these exceptions:

- `get_board_stackup`, `get_nets_list`, `set_placed_footprint_models` and the
  live-board synchronization behind DRC and zone refill reported an IPC request with an
  unknown outcome, or a dropped and restored batch, as `editor_unavailable`.
  They now report `ipc_outcome_unknown` and `ipc_batch_recovered`, as every
  other IPC caller does, because the board may have changed.
- Tools that returned an IPC failure as plain text with no `error` object
  (`set_footprint_field`, `set_pad_net`, `apply_copper`, `delete_trace`, the
  `pcb_components` and `pcb_routing` IPC tools) now return a structured error:
  `editor_unavailable` when KiCad or its board editor did not answer,
  other failures retain a specific error kind when one applies (for example, `ipc_outcome_unknown` after an accepted write whose verification request fails) or use `handler_error` at the generic boundary. Use `recovery` to distinguish an explicit KiCad rejection, a Copperpour refusal, and an unclassified failure.

### IPC recovery distinguishes Copperpour refusals from KiCad errors (minor release)

A typed Copperpour refusal reports `recovery.cause: "preflight_refusal"` and `mutation_outcome: "none"`. Address the reported problem before retrying. An explicit KiCad error status that is not part of a typed preflight refusal reports `cause: "kicad_api_rejection"` and includes the status in `recovery.evidence.status`. An unclassified failure still reports `cause: "unknown"` and does not say KiCad rejected the request. Neither an error status nor an unclassified error, by itself, proves that the board is unchanged.

Treat `recovery.troubleshooting_url` as optional. It is omitted when IPC troubleshooting would not address the failure. Existing editor, transport and uncertain-outcome diagnostics still include their applicable links. If a KiCad status prevents the placement copper check from completing, the existing `plan_blocked` error includes that status in `recovery.evidence.status`; no placement was written. A write whose verification request fails now reports `ipc_outcome_unknown` on the affected trace, via and footprint paths. No tool arguments changed.

### `launch_kicad_ui(wait_ready)` re-probes and IPC discovery backs off dead sockets (minor release)

`launch_kicad_ui` with `wait_ready: true` previously resolved `ipc_endpoint()` once
before its polling loop. When Copperpour was started before KiCad (unresolved startup
endpoint), the wait loop kept polling the empty address until timeout even after the
launched KiCad created its socket.

Two runtime behaviors change:

- `launch_kicad_ui` now resets any active ping backoff after spawning
  KiCad, and with `wait_ready: true` re-resolves the IPC endpoint on each 500 ms
  poll iteration, so it observes the socket created by the launched KiCad without
  restarting Copperpour.
- IPC rediscovery probes on `ToolContext` are now serialized. When several candidate
  sockets exist and none can be chosen (`Ambiguous`), the same set is re-pinged with
  bounded exponential backoff (250 ms doubling up to 2 s); a changed set, a found
  endpoint, `open_board`'s selection or a KiCad launch probes at once. No socket or
  a single one needs no ping and is never backed off, so a KiCad started after
  Copperpour is seen on the next call.

Explicitly configured `ipc_address` and `KICAD_API_SOCKET` values remain authoritative
and never trigger discovery or backoff. No tool arguments or response schemas changed.

### A detected KiCad socket is looked for again on every IPC call (minor release)

When `ipc_address` is not configured and `KICAD_API_SOCKET` is unset, the
server used to detect KiCad's socket once at startup and keep that address for
its whole life. It now looks again on every IPC call, reading file metadata,
so KiCad started or restarted after Copperpour is found without restarting the
server. On Linux and macOS the search also takes every `api-<pid>.sock` beside
`api.sock` whose process is running and that passes the same ownership check,
which is where KiCad 10 listens when a stale `api.lock` blocks `api.sock`.
When more than one socket qualifies, the one that answers an NNG Ping is used;
if not exactly one answers, none is adopted and the "not configured" error and
the startup log list every candidate. That holds on every call: the address
found at startup is never used in its place, and `open_project` then reports
an empty `ipc_address`. Telling several candidates apart costs one Ping each
before the call's own request, each bounded by the 30 s reply timeout, and a
candidate that times out counts as not answering. A configured or `KICAD_API_SOCKET`
address is never replaced. `get_installation_info` reports the address the
calls dial now (`get-installation-info-ipc-endpoint.md`).

### JLCPCB export preserves unserved board binding reasons (minor release)

When `GetOpenDocuments` returns `AS_UNHANDLED` or `AS_UNIMPLEMENTED`, `export_manufacturing_package` with JLCPCB assembly and `generate_jlcpcb_order_link` now report `editor_unavailable` with `recovery.mutation_outcome: "none"` instead of a generic `handler_error`. Neither refusal starts an export. Tool arguments and successful responses are unchanged.

`AS_UNHANDLED` reports `no_pcb_editor_at_endpoint`. `AS_UNIMPLEMENTED` does not establish whether a PCB editor is open. The shared binding formatter includes both statuses in `recovery.evidence.status`, including for other callers that already returned these refusals. The export message now identifies the binding problem and says that no package was exported or uploaded. `error.reason` no longer has the `native_midpoint_unavailable:` prefix for these two cases.

### CLI-backed tools report signal termination (patch release)

On Unix, when a signal kills `kicad-cli`, the failure message reports the signal instead of `exited with -1`. The error kind, diagnostic output and messages for ordinary exit codes are unchanged. Use `isError` and `error.kind` where present, and keep checking tool-specific warnings for incomplete results.

### The `konnect` executable is gone (minor release)

This completes the removal that "Renamed to Copperpour" announced.
Source builds, the standalone archives and the Nix flake no longer include
`konnect`, the shim that ran the `copperpour` beside it, and the flake drops its
`konnect` package and app. An MCP client configuration or hook that starts
`konnect` must name `copperpour` (`copperpour.exe` on Windows) instead. An
archive unpacked over an older one leaves the old `konnect` in place: delete it,
or it keeps such configurations working until the next clean install. A Nix
profile that installed `#konnect` needs `nix profile remove` and an install of
`#copperpour`. The PCM package never shipped it. `copperpour init` still replaces the Claude hooks an
install through the alias wrote, `uninstall` still removes them, and `status`
still reports them as `alias_handler`
([#296](https://github.com/Copperpour/Copperpour/issues/296)).

### `launch_kicad_ui` takes `display`; KiCad health messages name dialogs and `enable_server` (minor release)

`launch_kicad_ui` accepts an optional `display`, a local X display such as
`":0"` or `":1.0"`. KiCad starts with that `DISPLAY`, `GDK_BACKEND=x11`, and
without `WAYLAND_DISPLAY`. Any other value, a remote `host:N` display among
them, is refused as `invalid_argument`, and so is any value on Windows and
macOS. When KiCad exits during startup and the server has neither
`DISPLAY` nor `WAYLAND_DISPLAY`, the error adds a line saying so, and
`launch_kicad_ui` adds that `display` fixes it. The browser viewer's
`POST /open-in-kicad` `503` body adds the same line, and so does
`open_schematic_viewer`'s `browser_launch_error` when the opener failed (not
when it timed out).

When KiCad answers `AS_NOT_READY`, `ipc_failure` (from `check_kicad_ui` and
`open_project`) carries a `note` saying it is still starting or held by a
modal dialog. `launch_kicad_ui` returns that `note` in place of "IPC not yet
responsive" when its wait ends that way. The `no_listener` message names
`api.enable_server` in `kicad_common.json`.

From an SSH session, pass `display`. Treat a lasting `AS_NOT_READY` as a dialog
to close, not a start to wait for.

### `list_custom_rules` (minor release)

A new `verification` tool lists the rules in the board's sibling `.kicad_dru`
custom rules file: `list_custom_rules(board)`. `set_custom_rule` and
`delete_custom_rule` write the file, and `get_design_rules` reads only the
`.kicad_pro`, so until now no tool read it
([#685](https://github.com/Copperpour/Copperpour/issues/685)).

Each rule comes in file order with its `name`, its `line` and its `text`, from
its `(` to its `)` as written. The rules are those `set_custom_rule`'s check of
the file reads, the reading both writers use to find a rule by name, and
`faults` gives what the check finds; kicad-cli drops a rules file it cannot
parse. A fault the check cannot read past, such as a rule never closed, hides
the rules after it; a string left open, or a text variable, which KiCad expands
from the board and the check does not, hides them all. A rule with no name is
not listed; its fault gives its line. kicad-cli is not run, so the property
names the rules use come back unchecked in `unchecked_properties`. The
response also gives `rules_file` and `count`; a board with no rules file gives
`exists: false` and no rules. The tool changes no design file.

No existing tool's arguments or responses change.

### Live placement carries pad properties, zone settings and reference points, and reports `not_carried` (minor release)

Live IPC footprint placement (`place_component`, `place_component_array`, `duplicate_component`, `add_mounting_hole`, `repair_corrupted_footprints`, and added footprints in `update_pcb_from_schematic`) now carries pad zone connections, thermal relief settings, and (on KiCad 10.0.7+) pad fabrication properties and reference points.

When a library footprint includes clauses or children that typed IPC placement cannot carry (or requires KiCad 10.0.7+ on an older KiCad), placement still succeeds (`isError: false`) and reports the omitted items:

- Placement and repair tools include a non-empty `not_carried` array of strings in the JSON response.
- `update_pcb_from_schematic` emits non-blocking `not_carried` entries in `diagnostics`, replacing `pad_properties_not_carried`.

### Live placement and Update PCB carry pad and footprint solder margins (patch release)

[#723](https://github.com/Copperpour/Copperpour/issues/723):

- **Now carried:** a library footprint's own `solder_mask_margin`, `solder_paste_margin` and `solder_paste_margin_ratio` (or the older `solder_paste_ratio`), and each pad's own, by `place_component`, `place_component_array`, `duplicate_component` and `add_mounting_hole` while the board is open in KiCad, and by `update_pcb_from_schematic` when it adds a part. `repair_corrupted_footprints` gives the pads it rebuilds their library margins and keeps the board's footprint margins, as before. Before, the board's values applied and each clause was listed in `not_carried`.
- **No longer in `not_carried`:** those clauses.
- **Now refused:** a margin clause that is not one number, which KiCad's parser does not load either, refuses the footprint in each of these tools, as a malformed `zone_connect` does; Update PCB reports it as `unsupported_library_footprint`. Before, it was listed in `not_carried`.

### `load_toolset` no longer repeats the tools of a toolset that is already loaded (minor release)

Loading a toolset that is already loaded used to return every one of its tools
with its description again. Now the single-name form adds
`"already_loaded": true` and returns `tools` as an empty array, and the array
form lists such toolsets in a new `already_loaded` array and leaves their tools
out of `tools`. `loaded` and `tools_added` keep their meaning: `tools_added`
still counts the tools of every toolset named in `loaded`.

A caller that read tool descriptions from a repeated `load_toolset` result
should take them from `tools/list`, where a loaded toolset's tools already are.

### `load_toolset` returns a `hint` (patch release)

A `load_toolset` reply that adds tools now carries a `hint` string: if the client
still rejects the new tools as unknown, it caches its first `tools/list`, and
`"eager_toolsets": true` plus a client restart makes them callable. A reply that
loads nothing new has no `hint`. Callers that ignore unknown keys need no change.

### `validate_for_manufacturing` and `export_manufacturing_package` put the verdict first and bound their lists (minor release)

Both responses had their keys sorted, which put `validate_for_manufacturing`'s
`verdict` after every issue and the package's `summary` and `warnings` after
its placement evidence. Both grew with the board: one `issues` entry per DRC
error, and the JLCPCB placement evidence with an entry per placed part, carried
twice ([#69](https://github.com/Copperpour/Copperpour/issues/69)).

`validate_for_manufacturing`'s keys now come in this order: `verdict`,
`summary`, `fab_house`, `board_info`, `drc`, `issues_count`, `issues_shown`,
`issues_truncated`, then `issues`. `issues` holds the first `limit`, 50 unless
the call names another; `issues_count`, the verdict and `summary` cover them
all. The issues that are not a single DRC error, such as a DRC category
kicad-cli did not report, now come before the DRC errors, so the bound cannot
hide them. `output` names a file to receive the whole response, every issue
listed, as `run_drc` writes its report. A path that is the board, a directory,
or under something that is not a directory is refused before the board is
read; a write that fails after that check fails the call.

`export_manufacturing_package`'s keys now come in this order: `complete`,
`summary`, `warnings`, `next_steps`, `fab_house`, `output_dir`, `files`,
`files_generated`, `gerber_layers`, `position_units`, `position_side`,
`board_source`, `project_settings_source`, then `placement_orientation`. For a
JLCPCB assembly, the whole placement evidence, the object `placement_orientation`
held, is written to `CPL-<project>.orientation.json` beside the CPL. It is not
in `files`, which lists what to upload; a failed write is a warning, and the
package is incomplete. The file stays in `output_dir` with the other outputs,
and nothing removes it: a later export into the same directory replaces it
only when it writes evidence again, so with another fab house, without
assembly, or after a failed write, an earlier file stays there unnamed. Export
into a fresh directory, as for the CPL and BOM.

`placement_orientation` now holds `status`, `physical_validation`, `note`,
`evidence_path` (that file's path, null when it was not written),
`geometry_count`, `unmatched_footprints_count`, `unverified_footprints_count`,
`applied_corrections_count`, `applied_corrections_shown`,
`applied_corrections_truncated`, `policies`, and the first `limit`
`applied_corrections`, 50 unless the call names another. Read `geometry`,
`unmatched_footprints` and `unverified_footprints` from the file; `warnings`
still names every part they call to review. The pick-and-place entry of
`files_generated` no longer carries its own copy of `placement_orientation`.

`generate_jlcpcb_order_link` repeats the package's `placement_orientation`
without `evidence_path`, since its package is written to a temporary directory
removed when the call returns. Run `export_manufacturing_package` for the file.
A failed evidence write leaves its package incomplete, which it refuses to
upload, as it refuses any incomplete package. It takes no `limit`, and repeats
the first 50 applied corrections.

`validate_for_manufacturing` and `export_manufacturing_package` take `limit` as
`run_drc` does: a non-negative integer, `0` for counts only.

### `modify_trace` changes the track in place (patch release)

`modify_trace` now updates the track it names, so the track keeps its UUID and
`modified_uuid` names a track that is still on the board, and the change is one
KiCad undo step ([#366](https://github.com/Copperpour/Copperpour/issues/366)).
It used to delete the track and create a new one with a new UUID; when KiCad
refused the new one, the old track was already gone.

It now refuses, with the board unchanged, when the UUID is not a trace segment
on the board (`stale_target`; it used to delete whatever item had that UUID),
when the board has no net named `net_name` (`invalid_argument` on `net_name`),
when the board has no such copper layer (`invalid_argument` on `layer`), and
when `width` is not greater than zero (`invalid_argument` on `width`; it used to
be sent to KiCad). If KiCad accepts the update but the track does not read back
as sent, the answer is `ipc_outcome_unknown`: inspect the live board before
retrying.

### `move_schematic_component` accepts `unit` (minor release)

`move_schematic_component` moved the lowest-numbered unit of a component to
`x`, `y` and translated every other placed unit by the same delta, so one unit
of a multi-unit symbol could not be repositioned alone
([#44](https://github.com/Copperpour/Copperpour/issues/44)). The new optional
`unit` moves only that placed unit to `x`, `y`; every other unit stays where the
file has it, and the saved-file readback holds each of them to that. A `unit`
the component has no placement for is refused as `invalid_argument` with the
placed units named, before anything is written. A unit carried by more than one
placement is refused as `ambiguous_target`, as every component edit already
refuses it.

Calls without `unit` behave as before. With `unit`, `moved_units` is 1; the
moved unit's new position is its entry in `placements`, which still lists every
unit. As in every component tool, the top-level `x` and `y` describe the
lowest-numbered unit.

### `move_schematic_objects_between_sheets` moves objects between sheets (minor release)

`move_schematic_objects_between_sheets` is a new tool in `sch_hierarchy`. It moves
UUID-selected symbols, wires, junctions, local and global labels, no-connect flags, text
and text boxes from one sheet of a saved project to another, offset by `offset_x_mm` and
`offset_y_mm`. Each sheet must be placed only once. Symbol and pin UUIDs, references, unit
membership, properties and footprint assignments don't change. Instance paths change to
the destination sheet.

- It defaults to a dry run. To apply, pass the dry run's `plan_revision` as
  `expected_plan_revision`. A missing revision is `invalid_argument`. Apply rebuilds and
  checks the plan again, so failed validation can return `plan_blocked`. If the plan
  revision no longer matches, including because the verification result changed, apply
  returns `stale_target`. None of these writes anything.
- Without `kicad-cli`, a dry run returns the plan with `verification.status: "not_run"`
  and apply refuses with `plan_blocked`. A check that can't be read is a refusal, not a
  pass.
- The two sheets may sit under different top-level schematics of one project. A sheet path
  is the top-level instance UUID followed by child sheet-symbol UUIDs; use the
  project-declared top-level UUID. A lone top-level sheet whose declared UUID differs from
  its file's UUID is refused. Projects with several top-level schematics need KiCad 10.0.7
  or newer.
- It doesn't write the PCB. It refuses a move that would leave a footprint path stale,
  reuse a path or net name the PCB already has, change an effective netclass or inherited
  simulation exclusion, or need dependent net names edited. A net rename is also refused
  when the project has a netclass pattern other than `*`, because Copperpour can't prove
  the patterns still match, or custom PCB rules, because the schematic checks don't
  evaluate them.
- It checks every project file it read, and that files it expects to be missing still are,
  before it writes and again during recovery.
- A failure before the journal is written is a refusal and changes nothing:
  `invalid_argument`, `stale_target`, `unsafe_file_fallback`, `conflict` or
  `plan_blocked`. An inspected older unfinished journal is a `conflict` that names it. A
  failure after that is `mutation_outcome_uncertain`. It names the journal and, when
  available, the file where the write stopped, or, if the move finished but reading it
  back didn't match, the transaction ID. Run `copperpour transaction status` on the
  project directory, and `copperpour transaction recover` only if a journal remains.
  Recovery checks that each sheet matches its contents before or after the move, writes
  only sheets still in their before state, and requires the other read files unchanged,
  expected-missing files still missing and no KiCad editor lock present.
- Its journals record files that must stay missing, so recovering one needs a Copperpour
  version that reads version 2 journals. Recover any pending journal before downgrading.

See [cross-sheet transfer][move-objects-guide] for the refusals and the recovery steps.

[move-objects-guide]:
  https://github.com/Copperpour/Copperpour/blob/main/docs/CROSS_SHEET_TRANSFER.md

### Native Specctra export no longer runs Rust-only geometry checks first (minor release)

`export_specctra_dsn` keeps `native_bridge_mode: "disable"` as the Rust-only
default. All modes first validate the stable live IPC snapshot and shared
reverse-manifest/import requirements. On KiCad 10, `require` then attempts the
authenticated native bridge and refuses with a native-path reason if unavailable
or semantically invalid, without running or falling back to the Rust writer.
`prefer` also attempts native first; it uses Rust only if native is unavailable
or invalid, and only if Rust-specific checks pass. A refused fallback reports
the native diagnostic as well as the Rust reason.

The native correlator now uses identities built directly from the validated
snapshot model. The Rust writer alone requires a single closed outline of
Edge.Cuts lines and circular arcs (flattened within `max_error`). KiCad-native
circular Edge.Cuts cutouts can therefore export through `prefer`/`require`.
Native output is still checked against components, pads, nets, layers/types,
routing classes/vias and planes, and the live source revision is rechecked after
receiving a native DSN. Source/hash binding, non-replacing paired publication
and SES validation/apply are preserved.

The native manifest’s `supported_profile.outline` now truthfully labels a
KiCad-native boundary rather than Rust flattening. Manifest schema 4 and older
supported schemas remain readable; this is a label change, not a schema change.
Existing method strings, counts, paths and response keys remain unchanged.

Shared restrictions still apply: representable SMD and all-copper through-hole
pads (including the current per-layer geometry limitation), supported copper stack and zones, locked-routing
inventory, complete effective rules, no rule areas and no custom rules. The
`.kicad_dru` presence refusal now names its SES-import reason explicitly; #75 owns
future custom-rule support. This does not add KiCad 11 native export, repeated-pad
native adoption (#386), or relax existing native parser limitations (#98).
Native export remains an explicit opt-in through the KiCad 10 legacy plugin.

### `get_teardrop_settings` and `set_teardrop_settings` read and set native pad and via teardrops (minor release)

Two new tools in the `pcb_copper` toolset work on KiCad's own pad and via teardrop settings on the board open in KiCad ([#555](https://github.com/Copperpour/Copperpour/issues/555)). Both need KiCad 10.0.7 or newer, read from the bound editor; older or unknown versions get `unsupported_capability` before anything is read or written.

- `get_teardrop_settings(board, references?, nets?, kinds?, limit?)` lists each pad and via with its UUID, reference, pad number, net, position and settings, plus the board's teardrop zones by net and `legacy_teardrops`. `references` selects pads only. `total` and `truncated` say when `limit` cut the list.
- `set_teardrop_settings(board, targets, settings, refill_zones?, dry_run?)` changes the settings of the selected pads and vias in one KiCad undo step, without saving. `targets` is the union of `pads` (`{reference, pad_number}` or `{uuid}`), `vias` (UUIDs), `references` (their pads), `nets` (pads and vias), `all_pads` and `all_vias`; a selector that matches nothing refuses the whole call. `settings` takes `enabled`, `curved_edges`, `allow_multiple_track_segments`, `prefer_zone_connection`, `max_length_mm` and `max_width_mm` (`null` for no limit), `best_length_ratio` (0.2 to 2), `best_width_ratio` (0.6 to 1) and `max_track_width_ratio` (0 to 1); omitted fields keep their value.

KiCad rebuilds the edited items' teardrops in the same undo step. `refill_zones` defaults to `false`; set it to request a board-wide refill afterwards. The response reports `targets` and `verified_changes` from settings readback separately from `copper.commit` and `copper.refill`. The latter describes teardrop copper observed after the refill request once the board accepts reads; `completion_verified: false` means that observation does not prove the queued fill finished. If the refill request or subsequent read fails, the error retains the confirmed settings and commit evidence under `applied`.

Boards in legacy teardrop mode, and pads of a footprint that owns groups, are refused with `plan_blocked` and nothing written: pads are written inside their whole footprint, which would drop such a group.

### Net queries refuse a name nothing on the sheet spells (patch release)

`get_net_connections`, `get_net_connectivity` and `get_net_components` now
return a structured `invalid_argument` error on `net` when no label or power
symbol on the sheet spells the name asked for. Previously they answered it as a
net with nothing on it: no pins, labels, wires or components, and no error.
Where a name on the sheet differs only in case, or by the sheet path KiCad's
netlist puts before a local label's name (`/SDA` for `SDA`), the reason offers
it. A net no label or power symbol names has no name these tools take; reach it
with `get_connected_items` or `trace_from_point`. Arguments, and the responses
for a name on the sheet, are unchanged. Issue:
[#101](https://github.com/Copperpour/Copperpour/issues/101).

### Net queries report each label's uuid (patch release)

`get_net_connections`, `get_net_connectivity`, `get_connected_items` and
`trace_from_point` now add `uuid` to each net, global or hierarchical label
they return, the UUID `list_schematic_labels` lists and `batch_delete` takes.
An entry of type `PowerSymbol` has no `uuid`: it stands for a power symbol's
pin, and the symbol's own UUID would delete the symbol. `get_net_connectivity`'s
wires also carry `uuid`, as `get_connected_items`' wires and
`list_schematic_wires` do. Every existing field is unchanged. Issue:
[#93](https://github.com/Copperpour/Copperpour/issues/93).

### Schematic placement and rotation normalize orientation to KiCad's canonical pair (patch release)

`add_schematic_component`, `batch_place_components`, `add_power_symbol`, and `rotate_schematic_component` now normalize each symbol's `(rotation, mirror)` pair to the canonical form eeschema writes (`180° x` -> `0° y`, `180° y` -> `0° x`, `90° y` -> `270° x`, `270° y` -> `90° x`, and quarter-turn angles folded into `[0, 360)`), matching `mirror_schematic_component`.

The drawn body, pins, and field text are unchanged, and KiCad's next save no longer rewrites the stored pair. Callers that chain `rotate_schematic_component` should read the stored `rotation`, `mirror_x`, and `mirror_y` from the tool response rather than assuming the requested pair was stored verbatim.

### New tool `open_board` in `verification` (minor release)

`open_board(board, display?, timeout_seconds?)` opens a `.kicad_pcb` in
KiCad's PCB editor and waits until a KiCad IPC endpoint reports that exact
board, as asked on [#23](https://github.com/Copperpour/Copperpour/issues/23).

- **Looks first:** every endpoint detection chooses among, or the configured
  one alone, is asked for its open documents and then a read of the board.
  One holding the board is used, and no editor is started.
- **Starts:** otherwise `pcbnew <board>` of the KiCad installation Copperpour
  resolves, and waits for it. `kicad -f pcb` is not used: it exits on a
  segmentation fault in KiCad 10.0.8.
- **Then:** when several sockets answer, as a Project Manager beside a PCB
  editor does, the calls that follow use the one the last `open_board` found
  holding its board, while it is among them; `get_installation_info` reports
  it as `source: "selected_by_open_board"`.
- **Answer:** `requested_board`, `requested_open`, `launched`, `ipc_address`,
  `timed_out`, `timeout_seconds`, `elapsed_ms` and `endpoints`, each with
  `ipc_address`, `requested_open` and `error`; a `note` when none reported
  the board in time.
- **No editor is started** while an endpoint answers `AS_NOT_READY` or gives
  no clear answer (a request timed out, or a reply that does not parse), lists
  the board without serving a read of it, or has a request still running;
  while KiCad's lock beside the board is present or cannot be checked,
  refused as `conflict` with the lock in `paths`; or when a configured
  `ipc_address` or `KICAD_API_SOCKET` answers without the board or is not
  KiCad's own socket, refused as `editor_unavailable`. Each says what to do
  instead.
- **Two endpoints holding the board:** refused as `ambiguous_target`, the
  board as `target` and the endpoints as `candidates`; neither is used.
- **Windows:** detection looks at the default pipe alone, so an editor started
  beside a running KiCad is not found there, and the call times out.

### A pin on a net no label names reports KiCad's name for that net (patch release)

`get_component_nets`, `get_pin_connections` and `get_pin_net_name` answered
`net: null` for a pin on a net that no label, power symbol or sheet pin names,
the answer they give a pin on nothing. They now give the name KiCad's netlist
gives that net after one of its pins, such as `Net-(R1-Pad2)`, `Net-(U1-VIN)`
or `Net-(U2A-+)`, `unconnected-(…)` when a no-connect flag is on it, and a
hidden `power_in` pin's own name, as KiCad 10.0.8 does, whose unannotated
pins drive their nets. `null` is left for a pin KiCad nets alone, for a pin
whose net a sheet pin carries to the sheet below, and for a pin on a net KiCad
names after an unannotated symbol's pin, whose name carries a hash of that
symbol's UUID. A name a label
gives is unchanged, and the tools that take a net by name still take only
those. Issue: [#618](https://github.com/Copperpour/Copperpour/issues/618).

### `place_component` places Reference and Value as the library has them (patch release)

Placed live, a footprint's Reference and Value fields were built without the
library's text style: no stroke width, a line spacing of 0, not kept upright,
both on the silkscreen, and the Value hidden
([#157](https://github.com/Copperpour/Copperpour/issues/157)). They now carry
the library's layer, visibility, font, stroke, line spacing, justification and
keep-upright, placed as `update_pcb_from_schematic` places the footprints it
adds.

A library footprint whose properties cannot be read, such as one that writes
a property twice, is still placed with the default fields, and the response
then has a `warning` saying so. Placement into a closed board file is
unchanged.

### Placed symbols take the library symbol's exclusions (patch release)

`add_schematic_component`, `batch_place_components`, `apply_template`,
`add_power_symbol` and `batch_add_power_symbol` copy the library symbol's
`exclude_from_sim`, `in_bom`, `on_board` and `in_pos_files` onto the symbol
they place, as eeschema does. A `Mechanical:MountingHole`, `(in_bom no)` in
KiCad's library, is now placed out of the BOM; it used to be placed with
`(in_bom yes)`. A library symbol that sets all four, as KiCad 10 writes them,
now also gives its placed symbol `(exclude_from_sim …)` and `(in_pos_files …)`.
A flag the library omits keeps its default. Issue:
[#124](https://github.com/Copperpour/Copperpour/issues/124).

### Live placement gives a footprint its library's Datasheet, Description and custom properties (patch release)

`place_component`, `place_component_array`, `duplicate_component` and `add_mounting_hole` (with a library footprint), placing while the board is open in KiCad, now give the footprint every field its library footprint has: Datasheet and Description where the library has them, and every custom property, such as `KiLib_Generator`. They are placed as `update_pcb_from_schematic` places them on the footprints it adds. Before, these fields were left out without saying so, and a library refresh dry run right after placing reported `metadata` changed.

When the library's properties cannot be read, the part is still placed with default Reference and Value fields, and the existing warning and `not_carried` entry now also say that Datasheet, Description and custom properties were left out. Tool inputs and response fields are unchanged; closed-board placement already copied the whole library footprint. Callers need not change their calls.

### Placement refuses a numbered designator already in use (minor release)

`add_schematic_component`, `batch_place_components` and `apply_template` wrote a
placement under a numbered designator that another placement of the project
already held, on the same sheet or on another sheet of the hierarchy, and
reported success. eeschema's annotation check reports the pair as duplicate
items, and `kicad-cli sch export netlist` warns that the schematic has
annotation errors.

Such a placement is now refused as `invalid_argument` on `reference`, or on
`ref_start` for `apply_template`, naming the placements that hold the
designator (three, and a count of any more), and nothing is written for it.
Only the other units of one multi-unit part, with one value, share a
designator, as `annotate_schematic` keeps one; this also refuses units of two
different parts with one value and unit count, which eeschema does not report.
An unannotated designator (`R?`, the default) is never refused.
`batch_place_components` refuses only that entry, an earlier entry of the same
batch counting as a holder, and places the others; `apply_template` refuses the
whole call. Omit the reference, or give one no placement holds.
`apply_template` with `ref_start` left out still numbers from one above the
highest number on its own sheet, so on a sheet of a hierarchy it can now be
refused; give a `ref_start` no placement holds.

The other sheets are read as `add_power_symbol` reads them for its numbers; a
sheet no project owns is checked against itself alone. A sheet file that could
not be read is named in `other_sheets_unreadable` in the reply of a call that
places, present only then, and its designators were not checked. A placement
on a sheet placed more than once holds its designator once, though each
instance record carries it, as before. Issue:
[#615](https://github.com/Copperpour/Copperpour/issues/615).

### Power symbols take the library's reference prefix, so `PWR_FLAG` is `#FLG` (patch release)

`add_power_symbol` and `batch_add_power_symbol` gave every symbol they placed a
`#PWR` designator. KiCad's `power:PWR_FLAG` has the `Reference` `#FLG`, and
eeschema numbers `#FLG01`, `#FLG02`, … apart from `#PWR`, so a flag disagreed
with the library definition the tool had just embedded and used up a `#PWR`
number.

The prefix is now the embedded library symbol's `Reference`, as eeschema takes
it when it places a symbol, and each prefix is numbered on its own: the lowest
number free among that prefix's designators across the hierarchy. A
`PWR_FLAG` gets `#FLG01` and a `GND` placed after it still gets `#PWR01`. A
library symbol with no `Reference` prefix still gets `#PWR`. Flags already
placed as `#PWR` are left as they are, and their numbers stay held in the
`#PWR` series. Issue:
[#110](https://github.com/Copperpour/Copperpour/issues/110).

### Power symbols are numbered across the whole hierarchy (minor release)

`add_power_symbol` and `batch_add_power_symbol` gave a new `#PWR` the lowest
number free on the one sheet file, so a number already held on another sheet of
the project was issued again, and a sheet placed more than once got the same
designator on every instance. eeschema checks annotation over the whole
hierarchy, power symbols included: the netlist export warns that the schematic
has annotation errors.

The number is now the lowest free among every `#PWR` this sheet holds and the
project's instance records on every other sheet file of the hierarchy, read as
`annotate_schematic` reads them. Each instance of a sheet placed more than once
gets its own number, in hierarchy order as eeschema numbers its pages, and the
`Reference` property carries the one eeschema saves for that file, the record
of its first instance in page order, so the lowest. A compact reply gives that
property; the per-instance numbers are in the file and in the `verbose` reply's
`instance_references`. A batch numbers each symbol after the previous one.

A sheet no project owns is numbered against itself alone, as before. The reply
now has `other_sheets_consulted` and `other_sheets_unreadable`, the keys
`annotate_schematic` uses. A sheet file that could not be read is named in
`other_sheets_unreadable`, and its numbers were not seen. When the hierarchy's
page order could not be loaded, the file it stopped at is named there too, the
other sheets' numbers are still taken, and the instance paths are numbered in
sorted path order instead of page order. Issue:
[#505](https://github.com/Copperpour/Copperpour/issues/505).

### A failed readback after a write is `mutation_outcome_uncertain` (patch release)

A file tool whose write replaced the file, but whose readback then found
something else there (another program saved it in between), now answers
`mutation_outcome_uncertain` with the tool's name as `operation`. It used to
answer as if nothing had been written: `conflict` from `set_footprint_metadata`,
`set_footprint_graphics`, `set_footprint_models` and `copy_routing_pattern`,
`stale_target` from `delete_schematic_component`, `batch_delete`,
`batch_delete_schematic_components`, `enrich_datasheets` and `fix_connectivity`,
and a plain or `handler_error` message, "write conflict: … changed since it was
read", from the others.

`conflict` and `stale_target` now mean nothing was written, so a retry is safe.
On `mutation_outcome_uncertain`, reload the file and inspect it before retrying.

### `update_footprints_from_library` keeps field text and fabrication attributes by default (minor release)

A refresh used to write the library's Datasheet, Description and custom
property text over the placed footprint's, and the library's mounting type and
BOM and position-file exclusions over its attributes. It now keeps them, as
KiCad's Update Footprints from Library dialog does by default
(`dialog_exchange_footprints.cpp`, update mode), and offers two optional
booleans beside `reset_text_sizes_and_styles` and `reset_text_positions`, each
mapped onto one of the dialog's checkboxes:

- `reset_text_content` ("Update text content") gives Datasheet, Description
  and each custom property the library also has the library's text.
- `reset_fabrication_attributes` ("Update fabrication attributes") gives the
  footprint the library's mounting type and BOM and position-file exclusions.

Both are `false` by default. DNP and "not in schematic" are kept either way,
as before. Custom properties the library has still take the library's
position, layer and style; only their text is kept.

What a dry run plans changes: a footprint that differs from its library only
in that text or those attributes is now `unchanged`, so its plan revision
differs too. A caller that relied on a refresh setting them back passes
`reset_text_content: true` and `reset_fabrication_attributes: true`. An unset
flag is left out of the plan revision, so calls that set neither keep their
revision inputs.

### `update_footprints_from_library` carries solder margins and takes `reset_clearance_overrides` (minor release)

[#723](https://github.com/Copperpour/Copperpour/issues/723):

- **Now carried:** a library footprint's own `solder_mask_margin`, `solder_paste_margin` and `solder_paste_margin_ratio` (or the older `solder_paste_ratio`), and each pad's own, by `update_footprints_from_library`, which refused such a footprint by name ("pad clause 'solder_mask_margin' is not supported by typed library refresh"), and by `update_pcb_from_schematic` when it replaces a footprint.
- **Pads:** a refreshed pad takes its library pad's margins, as KiCad replaces every pad, so a pad whose margins differ plans `pads`.
- **New argument:** `reset_clearance_overrides`, a boolean, `false` by default like the other reset flags, is KiCad's "Update/reset clearance overrides", which KiCad's dialog checks by default. Set, it gives each footprint the library's own clearance, zone connection, solder mask and paste margins and solder mask bridge setting; the refresh refuses a library footprint with its own clearance or zone connection, so those two become none and inherited. A footprint whose clearance, zone connection or margins change plans the new `changed_domains` value `clearance_overrides`. Left unset, it is left out of the plan revision.
- **Changed by default:** a refresh keeps the placed footprint's solder mask bridge setting unless `reset_clearance_overrides` is set, as KiCad does with the option unchecked. Before, it took the library's and planned `attributes`.
- **What to do:** to refresh as KiCad's dialog does by default, pass `reset_clearance_overrides: true`. It takes the library's bridge setting, as a refresh did before, and also its clearance, zone connection and margins, which a refresh kept before; no argument takes the one without the other.

### New tool `rename_footprint` in `library_maintenance` (minor release)

`rename_footprint(library_path, footprint_name, new_name)` renames a footprint
in its `.pretty` library, as KiCad's footprint editor does, and as agreed on
[#633](https://github.com/Copperpour/Copperpour/issues/633).

- **Write:** `new_name.kicad_mod` holds the footprint with the new name in its
  header, and the Value changed when it equals the old name; then
  `footprint_name.kicad_mod` is removed. Nothing else in the file changes. A
  rename that changes only the case renames the one file, then rewrites it.
- **Refused** as `invalid_argument` on `new_name`, with nothing written: a name
  already in the library, or one that differs from a footprint in the library
  only in case; an empty name, one with spaces at either end, or one with a
  character KiCad does not accept in a footprint name (`% $ < > " \ / :`, tabs
  or line breaks); on Windows also `* ? |` and device names such as `CON` or
  `NUL`. `footprint_name` not in the library is refused on `footprint_name`. A
  path that is not a `.pretty` directory is a handler error; a missing one is
  `file_not_found`.
- **Concurrent change:** if the old file changes before it is removed, the new
  file is removed again and the call answers `conflict`; in a case-only
  rename, the file gets its old name back. A rename interrupted after writing
  the new file, or a case-only one interrupted after renaming the file, is
  finished by the next call (`finished_earlier_rename`), with the same `value`
  as an uninterrupted rename.
- **Answer:** `previous_name`, `name`, `footprint_path`, `value` (`previous`
  and `current`) when the Value changed, and `kept_references`: symbols'
  Footprint fields and footprints placed on boards keep the old library id.

### New tool `rename_symbol` in `library_maintenance` (minor release)

`rename_symbol(library_path, symbol_name, new_name)` renames a symbol in its
`.kicad_sym` library, as KiCad's symbol editor does, and as agreed on
[#634](https://github.com/Copperpour/Copperpour/issues/634).

- **Write:** the symbol and its unit blocks (`NAME_<unit>_<body style>`) take
  the new name, symbols derived from it extend the new name, and its Value
  changes when it equals the old name. The name is stored as KiCad stores it
  from its rename dialog: `\ < > : "` escaped as `{backslash}`, `{lt}`,
  `{gt}`, `{colon}`, `{dblquote}`, line breaks dropped. A library in KiCad's
  save order (inheritance depth, then name) keeps it: the symbol moves to its
  place. A library in another order keeps that order.
- **Refused** as `invalid_argument` on `new_name`, with nothing written: a
  name already in the library, the symbol's own name, an empty name, one with
  spaces at either end, or one with a tab. `symbol_name` not in the library is
  refused on `symbol_name`. A file that is not a `.kicad_sym` is a handler
  error, as is a unit block not named after its symbol; a missing file is
  `file_not_found`.
- **Answer:** `previous_name`, `name` (as stored), `escaped` when the stored
  name differs from `new_name`, `value` (`previous` and `current`) when the
  Value changed, `derived_symbols` whose `extends` changed, `moved` when the
  symbol moved, and `kept_references`: symbols placed in schematics keep the
  old library id.

### Inline renders arrive as image content, not a base64 string (minor release)

`render_schematic_png` with `inline: true` no longer adds `png_base64` to its
JSON report, and `compare_visual_baseline` with `inline_diff: true` no longer
adds `current_png_base64`. The report stays the first content block, and the
PNG follows as a second block of type `image` (`mimeType` `image/png`), the
form `get_board_2d_view` already used. Read the image from that block; the PNG
file named in `rendered` is unchanged.

### `repeat_layout` copies the routing in the reference placement's area (minor release)

`repeat_layout` copied the routing on the reference placement's own nets, those
with a pad on it and none elsewhere, and replaced a target's routing on the nets
the copies took.

It now copies the tracks, arcs and vias that lie in the reference placement's
area, as KiCad's Repeat Layout copies what lies in a rule area. The area is the
outline KiCad's Generate Placement Rule Areas draws: the boxes of the
placement's footprints, of every item in the groups they are in, and of the
routing on its own nets, 0.1 mm out, around their convex hull in horizontal and
vertical edges. Routing on a net the placement shares, such as GND or a net that
reaches another sheet, is now copied when it lies in the area. A copy takes the
net of the target's matched pads, or keeps its own when no pad of the placement
is on it. The copies replace the routing that lies in the target's own area or
in the reference's area carried onto the target, whatever its net; an item the
reference copies is never removed. A net local to the reference must still
become one net local to the target, and every copied net one net there, or the
call is refused as `plan_blocked`. A closed board whose area needs the box of an
item the saved file cannot measure, such as a text in a group, is refused as
`plan_blocked` naming it. `routing.targets[].nets` lists every net a copy goes
on.

`copy_routing: false` keeps the footprint-only behaviour. Issue:
[#608](https://github.com/Copperpour/Copperpour/issues/608).

### `repeat_layout` copies the reference placement's routing (minor release)

`repeat_layout` placed footprints only; a target placement's tracks and vias
were the caller's to draw.

It now copies the reference placement's tracks, arcs and vias onto each target
placement, turned and moved as its footprints are. It copies the routing on the
placement's own nets, those with a pad on it and none elsewhere; KiCad's Repeat
Layout copies what lies in a rule area instead. Each copy takes the net of the
target's pads matched to that net's pads, and the copies replace the target's
own routing on those nets. A net whose routing is copied and that does not
become one net of the target's own is refused as `plan_blocked`, with a reason
for each, and nothing moves. The response adds `routing`: `copied_count`,
`removed_count` and, for each target, `target_reference`, its counts and the
`nets` it mapped. On a live board the routing joins the placements' one KiCad
commit, the copper check leaves out the routing that commit removes, and a copy
not confirmed on its net after the commit is listed in `routing.unconfirmed`
with a `warning`. On a closed board whose tracks name their net by number, as
boards before KiCad 10 do, the call is refused unless `copy_routing` is false.

`copy_routing: false` keeps the footprint-only behaviour. Issue:
[#608](https://github.com/Copperpour/Copperpour/issues/608).

### New `repeat_layout` places every other placement of a sheet as one is placed (minor release)

A sheet placed more than once took a `set_component_placements` batch whose
poses the caller worked out: each footprint's counterpart's pose, turned and
moved by the change between two anchor footprints.

`repeat_layout`, in the `placement` toolset, takes an `anchor_reference`, a
footprint on the placement already laid out. Every other footprint of the
anchor's symbol anchors a placement to lay out, or only those named in
`target_references`. Footprints are matched by symbol instance path over the
anchor's sheet and the sheets below it, and each takes its counterpart's pose,
turned by the two anchors' difference in rotation and moved onto its own
anchor, with the arithmetic of KiCad's Repeat Layout. A placement whose footprints
differ from the anchor's in number, library footprint, pad count or side is
refused as `plan_blocked`, with a reason for each footprint, and nothing
moves. Its arguments `dry_run` and `allow_copper_conflicts` and its response
are `set_component_placements`'. Routing, zones and other board items are not
copied. Issue: [#608](https://github.com/Copperpour/Copperpour/issues/608).

No existing call changes.

### Live net readers require a `GetNets` response payload (patch release)

`get_nets_list` now returns a structured `editor_unavailable` error naming the
requested board when KiCad supplies no net response payload, instead of reporting
`count: 0` and `nets: []`. Malformed responses also return this query failure.
Retry the live query after checking KiCad; no saved board is substituted.
An explicitly present, empty `NetsResponse` still returns a successful empty list.
Successful response fields and tool arguments are unchanged.

The IPC `get_nets` and `get_nets_in` methods now require a response, just like
`get_nets_required_in` (retained as an alias). Their consumers propagate a missing
payload through their existing query/planning failure paths rather than deriving
empty net tables, unknown-net decisions, or empty routing rules. In particular,
`get_netclasses` refuses the failed live read without saved-file fallback.
`get_board_info` retains its existing fallback policy for failed live queries;
this change does not migrate that tool's source selection.

### Standalone Tauri schematic viewer retired (minor release)

The standalone `schematic-viewer` / `schematic-viewer.exe` command and its
`--kicad-cli` flag are removed. There is no shim or Tauri fallback. Use the
`open_schematic_viewer` MCP tool, which already runs the browser service embedded
in the MCP server. Configure the server’s `kicad_cli` when automatic KiCad
CLI discovery is unsuitable. `open_browser: false` returns the private URL
without launching a browser; opener failure leaves a successfully started
service available. See [the MCP contract](#open_schematic_viewer-uses-the-browser-service-standalone-tauri-viewer-deprecated-minor-release) for response
fields, lifetime, saved-file behavior and headless forwarding.

The earlier plan retained Tauri for one shipped deprecation release. The
[owner explicitly waived that grace period](https://github.com/Copperpour/Copperpour/issues/242#issuecomment-6825001324)
after the MCP default moved to the browser service in #439. This retirement
supersedes the retention text in the earlier phase migration notes.

`crates/schematic-viewer`, its lockfile, frontend source path, platform icons,
Tauri configuration and separate `viewer` CI job are removed. Browser assets
now live in `crates/copperpour-viewer/frontend` and are embedded at build time.
HTTP paths and authentication/sandbox behavior are unchanged. README uses the
shared PCM logo. No GUI runtime is needed by the server; rendering still needs
`kicad-cli`, and viewing needs a browser. KiCad itself retains its own native
runtime requirements.

PCM and release builds package only the MCP server, which includes the viewer.
Remove `--viewer PATH` from `packaging/build-pcm.sh` calls and `-ViewerPath PATH`
from `packaging/build-pcm.ps1` calls; these retired arguments explicitly refuse
rather than silently dropping an expected binary. PowerShell retains its old
parameter slot solely for this refusal, preserving other positional meanings.
Old PCM archives remain readable by the merge/validation tooling. Existing
installs may still contain an old viewer executable; it is no longer launched
by the MCP tool. Update scripts or shortcuts that call it directly.

Tauri-only GTK/WebKit development dependencies and universal viewer builds are
removed from release CI and the Nix development shell. Workspace tests cover the
engine/service; browser execution checks remain separate. The live required
`Schematic viewer` check and Local CI configuration need maintainer coordination
when this PR lands; deleting its workflow does not itself edit branch rules.

### A file that changed after a tool read it is a `conflict`, not `handler_error` (patch release)

When a file changes between a tool's read and its write, the writer refuses
before replacing it, so the file holds only the other program's save. Tools that
passed the writer's error on unchanged, such as `add_schematic_net_label`,
`add_no_connect`, `batch_add_wire`, `batch_connect_to_net`,
`move_labels_by_offset`, `edit_footprint_pad` and `delete_symbol`, answered
`handler_error` ("write conflict: … changed since it was read", or "loaded").
The closed-board footprint edits (`move_component`, `rotate_component`,
`flip_component`, `set_component_placements`, and `place_decoupling` and
`force_directed` through them) answered it as an untyped error. They now answer
`conflict` with `paths` naming the file, as the tools that refused it themselves
already did: reload the file and reapply the change. A multi-file transaction's
`TransactionConflict` is unchanged.

`create_schematic` and `add_power_symbol` write the file once before their last
write, so a failure of that last write, including a save or KiCad's editor lock
found only then, is now `mutation_outcome_uncertain`, not `handler_error` or
`conflict`: reload and inspect the file before retrying. Issue:
[#480](https://github.com/Copperpour/Copperpour/issues/480).

### `rotate_schematic_label` and `batch_rotate_labels` take a label's `uuid` (minor release)

`rotate_schematic_label`, and each `batch_rotate_labels` item, names its label
by `uuid` alone, as `list_schematic_labels` reports it, or by `net` with `x`
and `y` as before, as `rename_schematic_net_label` names one label. Of two
labels of one name on one anchor, a position finds only the first; each can now
be rotated by its uuid. The schema now requires only `rotation` beside
`schematic`; the handler checks the rest.

A `uuid` given with `net`, `x` or `y` is `invalid_argument` on `uuid`; neither
`uuid` nor `net` is `invalid_argument` on `net`, `give uuid, or net with x and
y`; `net` with neither `x` nor `y` is `invalid_argument` on `net`, `goes with x
and y`; a missing `x` or `y` is `missing or not a number` on it, where the
schema gate refused a missing `net`, `x` or `y` as a required property. A batch
item's refusal names its field, such as `labels[1].uuid`. A uuid that is no
label's on the sheet is refused, `No label with uuid '…' in this schematic`,
in a batch with `labels[i]:` before it, and nothing is written. Two items
finding one label, by uuid, by position or one of each, are refused as two
found by position are. A call that names its labels by net and position, each
with its `x` and `y`, behaves as before.

Issue: [#747](https://github.com/Copperpour/Copperpour/issues/747).

### `rotate_schematic_label` reports the justify it writes (patch release)

`rotate_schematic_label`'s reply carries `justify` as the direction it
writes, `"left"` or `"right"`, as it did before
[#516](https://github.com/Copperpour/Copperpour/pull/516). Since then it was
the byte range of the label's old justify within the label's block, such as
`[88, 109]`, or `null` for a label with no justify. What the tool writes to
the file is unchanged.

Issue: [#746](https://github.com/Copperpour/Copperpour/issues/746).

### `route_differential_pair` creates the pair in one commit (patch release)

`route_differential_pair` now sends both traces in one `CreateItems` inside one
KiCad commit, so a routed pair is one undo step, and when KiCad refuses either
trace the commit is dropped and neither is left on the board
([#367](https://github.com/Copperpour/Copperpour/issues/367)). It used to create
them one after the other, each its own undo step, and a failure creating the
negative trace left the positive one behind.

`net_neg` equal to `net_pos` is now refused with `invalid_argument` on
`net_neg` before KiCad is asked anything; it used to route two traces of one
net. A failure is now reported in its own words; only an unreachable KiCad, or
one holding no board, still reads "KiCAD must be running". KiCad refusing to
open the commit, while busy or with one of this client's already open, fails
the call before anything is created. A create, commit or drop KiCad does not
confirm is `ipc_outcome_unknown`: inspect the live board before retrying. The
arguments and the successful response are unchanged.

### `route_specctra_dsn` keeps the routed board when its diagnostics log cannot be written (minor release)

`route_specctra_dsn` refuses to replace `<ses stem>.freerouting.log`, and it
already refuses before routing when that file exists. A file of that name
that appeared during the run made the call fail with only "Freerouting
diagnostics output already exists" once routing was over: the routed board was
left behind as a hidden temporary SES next to the requested output, and a
failed run's own cause was not reported.

The routing now decides the call:

- A routed board is written to `ses_output_path` as usual, no temporary SES
  stays behind, and the existing log is left untouched.
  `artifacts.diagnostics_path` is `null` and the new
  `artifacts.diagnostics_error` says why Freerouting's stderr was not saved.
  It is `null` whenever the log was written or there was nothing to write.
- A failed run reports its own cause first, then "(Freerouting stderr not
  saved: …)", then the end of Freerouting's stderr as before.

Callers that treated the log error as a routing failure should read `success`
and, if they need the log, `artifacts.diagnostics_error`.

### `route_specctra_dsn` takes `neck_to_min_track_width` (minor release)

A Specctra DSN only carries the net class widths, so Freerouting never routes
a trace narrower than its class, even where the board's minimum track width
would let a connection through. The new optional boolean
`neck_to_min_track_width` (default false) sends the KiCad project's
`min_track_width` as Freerouting's `neck_width_um`: a connection that fails at
its class width is retried at that width.

- Freerouting narrows the whole connection, on any net, power and mains
  classes included, and KiCad's DRC does not flag a track narrower than its
  net class. Check the widths of power nets after routing.
- The width is sent as if the caller had set `router_settings.neck_width_um`:
  if Freerouting does not apply it, the run is refused before routing, like
  any other requested setting, rather than listed in
  `project_rules.not_applied`.
- An explicit `router_settings.neck_width_um` wins, and nothing is then read
  from the project.
- With the argument set, a call is refused with `invalid_argument` on
  `neck_to_min_track_width`, before routing, when no project is read (none or
  several found, see `project_path`) or when its `min_track_width` is absent
  or not above 0.

The answer's `project_rules` object has a new `neck_width_um`: the width sent
from the project, in um, or null.

`min_track_width` is not sent by default: calls without the new argument route
as before.

### Routing refuses missing live nets and disabled copper layers (patch release)

`route_trace`, `route_pad_to_pad`, and `route_differential_pair` now validate the
requested copper layer and nets on the bound live board before creating tracks.
`add_via` also validates its requested net before creating the via. A missing net
returns `invalid_argument` naming `net_name`, `net_pos`, or `net_neg`; a disabled
copper layer names `layer`. Previously these cases were reported as KiCad being
unreachable, and a missing negative differential-pair net could leave the positive
trace behind. Both pair nets are now checked before creating either trace.

Choose an existing live-board net and enabled copper layer, then retry. IPC read
failures, missing net response bodies, and empty enabled-layer evidence remain
failures, not evidence that a requested net or layer is missing. The IPC client
adds `get_nets_required_in`; existing `get_nets_in` fallback behavior is unchanged. No arguments or
successful response formats change. This preflight does not make separate IPC
creation calls atomic against later errors or intervening editor changes.

### Routing widths and differential-pair gaps must be positive (patch release)

`route_trace`, `route_pad_to_pad`, `modify_trace`, and
`route_differential_pair` refuse non-positive widths as `invalid_argument` before
IPC. `route_differential_pair` applies the same rule to `gap`. Values that round
to zero nanometres and malformed supplied values are also refused. The schemas
advertise `exclusiveMinimum: 0`; handlers additionally check nanometre precision.

Supply positive numeric dimensions that round to at least one nanometre, or omit
them to retain the existing defaults (0.25 mm width, or 0.1 mm width and gap for
pairs). Existing valid calls and success responses are unchanged.

### `run_drc` names the checks a run ignored (minor release)

A DRC check whose severity is `ignore` is not run, so it never appears among
`run_drc`'s violations or counts, and a clean summary could not be told from a
board whose check was switched off
([#519](https://github.com/Copperpour/Copperpour/issues/519)). KiCad lists
those checks in its own DRC report; `run_drc`'s summary now gives their keys
as `ignored_checks`, in KiCad's order, for example
`["missing_courtyard", "footprint_filters_mismatch"]`. It is `null` when the
report carries no such list, which is not the same as `[]`, nothing ignored.

Read a count of zero beside `ignored_checks`. `set_drc_severity` turns an
ignored check back on. Nothing `run_drc` returned before changes.

### Placement, annotation and templates refuse a locked schematic as `conflict` (patch release)

`add_schematic_component`, `batch_place_components`, `annotate_schematic` and
`apply_template` reported a write that never happened as
`mutation_outcome_uncertain`, with `retry.safe: false`
([#427](https://github.com/Copperpour/Copperpour/issues/427)). That covered
KiCad's `~<name>.kicad_sch.lck` editor lock, and a schematic saved by another
program after the tool read it. Both are checked before the file is replaced
(for `annotate_schematic` over a hierarchy, before the transaction's journal is
written), so the files are unchanged.

They now return `conflict`, with `paths` holding the schematic, and write
nothing. For the lock, the message names the lock file: save and close the
schematic in Eeschema, then retry; a lock file that could not be inspected is
reported as that, with the reason. For a changed file, reload it and retry.
Where the tool returns an `outcome`, it is `status: "failed"` with
`retry.safe: true`. A readback that does not match after the replacement is
still `mutation_outcome_uncertain`.

### `add_schematic_shapes`, `list_schematic_shapes`; `edit_schematic_text` moves and resizes (minor release)

Two new `sch_batch` tools draw and read a sheet's graphic shapes, which carry
no electrical meaning
([#228](https://github.com/Copperpour/Copperpour/issues/228)); `sch_batch`'s
description now names them.

`add_schematic_shapes(schematic, shapes, revision?)` takes the shape types and
geometry keys `set_footprint_graphics` and `create_symbol` share: each shape is a
`line` (`start`, `end`), a `poly` (`points`, three or more, open unless its
last point repeats its first), a `rect` (`start`, `end`) or a `circle`
(`center`, `radius_mm`), with points as `{x, y}` in millimetres. Every shape
takes `stroke_width_mm` (default 0, the sheet's width), `stroke_type`
(`default`, `solid`, `dash`, `dot`, `dash_dot`, `dash_dot_dot`) and
`stroke_color`; a `poly`, `rect` or `circle` also takes `fill` (`none`,
`background`, or `color` with `fill_color`). A sheet has no `outline` fill
(KiCad 10 saves one as a colour fill in the stroke's colour), and KiCad's hatch
fills are listed but not written. Colours are `[r, g, b]` or
`[r, g, b, a]`, as `add_schematic_text` takes them. Coordinates are rounded to
KiCad's 0.0001 mm. Each shape's block is written as KiCad 10 saves it, so a
save in KiCad keeps its bytes, though KiCad may reorder the sheet's items.
Shapes go in the order given, before the sheet's first placed symbol, where
`add_schematic_text` writes a text, or before KiCad's trailing instance tables
on a sheet without one. A line or poly is a `(polyline …)`, as KiCad writes a graphic
line. Text is not a shape: `add_schematic_text` writes it.

All shapes are prepared as one `SchematicCommand` and committed through the
guard `edit_schematic_text` uses. One bad shape is `invalid_argument` naming
its field, for example `shapes[2].fill_color`, and nothing is written. A
`revision` the sheet no longer has, or a prepared sheet that changes anything
but the new shapes, is `stale_target`; `conflict` while KiCad holds the sheet
or its project's root schematic open, when the sheet changed after it was
read, or when its project cannot be told; `unsupported_capability` for a
sheet outside its project's directory. The sheet is read back: the response
holds `added_count`, each shape as listed from the file with its `uuid`, the
sheet's new `revision` and `source: "file"`; a file that is not the text
written is `mutation_outcome_uncertain`.

`list_schematic_shapes(schematic)` returns `count`, `shapes` and the sheet's
`revision` (the one `list_schematic_texts` returns), with `source: "file"`.
Each shape has `type`, `uuid`, its geometry, `stroke_width_mm`,
`stroke_type`, `stroke_color` and, but for a line, `fill` and `fill_color`,
a colour as `[r, g, b, a]` (whole-number channels) or `null`. A two-point
polyline is a `line`; an `arc` (`start`, `mid`, `end`) and a `bezier` (four
`points`) are listed though not written. Wires, buses, text and the shapes
inside library symbols are not listed. A listed line, poly, rect or circle
whose fill is `none`, `background` or `color`, its `uuid` and `null` values
dropped, can be passed back to `add_schematic_shapes`. A sheet holding a shape
that cannot be read, such as a polyline of one point, is `invalid_argument`
for both tools, as a sheet with an unreadable text item is for
`list_schematic_texts`. `batch_delete` removes a
shape by `uuid`, as it always has, without a revision or group check.

`edit_schematic_text` now also moves and resizes a text item, the rest of
#228's edit: `text` is optional, and the tool takes `x` and `y` (together,
rounded to KiCad's 0.0001 mm) and `size`, the font's height and width in
millimetres, both set to it, from 0.001 to 250 (KiCad loads a size outside
those as the nearest one). What is not given stays as written: the edit
replaces only the string, the `x y` of `(at …)` and the `height width` of the
font's `(size …)`, so the rotation, thickness, bold, italic, justification and
every other byte stay. A call with none of them, `x` without `y` or `y`
without `x`, a size outside that range, or one that would leave the item as it
reads is `invalid_argument`, and the prepared text must change nothing but
those tokens, to the values asked, or it is `stale_target`. A call that passes
only `text` behaves as before. The response adds `size` (`{height, width}`)
and the item's `old_x`, `old_y` and `old_size` to the fields it returned, and
`list_schematic_texts` adds each item's `size`, `null` for a font without one.

`sch_texts`'s write path is now shared with `add_schematic_shapes`.

### `score_placement` recognizes edge-mounted parts and measures connector distance from courtyard edges (minor release)

`score_placement` previously reported an `outside_outline` hard failure for any
footprint whose courtyard bbox crossed a rectangular `Edge.Cuts` outline, so
boards with castellated half-hole connectors or flush overhanging receptacles
could never reach `verdict: "pass"`. Separately, `connector_edges[].edge_distance_mm`
measured from the courtyard bbox centre instead of the nearest courtyard edge.

- Footprints with at least one drill hole on or crossing a rectangular
  outline edge (within `0.01 mm`) are now automatically recognized as
  edge-mounted and exempted from `outside_outline`. Copper pads alone on the
  edge are not, so a misplaced SMD part straddling it still fails.
- New optional argument `edge_mounted` (array of footprint reference strings)
  covers other footprints whose courtyard overhangs the outline (such as a
  flush USB-C receptacle, or an SMD module with castellated edge pads). Unknown references are refused with
  `invalid_argument`; listed footprints whose courtyard does not touch or cross
  the outline boundary (within `0.01 mm`) are not echoed as edge-mounted and
  emit a warning — wholly off-board parts still fail `outside_outline`, and
  wholly interior parts remain unexempted. Same-side `courtyard_overlap` checks
  still apply to every edge-mounted part.
- New response field `edge_mounted` lists each recognized edge-mounted part
  with `reference`, `reason` (`"hole_on_outline"`, `"explicit"`, or
  `"hole_on_outline_and_explicit"`), `edge_holes`, `overhang_mm`, and
  `exempted_outside_outline`.
- `connector_edges[].edge_distance_mm` now measures the shortest distance from
  the connector's courtyard bbox edge to the outline boundary (`0.0` when
  touching or crossing the outline; Euclidean distance when wholly outside),
  and each entry now also carries `center_edge_distance_mm` and
  `edge_mounted`. `connector_edge` deductions are evaluated against this
  courtyard-edge distance.

Issue: [#144](https://github.com/Copperpour/Copperpour/issues/144).

### `score_placement` reads an outline that a footprint draws (patch release)

A board whose only Edge.Cuts graphics belong to a footprint, as an imported
mechanical footprint's do, used to score as having no outline, and a courtyard
on that footprint's outline overlapped every part. When a board draws no
Edge.Cuts of its own, `score_placement` now reads the outline from footprints
as KiCad builds it: a footprint whose graphics close with a pad outside them,
or into more than one outline, cuts holes; the rest chain end to nearest end
within 0.01 mm into contours, classified as `outline_shape` always was. A
footprint with no electrical pads that is the outline is not scored as a part.

New response fields: `outline_source` (`"board"`, `"footprint"`, or `null`
when no outline is read), `outline_owners` (`reference`, `electrical_pads`,
`primitives`, `role`, `scored`), `outline_contours` (`role`, `references`,
`primitives`, `bbox`) and `warnings`.
When the footprints' graphics make no outline (an open end, a curve, cut-outs
only), the outline stays missing and a warning says why. The board is not
changed; moving the graphics to board graphics stays a manual step. Issue:
[#27](https://github.com/Copperpour/Copperpour/issues/27).

### MCP resource reads now return bundled guidance (minor release)

Every `initialize` response includes short operating rules, followed by any
existing one-time installed-guidance drift notice. Clients should no longer
expect `instructions` to be absent when there is no drift. This sends guidance;
it cannot force a client or model to follow it.

`initialize` advertises the static `resources: {}` capability. `resources/list`
lists bundled skill and reference Markdown at `copperpour://guidance/<path>`.
`resources/read` requires a string `uri` and returns MCP `contents` with `uri`,
`mimeType` and `text`, replacing the invalid empty `resources` read response.
Unknown resource identities return `-32002`; malformed parameters or a supplied
continuation cursor return `-32602`. There are no templates, subscriptions,
list-change notifications or pagination. `resources/templates/list` returns an
empty `resourceTemplates` list. Both list methods accept omitted parameters.

For clients that do not expose resources, the new always-visible `get_guidance`
meta-tool lists exact bundle paths when called with `{}`. Pass, for example,
`{"path":"copperpour/SKILL.md"}` or
`{"path":"copperpour/references/reliability-contract.md"}` to return the same
`contents`. Null/non-string paths, unknown paths and extra arguments are refused
as `invalid_argument`; only omission lists the catalog. Resource paths are exact
catalog identities, not local file paths. Resolve a relative reference from a
skill into that skill’s listed `references/` path before calling the tool.

Serving and native installation use the same embedded catalog. Server delivery
needs neither `init` nor filesystem/network access to guidance. It does not
create, overwrite or remove native skill files. `init` remains opt-in for native
skill discovery, local customization and Claude hooks; its arguments, existing
paths and drift reporting are unchanged. Custom skill roots and setup snippets
are separate later PRs for #461. Reconnect after upgrading the server to obtain
the new build’s catalog.

Protocol shape follows the [MCP 2025-06-18 resources specification](https://modelcontextprotocol.io/specification/2025-06-18/server/resources).

### `set_custom_rule` writes `bridged_mask` and `via_dangling` (minor release)

A constraint's `type` may now be `bridged_mask` or `via_dangling`
([#474](https://github.com/Copperpour/Copperpour/issues/474)). Neither takes a
min, opt or max: KiCad's DRC reads only the rule's severity, so with
`severity: "ignore"` a rule allows solder mask bridging or a dangling via on the
items its condition selects. The tool writes them bare, as
`(constraint bridged_mask)`, and refuses one given `min`, `opt` or `max` as
`invalid_argument` on that value's field, such as `constraints[0].min`,
writing nothing. Both types were refused before by the schema. `disallow`,
`zone_connection`, `min_resolved_spokes`, `assertion` and
`solder_paste_rel_margin` are still not written.

### `set_drc_severity` (minor release)

A new `verification` tool sets the severity of DRC checks in a project file
([#519](https://github.com/Copperpour/Copperpour/issues/519)), the sibling of
`set_erc_severity`: `set_drc_severity(project, severities)`. `project` is the
`.kicad_pro`; `severities` maps a check, by its key under
`board.design_settings.rule_severities` (for example `silk_edge_clearance`), to
`error`, `warning` or `ignore`. A check is one KiCad 10.0.6 has or one the file
already names, as a later KiCad writes the checks it adds. Only the named keys
are written, through the project file's revision check, and a project with no
`rule_severities` gets one holding only them. Any other check (KiCad's internal
ones and KiCad 8's `hole_near_hole` included) or severity, an empty map, a path
that is not a `.kicad_pro`, and a project KiCad holds (its
`~<project>.kicad_pro.lck`) are refused, and nothing is written.

The response gives `file`, `changed` (false when the file already held every
severity named, and then nothing is written) and `severities`, each check's
`previous` and `current`, `previous` null where the file did not name the
check. `run_drc` reports by the new severities from its next run, and a check
set to `ignore` is not run at all. No existing tool's arguments or responses
change. `verification` rises from 12 to 13 tools.

### `set_footprint_field_style` sets the layer, visibility and mirror flag (minor release)

`set_footprint_field_style` takes three more optional arguments, as KiCad's
Edit Text and Graphic Properties dialog sets them on a selection:

- `layer`: named as on a front-side footprint. A footprint on the back gets
  the flipped layer (`F.Fab` becomes `B.Fab`, `In1.Cu` becomes `In2.Cu` on four
  copper layers), as KiCad's Flip moves a footprint's own texts, so one call
  puts every Reference on its own side's Fab layer. A layer with no flipped
  counterpart on the board is refused as `invalid_argument` before anything is
  sent. Changing the layer keeps the mirror flag.
- `visible`: show or hide the field.
- `mirror`: `keep` (the default) or `auto`, which sets each field's mirrored
  flag from the side of the layer it ends on, as `edit_footprint_field` does.

All three need KiCad running with the board open. A call that names one of
them with no live KiCad holding the board is refused as `editor_unavailable`
and changes nothing; it does not fall back to the saved file.

Each field's `before` and `after` now also hold `layer`, `visible` and
`mirrored`, on both paths. On the file path `layer` is null for a field the
file stores no layer for.

Existing calls change only in those three added response keys.

### New `set_footprint_field_style` sets field text size and thickness on many footprints (minor release)

`update_footprints_from_library` with `reset_text_sizes_and_styles` gives
Reference and Value the library's text style. A style of the caller's own
choosing, such as a fabricator's minimum thickness above the library's or one
text size across the board, took one `edit_footprint_field` call per
footprint, with the board open in KiCad.

`set_footprint_field_style`, in the `pcb_text` toolset, sets `size_x`,
`size_y` and/or `thickness` on the Reference or Value field of the footprints
named in `references`, or of every footprint when it is omitted. With KiCad
holding the board it is one undo step, read back afterwards; with the board
closed it edits the saved file, only while the file still holds what it read.
Both paths answer with the same fields: `source` says which ran (`ipc` or
`file`), `undo` is set on the live path only, and `fallback_reason` (why the
file was edited) is null on the live path. `warning` says why the file was
edited on the file path; on the live path it is set only when footprints were
sent. The response lists each field's values before and after, and a whole-board
run reports fields it could not edit in `skipped`.

The live path sends each footprint back whole. See [footprint unit metadata loss before KiCad 10.0.8](TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit).

No existing call changes.

### `set_footprint_graphics` accepts `selector.item_id` (minor release)

`set_footprint_graphics` previously accepted only `selector.layer`, so
`replace` and `delete` affected every supported graphic on that layer.

`selector` now accepts either `layer` or `item_id` (from
`get_footprint_info` with `include_graphics: true`). With `selector.item_id`:

- `replace` replaces that single graphic on its existing layer, preserving its
  `uuid` (or legacy `tstamp`) on a 1-for-1 replacement.
- `delete` removes that single graphic.
- `append` is refused with `invalid_argument`.
- Missing `item_id` returns `stale_target`; duplicate `item_id` or a graphic
  referenced by a `(group ...)` returns `conflict`.
- Responses include `"item_id"` alongside `"layer"` when selected by `item_id`.

Existing `selector.layer` calls are unchanged.

### `set_pad_net` proves the whole footprint after the update (patch release)

`set_pad_net` sends the pad's whole footprint back to KiCad, as KiCad 10 requires for a pad. Its read-back used to check only that the footprint kept its KIID and item count and that the edited pads held the net. It now shares the footprint update path with `set_teardrop_settings` and compares every field of the footprint, each pad and each other child with what was sent and with what was there before. A footprint that comes back changed anywhere else is reported as `ipc_outcome_unknown` naming the field, where it used to be reported as applied; KiCad reporting an error while the board holds the request is now reported as applied. Arguments and the success response are unchanged.

A target that changes before the write now returns `stale_target`, rather than an uncertain outcome; nothing was written. The public `IpcPadNetOutcome` enum adds `Stale { reason }` for this refusal.

### `set_symbol_properties` sets the Datasheet field (minor release)

`set_symbol_properties` takes `datasheet`, a URL or path for the symbol's
Datasheet field. Only the field's value changes; it keeps its position,
visibility and effects, and the answer reports its previous and current value
like the other fields. A `~` is written as an empty string, as `create_symbol`
writes it.

`fields` still refuses `Datasheet`, now pointing to the new argument, as it does
for Value, Footprint and Description. Before, a symbol's Datasheet could only be
set when `create_symbol` created it.

### `set_symbol_properties` sets the Reference prefix (minor release)

`set_symbol_properties` takes `reference_prefix`, the value of the symbol's
Reference field (such as `U` or `J`), as `create_symbol` takes it. Only the
field's value changes; the answer reports its previous and current value like
the other fields.

A value with nothing left once trailing digits and `?` are removed (`""`, `1`,
`?`) is refused as `invalid_argument`, as KiCad's Symbol Properties dialog
refuses it. A symbol without a Reference field is refused rather than given a
second one, as for Value.

`fields` still refuses `Reference`, now pointing to the new argument. Before, a
symbol's Reference could only be set when `create_symbol` created it.

### `set_via_positions` batches existing via moves (minor release)

Load `pcb_copper` for the new live-only `set_via_positions` tool. Existing
`move_via`, `query_vias` and `apply_copper` calls are unchanged.

Give either `placements: [{uuid, x, y}]` for absolute millimetre destinations,
or `uuids: ["..."]` and `offset: {x, y}` for one shared translation. The two
forms are mutually exclusive and must select at least one unique via. The tool
rounds to nanometres and refuses out-of-range coordinates and destinations,
missing/non-via IDs, and locked or unknown-lock-state targets.

`dry_run` defaults to `true`. Apply the identical plan with `dry_run: false` and
`expected_plan_revision` from the dry run. The revision binds the exact live
board snapshot, document, target preimages and normalized destinations. Changed
copper or target properties require a new dry run. An unchanged plan does not
open a commit.

Apply uses one KiCad commit and reads every selected via back, including all
native fields, not just position. If KiCad re-nets a via, a net-only mismatch
restores the entire batch in a second commit and verifies the original messages.
This is not a promise of atomicity: a failed or unverifiable write/restoration
returns `mutation_outcome_uncertain` with `uuids` and requires inspection before
retrying. A confirmed refusal is distinct from an uncertain mutation. Responses
from the handler include the shared `outcome` metadata (dispatch/schema refusals
retain their existing error contract); successful `vias` rows contain observed
UUID, X and Y, with `source: "ipc_readback"`. Dry-run rows are planned destinations
with `source: "ipc_plan"`, not observations of a completed move.

No board is saved and no connected track is moved or stretched. Zone refill and
DRC remain caller-controlled steps after a completed batch; refill before DRC.

### Hierarchical sheet writers use KiCad's autoplacement spelling (patch release)

Tools that rewrite hierarchical sheet items, including `edit_sheet`,
`move_sheet`, `renumber_sheet_pages`, `move_region` and sheet pin edits, now
write an enabled autoplacement flag as `(fields_autoplaced yes)` after the
sheet attributes and before the stroke and fill. Copperpour still reads the
legacy bare `(fields_autoplaced)` form. Callers that inspect raw schematic
text should accept both forms.

### Hierarchical sheet pins use KiCad's UUID field order (patch release)

When Copperpour writes a hierarchical sheet pin, its `(uuid …)` follows `(at …)` and precedes `(effects …)`, matching KiCad. UUID values and tool arguments and responses are unchanged. Callers do not need to change their requests.

### Whole-sheet writes pack `(pts …)` points as eeschema does (patch release)

A tool that rewrites a whole `.kicad_sch` used to put each `(xy …)` point of a
wire, bus or polyline on a line of its own. It now keeps a run of points on one
line while the line is shorter than 99 characters, a tab counting one, as
eeschema writes them, so the `(pts …)` blocks it did not edit come back as they
were. A sheet saved with one point per line is repacked on its next write. No
tool argument or response changes. Issue:
[#20](https://github.com/Copperpour/Copperpour/issues/20).

### `find_single_pin_nets` checks global and power nets across the project (minor release)

A net named by a global label or a power symbol is now checked across the
saved hierarchy of the project that owns the given sheet, as
`resolve_schematic_ownership` establishes it, over every top-level sheet the
project lists. Pins are counted once per sheet instance, as KiCad's netlist
counts them: a pin on a sheet placed twice is two pins, and this includes the
given sheet. When the design gives such a net a second pin, it is no longer
listed in `nets`; its name is in the new `cross_sheet_resolved` array.

`cross_sheet_unverified: false` on a listed net now means it was checked
project-wide, unless a hierarchical label also names it. The new
`sheets_checked` gives the number of sheet files read.

With no owning project, ambiguous or unproven ownership (for example two
`.kicad_pro` files that both could own the sheet), or a hierarchy that cannot
be walked, the response is as before and carries neither new key.
`single_pin_net_count` counts the nets still listed.

### `edit_footprint_pad` and `set_footprint_metadata` set solder mask and paste margins (minor release)

Both tools accept `solder_mask_margin` and `solder_paste_margin` (mm) and
`solder_paste_margin_ratio` (a fraction, as KiCad stores it: `-0.1` for
-10 %), as agreed on
[#637](https://github.com/Copperpour/Copperpour/issues/637).
`edit_footprint_pad` sets a pad's own margins, on every matching pad with
`match_all`; `set_footprint_metadata` sets the footprint's own.

- **Values:** a number writes the override where KiCad writes it. `0` is an
  override like any other value, since KiCad's format 20240202.
  `"inherited"` removes the override, so the footprint's or the board's
  value applies. Omitting an argument leaves the margin as it is.
- **Refused** as `invalid_argument` on the argument, with nothing written:
  anything else, such as `null` or a numeric string; a length beyond the
  largest KiCad keeps; and `0` in a file of format 20240201 or older, where
  KiCad reads a margin of 0 as inherited.
- **Answer:** `edit_footprint_pad` reports each margin set as
  `{"previous": …, "current": …}`, read as KiCad reads the pad, with
  `"inherited"` for no override; pads that disagree give a list of the
  distinct pairs. `set_footprint_metadata` reports a changed margin in
  `changed_fields` and `changes`, as it does its other fields.
- `set_footprint_metadata` now also accepts a call with only margins.

### The Specctra round trip takes bottom-side footprints (minor release)

`export_specctra_dsn` no longer refuses a footprint on `B.Cu`
([#430](https://github.com/Copperpour/Copperpour/issues/430), part of
[#37](https://github.com/Copperpour/Copperpour/issues/37)). A bottom
footprint is written as KiCad's own exporter writes it: its front image, the
SMD pads on `F.Cu` and each pin's own turn mirrored, placed `back` at KiCad's
rotation plus 180 (normalized to 0..360). The router mirrors that image back
onto `B.Cu`. A bottom footprint's SMD pad must be on `B.Cu`, as a front
footprint's must be on `F.Cu`; any other layer is still refused. With the
KiCad 10 native bridge, KiCad's DSN must give every bottom footprint the same
side, rotation, pins and padstacks, or it is refused.

The reverse manifest keeps its schema. Each component's `side` is now the
side its footprint is on (`front` or `back`, it was always `front`), and its
`rotation_degrees` is the DSN `place` rotation. `supported_profile.component_side`
is derived from the footprints: `front`, `back` or `both`.
`apply_specctra_ses` and `plan_specctra_ses_import` refuse a manifest whose
component side differs from its footprint on the live board, or whose profile
side does not match its components, and still refuse a session that changes a
footprint's side, in every mode.

In the `export_specctra_dsn` response, `capabilities.supported_profile` is now
`even_layer_both_sides_circle_rect_roundrect_oval_no_existing_routing_zones_as_planes`,
and `capabilities.component_side` is new: `front`, `back` or `both`, from the
exported footprints.

### The Specctra round trip keeps copper zones as planes (minor release)

`export_specctra_dsn` no longer refuses a board with copper zones
([#430](https://github.com/Copperpour/Copperpour/issues/430), part of
[#37](https://github.com/Copperpour/Copperpour/issues/37)). Each zone is
written as its outline, one DSN `plane` of the zone's net on every copper
layer it covers, as KiCad's own exporter writes it; its fill is not
exported. Freerouting then reaches a plane through vias instead of routing
its net. Still refused, each with its own message: a rule area (keep-outs stay
with [#81](https://github.com/Copperpour/Copperpour/issues/81)), a zone
without a net, an outline with a cutout, an outline point that is not a
straight-edge corner, a zone on a layer that is not one of the board's copper
layers, a zone inside a footprint, and a zone whose net has no pad.

A copper layer the board's layer table marks `power` is now a DSN `power`
layer, where Freerouting lays no track, as KiCad's exporter writes it; it was
always `signal`. `signal`, `mixed` and `jumper` layers stay `signal`. With
the KiCad 10 native bridge, KiCad's planes must be the same outlines on the
same layers and nets, in any order, and its layer types the same, or the
native DSN is refused.

The reverse manifest moves to schema 3. `supported_profile.copper_zones` is
`true` when the board has zones, and the new `zones` list counts them per
copper layer and net (`{"layer", "net", "count"}`); a board without zones
omits it. `apply_specctra_ses` and `plan_specctra_ses_import` refuse a
manifest whose inventory differs from the live board's, and still read a
schema 1 or 2 manifest of a board without zones.

The import never creates, changes, deletes or refills a zone. Both tools'
responses have a new `zone_refill` object: `required` (whether the board has
zones), `zones` (the manifest's inventory) and `remedy` (what to run, or
`null`). It is a declared consequence of the import, not an observation of
the fills ([#71](https://github.com/Copperpour/Copperpour/issues/71)): the
candidate DRC of `apply_specctra_ses` runs on the fills as exported, so
refill them (`refill_zones`, or `run_drc` with `refill_zones` and
`sync_live_board`) before judging it.

In the `export_specctra_dsn` response, `capabilities.supported_profile` is now
`even_layer_front_side_circle_rect_roundrect_oval_no_existing_routing_zones_as_planes`,
and `capabilities.copper_zones` is new: the exported board's zone count.

### `export_specctra_dsn` adopts KiCad courtyard polygons and sub-micrometre pins (minor release)

Native Specctra adoption (`native_bridge_mode: "prefer"` or `"require"`)
previously refused KiCad DSNs from ordinary stock footprints because of two
parser/correlator limits ([#98](https://github.com/Copperpour/Copperpour/issues/98)):

- **Courtyard polygons:** KiCad exports a footprint's `fp_rect` courtyard as
  `(outline (polygon ...))`, which the underlying Specctra syntax validator
  rejected. Syntax validation now accepts `(outline (polygon ...))` while
  keeping the native DSN byte-for-byte unchanged.
- **Sub-micrometre pin positions:** Stock footprints such as `R_0805_2012Metric`
  place pads at ±0.9125 mm (±912.5 µm), and 45°-rotated footprints can store
  nanometre-rounded offsets such as ±499.999 µm. Copperpour's DSN model now
  preserves pad offsets at nanometre resolution—so both the default Rust
  exporter (`native_bridge_mode: "disable"` or `prefer` fallback, e.g. `-912.5`
  instead of `-913` and `±499.999` instead of `±500`) and native adoption write
  or match sub-micrometre pin coordinates, with native pins compared within one
  DSN resolution step (0.1 µm).

No tool names, arguments, or manifest schema fields changed. Callers comparing
Rust DSNs or routing results will see exact sub-micrometre pin coordinates
instead of whole-micrometre rounded ones, and boards with stock footprints that
previously fell back to Rust under `prefer` or failed under `require` can now
adopt KiCad's native DSN directly.

### The Specctra round trip takes 2 to 32 copper layers (minor release)

`export_specctra_dsn` no longer refuses a board whose copper is not exactly
`F.Cu` and `B.Cu` ([#430](https://github.com/Copperpour/Copperpour/issues/430),
[#37](https://github.com/Copperpour/Copperpour/issues/37)). Any stack KiCad
gives a board is exported: `F.Cu`, `In1.Cu`..`In<N-2>.Cu` and `B.Cu`, N even,
written top to bottom as DSN signal layers 0 to N-1 whatever the order of the
board's layer table. A copper set with a gap, a repeat or a missing outer
layer is still refused. Through-hole pads must cover every copper layer
(`*.Cu`, or every copper layer listed once, in any order); a through-hole pad
on `F.Cu` and `B.Cu` only of a four-layer board is refused. A locked via must still be a through via, which
KiCad writes as `F.Cu` to `B.Cu` on any stack; its DSN padstack, like each
routing via's, has a shape on every copper layer. Component side, zones and
custom rules are unchanged.

The reverse manifest keeps schema 2: `supported_profile.copper_layers` is the
board's copper layer count instead of always `2`, and `layers` maps each of
them. `apply_specctra_ses` accepts such a manifest when its layer mappings are
exactly the stack of that count, indexed top to bottom; a manifest written by
an earlier release, with two layers, is read as before. A session wire on a
layer the manifest does not map is still refused.

In the `export_specctra_dsn` response, `capabilities.supported_profile` is now
`even_layer_front_side_circle_rect_roundrect_oval_no_existing_routing_or_zones`;
it was `two_layer_front_side_circle_rect_roundrect_oval_no_existing_routing_or_zones`.
`capabilities.copper_layers` is new: the exported board's copper layer count.
Callers that compared the profile string to the old value should read
`copper_layers` instead.

### `export_specctra_dsn` refuses KiCad's native DSN when it merges pads of different drills (patch release)

KiCad's native Specctra exporter names a pad's padstack after its copper
alone, so two pads with the same shape and size but different drills share one
padstack name. The native bridge adopted that DSN, and its reverse manifest
then held the same padstack name twice: `plan_specctra_ses_import` and
`apply_specctra_ses` refused it with "manifest contains an empty or duplicate
padstack name", only once the board had been routed. The export now refuses
the native DSN itself, with "KiCad native DSN gives one padstack '…' to pads
that the Rust export keeps apart: …", naming each pad with its drill. With
`native_bridge_mode` `prefer` the export uses the Rust DSN, which names one
padstack per shape and drill, and reports the refusal in
`native_bridge_diagnostics`; with `require` it fails before any routing. Boards
whose pads do not share a shape across drills are unaffected.

### `export_specctra_dsn` exports oval pads (minor release)

A pad with shape `oval`, as most through-hole connectors have, was refused with
`pad <reference>-<number> has shape 'oval'`
([#384](https://github.com/Copperpour/Copperpour/issues/384)). It is now
exported as KiCad's own Specctra exporter writes it: a `path` whose width is the
pad's shorter side, along its longer axis, on each copper layer of the pad. An
equal-sided oval is a path of zero length. An oval drill (a slot) is still
refused.

What changes for a caller:

- The response's `capabilities.supported_profile` is now
  `two_layer_front_side_circle_rect_roundrect_oval_no_existing_routing_or_zones`;
  it was `two_layer_front_side_circle_rect_roundrect_no_existing_routing_or_zones`.
- In the reverse manifest, `supported_profile.pad_shapes` lists `oval`, and an
  oval padstack has `"shape": "oval"`.
- With `native_bridge_mode` `prefer` or `require`, KiCad's oval padstacks are
  matched to Copperpour's. A stock footprint's native DSN still fails to parse
  on its courtyard polygon, so it isn't adopted
  ([#98](https://github.com/Copperpour/Copperpour/issues/98)).

### The Specctra round trip accepts pads on no copper layer (minor release)

`export_specctra_dsn` no longer refuses a footprint whose pads include one
on no copper layer, such as the unnumbered paste apertures over the exposed
pad or tab of KiCad's stock QFN, DFN, SO and TO footprints
([#458](https://github.com/Copperpour/Copperpour/issues/458)). An SMD pad
whose layers are all technical (`F.Paste`, `B.Mask`, ...) is left out of the
DSN image, as KiCad's own exporter leaves it out, so the router never sees
it. An unnumbered pad with copper, and an `np_thru_hole` pad, are still
refused.

The reverse manifest moves to schema 4. Each component lists such pads in
the new `non_copper_pads` array (`{"pad_number", "pad_uuid", "layers"}`;
`pad_number` may be empty); a component without them omits it.
`apply_specctra_ses` and `plan_specctra_ses_import` compare that list with
the live board's and refuse the session when a pad was added, removed,
renumbered or moved to other layers since the export. They still read a
schema 1 to 3 manifest, which never records one.

### `export_specctra_dsn` exports pads that share a number (minor release)

A footprint whose pads share a number, such as a connector's two `MP` pads, was
refused with `footprint '<reference>' has duplicate pad number '<number>'`
([#338](https://github.com/Copperpour/Copperpour/issues/338)). Each such pad is
now its own DSN pin, on its own net. The first, by pad UUID, keeps the number as
its name, and the others get `@1`, `@2`, as KiCad's own Specctra export names
them: `J1-MP` and `J1-MP@1`. Pads with a number of their own are named as
before.

The reverse manifest's `schema_version` is now 2. Each pin adds `pad_uuid`, the
pad's KiCad UUID, which says which physical pad a DSN pin is.
`plan_specctra_ses_import` and `apply_specctra_ses` now check every manifest pin
against the live board's pads, by UUID, number, net and name, and refuse a
mismatch before anything is planned. They still read a schema 1 manifest,
checked by number. A board with a pad without a UUID, or a UUID two pads share,
is refused, and so is a pad number equal to a name the suffix would give.

With `native_bridge_mode` `prefer` or `require`, a board with such pads is not
adopted from KiCad's native DSN: KiCad names them by file order, which isn't
proven to map one to one. `prefer` uses Copperpour's export; `require` refuses.

### `export_specctra_dsn` supports rounded board outlines (minor release)

The Rust exporter used to refuse `Edge.Cuts` arcs. It now flattens circular
arcs into line segments within the board project's `max_error` tolerance,
keeping one closed `Edge.Cuts` loop. Boards without a `.kicad_pro` file use
KiCad's 5 µm default. Unsupported outline geometry and multiple or open loops
remain refused.

The reverse manifest's `supported_profile.outline` now describes a closed
loop of lines and circular arcs flattened within `max_error`; callers should
not rely on the former straight-lines-only description.

### The Specctra round trip keeps rule areas as keep-outs (minor release)

`export_specctra_dsn` no longer refuses a board with rule areas
([#81](https://github.com/Copperpour/Copperpour/issues/81), part of
[#37](https://github.com/Copperpour/Copperpour/issues/37)). Each supported board
rule area is written as its outline per copper layer it covers:

- `tracks` and `vias` not allowed -> `keepout`
- `tracks` not allowed, `vias` allowed -> `wire_keepout`
- `vias` not allowed, `tracks` allowed -> `via_keepout`

What Specctra DSN keep-outs cannot express without approximation is still
refused, each with its own message: a rule area that allows both tracks and vias
(pour-, pad- or footprint-only keep-outs, which KiCad's own exporter turns into
full `keepout`s), a rule area with room `placement` enabled, a rule area with a
net, an outline with a cutout or non-straight edge, a rule area off the copper
stack, a zone inside a footprint, and any vertex off the whole-micrometre grid.
For example, `113.001` mm is supported but `113.0006` mm is refused. This check
runs before either writer; vertices are never rounded into a smaller keep-out. With the KiCad 10 native bridge, KiCad's
keep-outs must match the exported kinds, layers and closed outlines in any
order, or the native DSN is refused.

The DSN kinds encode the tracks/vias restrictions. Pad, copper-pour and footprint
flags do not change the DSN kind when routing is blocked: those objects and their
original rule-area settings remain in the revision-bound KiCad board, and SES
import cannot move components or change zones. Original copper zones still need
refill after routing. Areas that restrict only these non-routing objects remain
refused because translating them to full routing keep-outs would change intent.

The reverse manifest moves to schema 5. `supported_profile.rule_areas` is `true`
when the board has rule areas, and the new `rule_areas` list records each one's
`kind` (`keepout`, `wire_keepout`, `via_keepout`), `layers` and `outline_um`
points in canonical order; a board without rule areas omits it.
`apply_specctra_ses` and `plan_specctra_ses_import` refuse a manifest whose
rule-area inventory differs from the live board's, still read a schema 1 to 4
manifest of a board without rule areas, and reject any SES track, arc or via
whose copper overlaps an active rule-area keep-out on a covered layer.

In the `export_specctra_dsn` response, `capabilities.supported_profile` is now
`even_layer_both_sides_circle_rect_roundrect_oval_no_existing_routing_zones_as_planes_rule_areas_as_keepouts`,
and `capabilities.rule_areas` is new: the exported board's rule-area count.

### `plan_specctra_ses_import` and `apply_specctra_ses` accept negative footprint angles (patch release)

KiCad writes a footprint's angle in (-180, 180], and Freerouting returns it in
[0, 360): a footprint at -90 degrees comes back as 270. The import compared the
two numbers as written and refused every board with a footprint at a negative
angle with "SES changes placement of component '…'". It now compares placement
angles modulo 360, with the same 1e-9 degree tolerance. A session that really
turns a footprint (90 to 180, for example) is still refused with the same
error; position, side and image checks are unchanged.

### `export_specctra_dsn` accepts two-edge (D-shaped) outlines (minor release)

The Rust exporter used to refuse an `Edge.Cuts` loop of fewer than three lines
or arcs, so a D-shaped board (one line and one arc) failed with "need at least
three Edge.Cuts lines or arcs" although KiCad exports it. Two edges now form a
valid loop when it encloses an area. Two straight lines between the same two
points, or one arc drawn twice, are refused with "two Edge.Cuts edges enclose
no area". A board without any `Edge.Cuts` line or arc is refused with "no
Edge.Cuts lines or arcs". A lone full `gr_circle` outline is still refused.

### `split_wire_at_point` writes a junction only at a T that has none (patch release)

`split_wire_at_point` used to write a junction dot at every split point: a
second dot where a T already had one, a dot where only the wire's two halves
meet, and a dot where another wire crosses with nothing ending there, which
joined that wire to the split one. KiCad keeps such dots through a resave and
its ERC does not report them. Now the point gets a dot only where a wire end,
pin, sheet pin or bus entry there makes three or more distinct wire exits and
none stands, and the response adds `junctions_added_count`, 0 or 1. A caller
that split a wire at a crossing to join the two adds the dot with
`add_junction`. Issue: [#570](https://github.com/Copperpour/Copperpour/issues/570).

### `create_symbol` and `edit_symbol_pin` warn when a pin is off the 1.27 mm grid (patch release)

`create_symbol` now adds a per-unit entry to `warnings` when any resolved pin
connection point `(x, y)` does not lie on KiCad's 1.27 mm schematic grid, and
`edit_symbol_pin` now returns a `warnings` array when a position edit (`x` or
`y`) leaves the pin off the 1.27 mm grid. Both tools still write the requested
coordinates; callers that expect a clean `warnings`-free response should pass
multiples of 1.27 mm (or omit `x`/`y` on `create_symbol` for automatic
grid-aligned placement).

### Transaction conflict classification across project and schematic tools (minor release)

`SexpError::TransactionConflict` now carries a typed `TransactionConflictKind` (`BeforeImage`, `Recovery`, or `AfterImage`) so callers and MCP dispatch distinguish why a durable multi-file transaction failed:

- `create_project` still returns `conflict` naming the colliding project file when a target already exists (`BeforeImage`), now returns `conflict` naming the stuck journal and `copperpour transaction status` / `recover` / `abandon` when an older journal in the directory cannot be recovered (`Recovery`), and returns `mutation_outcome_uncertain` when after-image durability verification fails (`AfterImage`).
- `rename_project`, `set_schematic_title_block`, `annotate_schematic` (`hierarchy`), `upgrade_library`, and other transaction-backed schematic tools (`add_hierarchical_sheet`, `duplicate_sheet`, `renumber_sheet_pages`, sheet mutations) now classify `BeforeImage` as `conflict`, `Recovery` as `conflict` naming the stuck journal and recovery command, and `AfterImage` as `mutation_outcome_uncertain` instead of `handler_error` or a stale-target message.

Callers branching on `error.kind` should handle `conflict` (safe refusal; inspect `message` / `paths` for a stuck journal) and `mutation_outcome_uncertain` (reload and inspect before retrying).

### Finish pending version 2 transaction journals before downgrading (minor release)

Copperpour still writes version 1 journals for transactions that do not need to guard an absent path. A transaction that needs to make sure a path stays absent writes a version 2 journal. Earlier Copperpour releases cannot inspect or recover version 2 journals.

Before downgrading, use a release that supports version 2. Run `copperpour transaction status <project-dir>` to check for pending journals. If any remain, run `copperpour transaction recover <project-dir>`, then run `status` again and confirm it reports `No active transaction journals.`

If an editor lock blocks recovery, close KiCad and retry. If `status` lists a file as `divergent`, inspect the file and restore it to the expected state only if you can do so without losing edits. Do not force-abandon a journal just to downgrade: abandoning does not undo writes that already happened. If you already downgraded and the older release rejects the journal, return to a release that supports version 2 to finish recovery.

### File transactions recheck replacement targets before writing (patch release)

Apply and recovery stop if a replacement target no longer matches its recorded
before image at the final check. The changed file is left untouched. Earlier
writes may already have applied, so inspect the retained journal with
`copperpour transaction status <project-dir>` before retrying. No journal format
or command changes are required.

Rust callers of `try_commit_file_transaction` can also receive the older
journal in `TransactionFailure::journal` if implicit recovery hits a conflict
after writing a target. This path does not mean the new transaction started
or that the journal still exists after a cleanup failure.
A KiCad lock that blocks publication after journaling is reported as a
transaction conflict with the journal path. A lock found during preflight
keeps its existing error.

If journal recovery publishes a target and then stops, it reports
`TransactionConflictKind::AfterImage`, and tools report
`mutation_outcome_uncertain`. This includes writes from an earlier journal
in the same recovery call. A divergent journal rejected before a target write
still uses `Recovery` and reports `conflict`. Dry runs do not replay journals.

### `update_pcb_from_schematic` applies a routed pad net change the caller acknowledges (minor release)

A pad net change on a net that routed copper uses, as a renamed or split net
makes on a routed board, was a `routed_pad_net_change` conflict with no way
past it. A caller can now acknowledge each one:

- Each `routed_pad_net_change` diagnostic carries
  `net_change: { "pad", "from", "to" }`. The key is absent from every other
  diagnostic but the note below.
- `acknowledged_net_changes: [{ "reference", "pad", "from", "to" }]` names
  the changes to plan anyway, each copied from a diagnostic. A named change
  is planned as any other pad net change: the pad takes its new net, and
  Copperpour sends no copper. KiCad's commit then moves a track or via onto
  the new net when every pad it joins is on it, as after its own Update PCB,
  and leaves the rest. A `routed_pad_net_change_acknowledged` diagnostic with
  the same `net_change` notes it and refuses nothing.
- A named change the plan does not make is a
  `net_change_acknowledgement_unmatched` conflict. A routed change left
  unnamed, and every other conflict, still refuses the plan.
- The acknowledgement is part of the plan: dry run with it, then apply with
  the same acknowledgements and that dry run's `plan_revision`. The
  conflict's own revision is stale for the apply.
- The apply's response adds
  `routed_copper: [{ "net", "before_count", "after_count" }]`, each named
  net's tracks, arcs, vias and copper zones before the commit and after, as
  KiCad reads them back, and `drc`, kicad-cli's DRC of the board KiCad then
  holds under the project's rules, with the keys `apply_specctra_ses`
  reports. The board file is not saved. Both keys are absent from every other
  response.
- If the readback or the DRC fails after the commit, or a copper zone reads
  back with no net it can be counted on, the response is still `applied`, is
  an error, and carries `acknowledged_apply_unchecked`: the plan must not be
  applied again.

Without `acknowledged_net_changes` the tool behaves as before, but for
`net_change` on `routed_pad_net_change`.

### `update_pcb_from_schematic` places pads with their fabrication properties (minor release)

A footprint the sync added lost every pad's fabrication property,
`(property pad_prop_heatsink)`, `pad_prop_bga`, `pad_prop_mechanical` and the
rest, without saying so, and KiCad's DRC then reported
`lib_footprint_mismatch` for it
([#149](https://github.com/Copperpour/Copperpour/issues/149)). On KiCad
10.0.7 and later each added pad now gets its library property, and the
post-apply readback reports a pad property the board lost as
`board_readback_differs`.

KiCad before 10.0.7 can't take the property over its API. There the footprint
is still placed without it, and the dry run and the apply carry a new
non-blocking diagnostic, `pad_properties_not_carried`. It names the footprint in
`footprint_id`, the parts in `references`, and the pads, their properties and
the KiCad version in `message`. KiCad's Tools > Update Footprints from Library
restores the properties. The plan's `status` stays `ready`. Its
`plan_revision` includes whether the properties are carried, so a plan made on
one side of KiCad 10.0.7 is stale on the other.

### `update_pcb_from_schematic` gives footprints their sheet name, sheet file and footprint filters (minor release)

A footprint the sync placed had no sheet name, sheet file or footprint
filters until KiCad's own Update PCB ran, and KiCad's rule areas generated
from sheets, and Repeat Layout with them, find a sheet's footprints by their
sheet name ([#237](https://github.com/Copperpour/Copperpour/issues/237)). The
sync now sets all three as Update PCB does: the symbol's sheet path, its
sheet's file and its library symbol's footprint filters.

Each planned `add` and `update` in `changes` carries them as `sheet_name`,
`sheet_file` and `footprint_filters`. A footprint whose three differ from the
schematic's is an `update`, so the first sync of a board an earlier sync built
plans an update of every footprint that sync placed. A footprint that owns
groups, points or variants and differs only in these three leaves the plan
instead, with a `footprint_sheet_not_updated` diagnostic that refuses nothing:
KiCad's Update PCB sets its sheet in place. One that differs in anything else
as well gets a `footprint_children_not_carried` diagnostic, and its part is
skipped (`update-pcb-skips-unbuildable-parts.md`). The
post-apply readback reports a sheet the board did not keep as
`board_readback_differs`.

### `update_pcb_from_schematic` replaces a footprint the schematic names differently (minor release)

A footprint whose symbol names another library footprint stopped the whole
sync with a `footprint_id_changed` conflict. The sync now replaces it in place,
as KiCad's Update PCB does (`BOARD_NETLIST_UPDATER::replaceFootprint`):

- The planned change is an `update` with
  `replace_footprint: { "from": "<old Library:Footprint>", "to": "<new>" }`.
  The key is absent from every other update.
- The replaced footprint keeps its KIID, position, rotation, side, lock and
  symbol link, and each pad's net and schematic pin by pad number. It takes
  the new library footprint's pads, artwork, texts, custom properties,
  attributes, its own clearance, zone connection and solder mask and paste
  margins, and 3D models, and Reference and Value take the library's
  position and style when the library footprint states them as properties
  (KiCad 8 and later); a footprint in the older `fp_text reference` form
  leaves the placed text as it is. The schematic's value, fields, DNP and BOM exclusion are
  then set as for any update; every symbol field is set again, because the
  old custom properties are gone.
- A locked footprint is not replaced. Its other differences are still
  planned, and the plan carries a `footprint_locked_not_replaced` diagnostic
  that refuses nothing, as KiCad's Update PCB warns.
- The dry run builds each replacement once, so a planned replacement is one
  the apply can build. One it cannot build is reported when the new footprint
  does not resolve (`footprint_library_resolution_failed`), cannot be read
  (`footprint_library_read_failed`) or cannot be rebuilt losslessly
  (`unsupported_library_footprint`), when it lacks a pad the schematic
  connects (`footprint_pad_missing`), or when it would drop a pad that carries
  a net on the board (`footprint_replacement_drops_connected_pad`). Its part
  is skipped and listed under `skipped_footprints`; see
  `update-pcb-skips-unbuildable-parts.md`.

`footprint_id_changed` is no longer reported. A caller that read it as "this
part needs a manual footprint change" can review the planned replacement in
the dry run and apply it.

### `update_pcb_from_schematic` matches equivalent root-prefixed schematic identities (patch release)

`update_pcb_from_schematic` now normalizes only the requested root schematic's
UUID prefix (`/<root_uuid>/...`) when comparing exported root-relative netlist
identities against stored PCB footprint `symbol_path` values.

- Existing footprints carrying either `/<root_uuid>/<sheet...>/<symbol>` or
  `/<sheet...>/<symbol>` match the exported component (including reference
  renames, unassigned components, and `on_board=no` exclusions) and retain
  their stored PCB `symbol_path` and pose on updates.
- Newly added footprints continue to receive native root-relative paths from
  the netlist export.
- Foreign root UUIDs, other sheet instances, other symbol UUIDs, and boards
  carrying simultaneous rooted and root-relative aliases for the same identity
  remain refused (`reference_identity_conflict` / `duplicate_board_identity`)
  before any PCB mutation.

No caller changes are required.

### `update_pcb_from_schematic` skips a part it cannot build instead of refusing the sync (minor release)

One part the dry run found it could not build made the whole sync a conflict,
with nothing planned for the parts that could be built. Such a part is now
skipped and every other part is synced, as KiCad's Update PCB reports its
errors and still commits the rest (`BOARD_NETLIST_UPDATER`). KiCad handles
some of these parts differently: it adds a footprint that lacks a connected
pad and reports the pad, and it keeps the old footprint of a replacement it
cannot build. The sync leaves the whole part as it is instead.

- A part is skipped when its library footprint does not resolve, cannot be
  read or cannot be placed (`footprint_library_resolution_failed`,
  `footprint_library_read_failed`, `unsupported_library_footprint`), when its
  footprint lacks a pad the schematic connects (`footprint_pad_missing` for an
  added part), when its update would drop groups, points or variants the
  footprint owns (`footprint_children_not_carried`), or when its replacement
  footprint cannot be built (the replacement codes of
  `update-pcb-replaces-footprints.md`, including
  `footprint_replacement_drops_connected_pad`).
- New response key `skipped_footprints`: each skipped part's diagnostic, with
  the same fields and codes the conflict carried (`code`, `message`,
  `reference`, `references`, `footprint_id`). One diagnostic can name several
  parts that share a footprint, and one part can have several diagnostics.
  The apply answer carries it too.
- New count `coverage.skipped_footprint` (`planned`, `applied`): how many parts
  were skipped, by the dry run and by the apply (as `unassigned_footprint`
  counts parts left out). The other counts no longer include them, nor the pad
  net changes of a skipped update.
- The status is `ready` when anything else is left to apply, and the apply
  applies only that. The skipped parts are part of the plan revision.
- A note about a skipped part, such as `footprint_locked_not_replaced`, is
  dropped from `diagnostics`. So is `routed_pad_net_change_acknowledged`: an
  acknowledged routed pad net change (`acknowledged_net_changes`) goes with its
  part: the apply neither makes it nor runs the post-apply copper and DRC
  check for it.

Unchanged:

- With nothing else to apply, the dry run is a `conflict` as before, with the
  same diagnostics in `diagnostics`, counted in `coverage.conflicts`, and
  `skipped_footprints` empty. So is a plan whose updates cannot be checked
  because the board KiCad wrote cannot be read or lacks a planned footprint:
  that is not the part's fault, so nothing is skipped for it.
- The planner's own conflicts still refuse the whole sync: a duplicate
  reference, a pad net change on routed copper that `acknowledged_net_changes`
  does not name, an acknowledgement that matches no change, a pad a placed
  footprint lacks (without a replacement).

A caller that read a `conflict` as "nothing can be synced until every part is
fixed" should check `skipped_footprints` on a `ready` plan: those parts stay as
they are on the board until the cause is fixed and the sync is run again.

### New toolset `library_maintenance` with `upgrade_library` (minor release)

The new `library_maintenance` toolset holds `upgrade_library(library_path,
dry_run?, limit?)`. It upgrades a `.kicad_sym` symbol library or a `.pretty`
footprint library to the running KiCad's file format with `kicad-cli sym
upgrade` or `fp upgrade`. The upgrade runs into a temporary copy. Each file
older than the format kicad-cli writes is compared with its upgraded copy as
KiCad reads both, including the conversions KiCad's loader makes on older
files: overbars, `%R`/`%V`, footprint attributes before 20200826, margins and
clearances of 0 up to 20240201, net ties from keywords up to 20220815, De
Morgan body styles before 20250827, pad layer wildcards, and hidden footprint
texts as fields.

- **Not compared:** graphics, zones and groups are compared by count, not
  geometry, and text positions not at all.
- **Answer:** `kind` (`symbol` or `footprint`), `status` (`current`, `ready`,
  `blocked`, or `applied` after an apply), `format_version`, `counts` per file
  status (`current`, `upgraded`, `differs`), and `files`: up to `limit`
  (default 50) entries, those that differ first, then those with `notes`, then
  upgraded and current ones, each with `version`, `upgraded_version`, `status`,
  `differences` and, where there are any, `notes`. `shown` and `truncated`
  describe the list. `warning` says that older KiCad versions cannot open an
  upgraded file.
- **Dry run** (the default): writes nothing. An unfinished transaction in the
  library's directory is a `conflict`, since it could still change the files.
- **Apply** (`dry_run: false`): first completes an unfinished transaction in
  the library's directory and answers how many in `settled_transactions`; one
  it cannot complete is a `conflict` with nothing written. It then replaces the
  older files in one journalled transaction and answers `replaced`, the number
  of files. A file already in kicad-cli's format is left as it is. It is
  refused, writing nothing:
  - as `plan_blocked` when any file differs; `reasons` names the first
    differences;
  - as a `conflict` when a file changed after the read;
  - as a handler error when a file to replace is read-only, or when the
    library has more older files than the process may open at once.

  A failure after the transaction's journal is written is
  `mutation_outcome_uncertain`: the next apply completes the transaction, and
  `copperpour transaction status <directory>` shows what was applied.
- **Notes:** a footprint whose name inside the file is not its file name is a
  note, not a difference: KiCad uses the file name.

### Schematic viewer defaults to the local X display on Linux (patch release)

**Open in KiCad** now starts KiCad with `DISPLAY=:0` on Linux when both
`DISPLAY` and `WAYLAND_DISPLAY` are unset or empty. Existing display settings,
`XAUTHORITY`, and runtime variables are preserved; the fallback affects only the
KiCad child process. Other platforms and `launch_kicad_ui` are unchanged.

If the fallback display is unavailable or inaccessible, the viewer still reports
the startup failure, identifies the attempted fallback, and recommends configuring
Copperpour with the desktop's display and `XAUTHORITY`. To use another display,
set the server's display environment before starting Copperpour. The button label
and tooltip now use the official KiCad spelling.

### The schematic viewer renders with the server's `kicad-cli` (patch release)

`open_schematic_viewer` now renders with the `kicad-cli` the other kicad-cli
tools run. A bare `kicad_cli` (the default, `kicad-cli`) is looked up on `PATH`,
then in the install paths, where it used to be handed to the OS unresolved. An
empty one is looked up in the install paths, as `get_installation_info` does,
then as `kicad-cli` on `PATH`; it used to search a separate list that lacked
`~/Applications/KiCad` on macOS. An explicit path is still used as given.

On Linux the install paths now include `/snap/kicad/current/usr/bin/kicad-cli`,
which only the viewer used to try, so `get_installation_info` and the kicad-cli
tools find a snap install too. Nothing to change in calls.

### The viewer's Open in KiCAD honours `kicad_binary` (patch release)

**Open in KiCAD** in a viewer started by `open_schematic_viewer` now runs the
KiCad that `launch_kicad_ui` runs: the configured `kicad_binary`, else the GUI
beside the configured `kicad_cli`, else the usual install paths, else `kicad`
on `PATH`. It used to check only a fixed list of install paths and `kicad` on
`PATH`, so a Flatpak wrapper or an `/opt` install set in `kicad_binary` was
ignored.

On Linux, both now also try `/usr/bin/kicad` and `/usr/local/bin/kicad` after
`PATH`, so a server started with a reduced `PATH` still finds a stock install;
`launch_kicad_ui` used to fall back to a bare `kicad` there. Nothing to change
in calls.

### Schematic viewer's Open in KiCAD reports a KiCad that exits at startup (patch release)

`POST /open-in-kicad` on the browser viewer started by `open_schematic_viewer`
now waits up to a second for KiCad to exit, as `launch_kicad_ui` does. A KiCad
that exits in that time, such as one started with no `DISPLAY`, returns `503`
with its exit status and the end of its stderr, where it used to return
`200 {"spawned":true}`. A second request while one launch is being watched
returns `409`. A KiCad that stays up still returns `200 {"spawned":true}`, now
about a second later. KiCad no longer inherits the server's stdin and stdout.

The page shows the error in its status bar. Fix the cause it names, for example
the server's display, and click again.

### `open_schematic_viewer` identifies missing schematics (minor release)

> Later superseded by [standalone viewer retirement](#standalone-tauri-schematic-viewer-retired-minor-release):
> the owner waived the planned release grace period and approved immediate removal.
> Statements below about retention describe this earlier phase only.

A schematic path that cannot resolve because it does not exist now returns
structured `file_not_found` with the requested `path`, instead of a generic
`handler_error`. Other resolution failures retain their existing legacy error text; clients
should not interpret a permission error or symlink loop as a missing file.

Correct the path before retrying. This refusal starts no viewer service or browser.
Existing successful response fields, service ownership, browser-launch behavior,
and the standalone Tauri deprecation window are unchanged.

The shared browser handle adds `request_shutdown()`, a non-consuming shutdown
signal. `is_running()` becomes false when stop is requested; `shutdown().await`
waits for task teardown. The MCP registry replaces stopped services rather than
reusing their credential URLs. No new MCP tool or HTTP stop endpoint is added.

### The wiring tools refuse a pin that two placed symbols share (minor release)

`connect_to_net`, `connect_pins`, `batch_connect_to_net` and
`batch_connect_pins` resolved `reference` + `pin_number` to the first placed
symbol carrying the pin, in file order, and reported success
([#88](https://github.com/Copperpour/Copperpour/issues/88)). A duplicated
reference, or a pin drawn on more than one placed unit of one symbol, now names
more than one pin and is refused, as `add_power_symbol` already refused it.

`connect_to_net` and `connect_pins` return `ambiguous_target`, with `target`
(`R4 pin 1`) and `candidates` naming each pin by unit, UUID and position, and
write nothing. Give `connect_to_net` the chosen pin's `pin_x` + `pin_y`; wire
`connect_pins`' ends with `add_schematic_connection`. A missing component or pin
is now `stale_target` with a `reason` (`component R99 is not present`,
`U1 has no pin 9 on placed units 1, 3`) instead of a plain-text error. So is a
reference with a placed unit whose library definition is not embedded: that
unit may be the one carrying the pin, so it is no longer skipped.

The batch tools skip such a pin and list it in `errors`
(`R4 pin 1 names more than one placed pin: …`), and the rest of the batch still
lands, as for a pin that does not resolve. Their other `errors` lines now read
`R99 pin 1: component R99 is not present` instead of
`Component 'R99' not found`.

`add_power_symbol`'s `reason` for a missing pin now names the units searched:
`R1 has no pin 9 on placed unit 1`.

### `add_zone` and `add_copper_pour` refuse a vertex missing `x` or `y` (patch release)

A `points` item without `x` or `y` used to be left out of the outline, and a
zone of the remaining vertices was written and reported as added. Such a call
is now refused as `invalid_argument` naming the item and coordinate, such as
`points[3].y`, and nothing is written
([#611](https://github.com/Copperpour/Copperpour/issues/611)), as
`batch_add_junction` refuses a position missing either. A call whose vertices
all carry both coordinates behaves as before.

## v0.16.1

### `copperpour init` registers `bin/copperpour` in the all-platforms package (patch release)

In the all-platforms PCM package, `bin/copperpour` is a launcher that runs
`bin-linux-x86_64/copperpour` or `bin-macos/copperpour`. `init`, `uninstall`,
`status` and the first-time setup now name the launcher, the documented path,
instead of the server it runs. Claude hooks naming that server are this
install's own: `init` replaces them, `uninstall` removes them, and `status`,
`get_installation_info` and `initialize` report them as `different` with reason
`alias_handler` instead of `other_executable`
([#400](https://github.com/Copperpour/Copperpour/issues/400)).

## v0.16.0

### `add_junction` and `batch_add_junction` skip points that already have a dot (minor release)

Both tools used to write a junction at every requested point, so a point that
already had one, or that a `batch_add_junction` call listed twice, got a second
dot stacked on the first. KiCad keeps such dots through a resave and its ERC
does not report them. Now a point with a dot is left alone
([#281](https://github.com/Copperpour/Copperpour/issues/281)).

`batch_add_junction`'s `added` is now the number of dots written, not the
number of positions given; the new `already_present` counts the rest.
`add_junction` keeps `added_junction` and adds `already_present: true` when the
point had a dot. A call that adds nothing no longer rewrites the file. Callers
that read `added` as the request size should use `added + already_present`.

### `apply_copper` (minor release)

A new tool, in a new `pcb_copper` toolset (`load_toolset('pcb_copper')`),
creates a batch of straight tracks and through vias on the board KiCad holds
open
([#95](https://github.com/Copperpour/Copperpour/issues/95)):
`apply_copper(board, tracks?, vias?, dry_run?, expected_plan_revision?)`. Each
track is `{start, end, width, layer, net}` and each via
`{position, drill, size, net}`, points as `{x, y}` in mm. It needs KiCad
running with the board open, and it never saves.

`dry_run` defaults to true: it checks every item and returns the normalized
plan, every length rounded to the nanometre as KiCad rounds it, each layer by
its canonical name and each net with its `net_code`, with `track_count`,
`via_count` and a `plan_revision`. The revision covers the plan, the board
KiCad named, its net table and its enabled layers, so a net renamed, added or
removed since the dry run makes an apply `stale_target`. An apply takes
`dry_run: false` and that revision as `expected_plan_revision`; without it the
call is `invalid_argument` and nothing is sent.

Before anything is written it refuses with `invalid_argument`, naming the
field, as `tracks[2].net`, and listing every fault in the message: a net the
board does not have, or an empty net (copper is never put on net 0); a layer
that is not copper, or that the board does not have; a width, drill or size
that is not above zero once rounded; a drill not smaller than its via's size;
a track whose ends round to the same point; a coordinate beyond the
±2147.483637 mm KiCad keeps; and a plan with no tracks and no vias.

An apply is `BeginCommit`, `CreateItems` and `EndCommit`: one commit, one undo
step. It is not an atomic transaction. KiCad answers `CreateItems` per item,
and its answer names the requested net even for an item it then stores on the
net of the copper the item touches (an end on a pad, a via on a track). So
after the commit every created item is read back by UUID, and the response
(`tracks` and `vias` with each item's `uuid`, geometry, layer and `net`, the
counts, `source: "ipc_readback"`) comes from that read-back:

- If KiCad stored any item on another net than requested, the whole batch is
  deleted again in a second commit, and the call fails with `plan_blocked`;
  `reasons` names each such item, its UUID and the net KiCad chose. KiCad's
  undo history then holds both commits.
- If KiCad refused some of the items, or reported one created without its
  UUID, the commit is dropped, and the call fails with `plan_blocked`;
  `reasons` names each such item with KiCad's status.
- In both cases the created UUIDs are then looked up again. When that lookup
  does not show them gone, the call fails with `mutation_outcome_uncertain`
  instead, its `reason` listing the UUIDs to inspect; do not repeat the call
  until they are inspected.
- A read-back that does not account for every created item is
  `mutation_outcome_uncertain` too, and nothing is removed.
- A `CreateItems` answer with a different number of results than items
  cannot be matched to the request: the commit is dropped and the call fails.

Not in this tool: skipping copper already on the board, arcs, blind, buried
and micro vias, zones. No existing tool changes or moves: `pcb_copper` is new,
and deleting and re-netting copper by UUID list are to follow there.

### `batch_add_junction` refuses a position missing `x` or `y` (patch release)

A `positions` item without `x` or `y` used to become a dot at 0 on that axis,
reported as added. Such a call is now refused as `invalid_argument` naming the
item and coordinate, such as `positions[0].y`, and nothing is written
([#282](https://github.com/Copperpour/Copperpour/issues/282)), as
`batch_add_wire` refuses a wire missing an endpoint. A call whose positions all
carry both coordinates behaves as before.

### Board writers write a layer's display name by its canonical name, and refuse `In01.Cu` (patch release)

`add_board_text`, `import_svg_logo`, `add_zone` and `add_copper_pour` accept
KiCad's display names for a layer (`F.Silkscreen`, `User.Drawings`,
`User.Comments`), but their board-file fallback wrote the name as given, and
KiCad 10 refuses to load a board whose item names a layer that way
([#99](https://github.com/Copperpour/Copperpour/issues/99)). They now write
the canonical name (`F.SilkS`, `Dwgs.User`, `Cmts.User`), and the response's
`layer` reports that name on both the IPC and the file path. A caller that
compared `layer` with the display name it sent should compare with the
canonical name.

The same four tools now refuse a copper or user layer number KiCad never
writes, such as `In01.Cu`, `In+1.Cu` or `User.01`, as `invalid_argument`
naming `layer`, before KiCad or the file is touched. They used to read it as
`In1.Cu` or `User.1`, and the file fallback wrote it verbatim. Write `In1.Cu`
or `User.1`.

### The bus tools and `set_layer_constraints` refuse a file changed after their read (patch release)

`add_bus`, `batch_add_bus`, `add_bus_entry` and `connect_pins_to_bus` now
replace the `.kicad_sch` only while it still holds the text they read, and
`set_layer_constraints` does the same for the board's `.kicad_dru`. Until now
each replaced its file unconditionally, so a file that KiCad, another server or
a concurrent HTTP call saved in between was put back to the older read, and that
change was lost while both calls reported success
([#200](https://github.com/Copperpour/Copperpour/issues/200)).

A file changed before the write now returns `conflict`, with the file in
`paths`, and is left as the other writer left it. Retry the call to apply the
change to the file as it is now. When there was no `.kicad_dru` at the read,
`set_layer_constraints` creates one without replacing anything, so a rules file
that appeared in between is also refused as `conflict`. A file that no longer
holds the change when read back after the write returns
`mutation_outcome_uncertain`; read the file before retrying. Arguments and
successful responses do not change.

`batch_add_bus` and `connect_pins_to_bus` no longer rewrite the sheet when
every item was rejected; they used to add a blank line. A file removed or
renamed after the read now returns `conflict` from these tools and from the
other revision-checked writers (the board, project-file and symbol-library
writers of [#153](https://github.com/Copperpour/Copperpour/issues/153)),
instead of an unstructured `handler_error`.

### `check_freerouting` and routing pick the Java they run, and report it (patch release)

Freerouting used to start with a bare `java`, the first one on the `PATH`. It
now runs `$JAVA_HOME/bin/java` when `JAVA_HOME` is set, then the `java` on the
`PATH`, and on macOS Homebrew's `openjdk` before the `/usr/bin/java` stub. On
Unix a candidate without an execute bit is skipped for the next one.

`check_freerouting` adds `java_path`, `java_release` and
`required_java_release` (the release the JAR's main class was built for). When
the Java found is older than the JAR needs, it answers `available: false` with
a note, instead of `available: true` and an `UnsupportedClassVersionError` at
routing time. `available` is now `true` only when the JAR actually ran
(`version_checked`); before, a JAR and any `java` were enough. When the JAR
does not run, `note` says so and points at `version_output`. Callers that
read `available` alone get the stricter answer and need no change.

### `check_schematic_overlaps` reports label and field text as `text_overlap` (minor release)

`check_schematic_overlaps` compared symbol drawings and pins, and labels only
where their anchors coincided, so two labels whose text ran into each other,
or a power symbol's Value lying over a label, reported clean
([#111](https://github.com/Copperpour/Copperpour/issues/111)). It now also
measures the text of every net, global and hierarchical label and of every
visible field of a placed symbol, and reports each that runs into another, or
into another symbol's body, as an entry of `"type": "text_overlap"`. `a` and
`b` each name their item: `{"kind": "label", "label_type", "net", "uuid",
"text"}`, `{"kind": "field", "reference", "unit", "symbol_uuid", "field",
"text"}` or `{"kind": "symbol_body", "reference", "unit", "symbol_uuid"}`.
Beside them are `overlap_x_mm`, `overlap_y_mm`, `bounds_a` and `bounds_b`, as
`component_overlap` has them. Text is compared at its ink, and a label's
outline or flag at its drawn line, as a body is, so outlines that only meet,
such as global labels stacked on the grid, are not reported; `bounds_*` and the
overlap depths keep the outline's stroke.
A symbol's own fields are not compared with its own body, and two labels of
different nets at one anchor stay a single `label_overlap`.

The text is placed and measured as eeschema draws it in KiCad's stroke font;
text in another font is measured as if it were. Free text, sheet fields and
sheet pins are not measured. `component_overlap` and `label_overlap` entries are
unchanged, but `overlap_count` now counts the text entries too, so a sheet that
reported 0 may report more. A caller that treats `overlap_count` as symbol
collisions only should count the entries whose `type` is `component_overlap`.

### Component edits accept a sheet placed more than once (patch release)

`edit_schematic_component`, `move_schematic_component`,
`rotate_schematic_component`, `mirror_schematic_component`,
`add_component_annotation`, `group_components` and `replace_component` refused
every symbol on a sheet placed more than once with distinct references as
`stale_target`, before writing
([#234](https://github.com/Copperpour/Copperpour/issues/234)). eeschema
writes a symbol's `Reference` property from one instance only, so the other
instances' designators differ from it by design. These tools now accept such a
symbol when one of its instance records names the property and every record
keeps its prefix, the rule placement already applies; with one record that is
still equality. Their readback holds the set of designators a unit's records
carry to what the file held before the edit. On such a sheet a unit's
`instance_references` in the response lists that set, sorted.

`new_reference` on such a sheet is refused as `ambiguous_target`, listing the
designators, because a rename would reach only one instance; set designators
per instance with `annotate_schematic`. A property that no record names, or a
record of another prefix, is still refused as `stale_target`. Arguments do not
change, and a caller that re-annotated or edited the file to get past the
refusal no longer needs to.

#### Known limitations

Without reading the hierarchy, a record for a path that is no longer a sheet
passes when another record names the property; before, it was refused when its
designator differed. A symbol whose unit differs between instances is still
refused as `ambiguous_target`.

### `connect_passthrough` dots its stub (patch release)

A stub drawn from a point where wires already met, or from mid-span on a wire,
used to get no junction dot
([#137](https://github.com/Copperpour/Copperpour/issues/137)). It now gets the
dots a new wire calls for, as a wire drawn with `add_wire` does. The response
is unchanged, and a stub that meets no other wire, and no pin past its root, is
written as before.

### `create_symbol` refuses a name the library already defines (patch release)

`create_symbol` used to append a symbol whose name the library already held
and report success. The library then had two top-level symbols of that name,
and KiCad's next save kept only one of them, without saying which. Now such a
call is `invalid_argument` on `name` and the library is left as it was
([#123](https://github.com/Copperpour/Copperpour/issues/123)). A name held
only by a unit sub-symbol (`NAME_0_1`) is still free. To replace a symbol,
call `delete_symbol` first. It removes one copy per call, so a library an
earlier release left holding two copies needs it twice. A library the parser
cannot read is now refused too, instead of having the symbol appended to it.

The write is now revision-checked: a library saved by another program between
`create_symbol`'s read and its write, or created there after the call found
none, is refused as `conflict` and left as saved. Read the library again and
retry.

### `delete_custom_rule` (minor release)

A new `verification` tool deletes one named rule from the board's sibling
`.kicad_dru` custom rules file: `delete_custom_rule(board, name)`, the
counterpart of `set_custom_rule`, which adds or replaces a rule but deletes
none ([#317](https://github.com/Copperpour/Copperpour/issues/317)). The rest
of the file is left as written, comment lines included. A rule that ends its
line goes with the blank space before it, so a rule
`set_custom_rule` appended goes as it came; one that shares its line with the
next goes with the spaces after it. A cut that would change how KiCad reads
the text beside the rule, such as text that would then open its line with `#`,
which KiCad reads as a comment, returns `plan_blocked` and writes nothing.

The file left is checked as `set_custom_rule` checks the file it writes: as
KiCad 10's rule parser and expression compiler read it, then, on a board with
an item, loaded by `kicad-cli pcb drc` on a copy of the board with a probe
rule. A fault in a rule left, or kicad-cli not loading the file, returns
`plan_blocked` and writes nothing; a rule whose fault lies inside it can be
deleted. On a board with no item yet the first check alone decides. A name no
rule has returns `invalid_argument`, naming the rules read and any fault that
may hide one; two rules of the name return `ambiguous_target`, their lines as
`candidates`; a missing file returns `file_not_found`; a file saved after the
read returns `conflict`.

The response gives `rules_file`, `name`, `previous`, the deleted rule's text,
`kicad_checked` and `unchecked_properties`, as `set_custom_rule` gives them.

No existing tool's arguments or responses change.

### `delete_netclass` (minor release)

A new `pcb_routing` tool deletes from the board's sibling `.kicad_pro`:
`delete_netclass(board, name | pattern, netclass?)`. With `name`, the class
goes and every `netclass_patterns` entry that named it names `Default` instead,
as KiCad's Board Setup deletes a class; `Default` itself is refused as
`invalid_argument`. With `pattern`, the entry with exactly that text goes;
`netclass` names the class whose entry goes where several classes hold the same
text; without it that is `ambiguous_target`, the classes as `candidates`. A
class delete moves no pattern into a second copy of one `Default` already
holds, as Board Setup saves it. It writes as `create_netclass` and
`assign_net_to_class` do: refused while KiCad holds the board or the project,
and only while the file holds what was read
([#109](https://github.com/Copperpour/Copperpour/issues/109)).

A class delete returns `patterns_moved_to_default` and
`label_assigned_nets`, the nets that the project's `netclass_assignments`
gives the class. Schematic netclass labels and that cache are not edited:
`run_erc` reports a label still naming a deleted class as
`undefined_netclass`.

### `set_design_rules` refuses the five older minima outside the range KiCad loads (patch release)

`set_design_rules` wrote `min_clearance`, `min_trace_width`, `min_via_drill`,
`min_via_size` and `min_hole_to_hole` without a range check, and KiCad 10
replaces a value outside the range it loads with its default when it opens the
project, so the call reported success and DRC ran with something else
([#152](https://github.com/Copperpour/Copperpour/issues/152)). They now take
the same check as the other five minima: `min_hole_to_hole` 0 to 10 mm, the
other four 0 to 25 mm. A value outside its range is refused as
`invalid_argument`, naming the field, and nothing is written; the schema
advertises each range as `minimum` and `maximum`. A caller that sent such a
value should send one inside the range.

### `run_drc` takes `skip_creepage` (minor release)

`run_drc` accepts an optional boolean `skip_creepage` (default `false`). When
`true`, kicad-cli checks the board against a temporary copy of the project's
`.kicad_dru` without its `creepage` constraints; every other rule, the
schematic parity check and the libraries are the project's, and the project
directory is never written. The response adds `creepage_skipped`, `true` only
when the constraints were actually left out. Without symbolic links (some
Windows setups), the full DRC runs and `creepage_skipped` is `false`. Calls
that leave `skip_creepage` out are unchanged.

`apply_specctra_ses` does not take `skip_creepage`: its candidate DRC does not
read the source project's custom rules at all (#312), so there is no creepage
constraint to leave out there yet.

### `edit_schematic_component` sets Exclude from BOM and Exclude from board (minor release)

`edit_schematic_component` takes two optional booleans, `in_bom` and `on_board`,
KiCad's native `(in_bom yes|no)` and `(on_board yes|no)` flags: `in_bom: false`
is Exclude from bill of materials and `on_board: false` Exclude from board
([#34](https://github.com/Copperpour/Copperpour/issues/34)). Each is written on
every placed unit, as `dnp` is, and a call that leaves one out keeps the file's
value. `unit` beside either alone is refused, as it is beside `dnp`.

The replies built from the component readback gain `in_bom` and `on_board`, at
the top level and for each unit, read from the saved file:
`edit_schematic_component`, `move_schematic_component`,
`rotate_schematic_component`, `mirror_schematic_component`,
`add_component_annotation`, `replace_component`, and the placement replies of
`add_schematic_component`, `batch_place_components`, `add_power_symbol` and
`batch_add_power_symbol`. Callers needn't change anything.

### `edit_sheet` shows and hides a sheet's name and file fields (minor release)

`edit_sheet` takes two optional booleans, `hide_name` and `hide_file`, for the
`Sheetname` and `Sheetfile` text of a sheet, the two Show checkboxes of KiCad's
Sheet Properties dialog
([#343](https://github.com/Copperpour/Copperpour/issues/343)). `true` hides
the field, `false` shows it, and a field left out stays as it is; either one
alone is enough for a call. The flag is written as KiCad 10 writes it, as
`(hide yes)` after the field's `(at …)`.

A restated visibility is an honest no-op, as for the other fields:
`requested_fields` names `hide_name` or `hide_file` and `changed_fields` leaves
it out. A value that is not a boolean is `invalid_argument`. The sheet object
in the replies of `add_hierarchical_sheet`, `edit_sheet`, `duplicate_sheet` and
`get_sheet_hierarchy` gains `hide_name` and `hide_file`, `null` for a sheet
without that field. A hidden sheet is still found by its `sheet_name`. No
existing call changes.

### `edit_symbol_pin` (minor release)

A new `library` tool sets the electrical type, graphic style, name, number,
position, angle or length of one pin of an existing `.kicad_sym` symbol:
`edit_symbol_pin(library_path, symbol_name, pin_number, unit?, body_style?,
type?, style?, name?, new_number?, x?, y?, angle?, length?)`. `type`, `style`,
`x`, `y`, `angle` and `length` are the keys `create_symbol`'s pins use, `x` and
`y` the pin's connection point in mm. Only the changed tokens are rewritten;
the pin's text effects and the rest of the library stay as written
([#113](https://github.com/Copperpour/Copperpour/issues/113)).

A pin is one drawing in one unit and body style, as KiCad writes it under
`NAME_<unit>_<body style>`; 0 is common to all, so a pin in unit 0 is in every
unit. A number found in more than one place returns `ambiguous_target`, with
the places as `candidates`, until `unit` or `body_style` chooses one. A De
Morgan symbol draws each pin in both body styles with different graphic styles,
so a call never changes both. Two pins with one number in one place cannot be
chosen and are refused. A derived symbol (`extends`) is refused with its
parent's name, since its pins are the parent's.

`new_number` is refused when another pin of the symbol stands for that number,
in any unit, unless the two are in different body styles: the pins KiCad's
symbol checker reports as duplicates, a stacked `[1-3]` number standing for
each number in it. A renumbered pin stays where it is in the file; KiCad's next
save puts it in number order. `angle` is 0, 90, 180 or 270, the directions
KiCad reads, and `length` is not negative. Coordinates and lengths are kept to
KiCad's 0.0001 mm, so a value KiCad would read as the current one is no change.
A pin that writes no `(at …)` or `(length …)`, which KiCad defaults, refuses a
change to it. KiCad keeps no space in a pin name or number and reads one as
`_`, so a space is written as `_`, and `pin_number` is read the same way. In a
library older than version 20250318 KiCad reads a pin named or numbered `~` as
empty: the tool reads it so too, and refuses `~` as a new name or number.

The response gives the changed pin's `unit` and `body_style`, and `changes`:
each changed part with its `previous` and `current` value, as
`set_symbol_properties` reports fields, `x`, `y`, `angle` and `length` as
numbers. A call that changes nothing writes nothing. The write and its readback
are `set_symbol_properties`'s, now one helper for both: a library saved after
the read returns `conflict` with nothing written.

Until now one pin could be changed only by `delete_symbol` and `create_symbol`
with every pin given again. No existing tool's arguments or responses change;
`set_symbol_properties`' refusal of a duplicated symbol name now says
"Copperpour cannot tell which one to change" instead of naming the tool.
`library` rises from 18 to 19 tools.

### `enrich_datasheets` resolves from the local catalog first and reports detailed provenance (minor release)

`enrich_datasheets` now queries the local JLCPCB SQLite catalog first (from
`jlcpcb_db_path` in server config, `db_path` in arguments, or the default user
data directory), and falls back to the live LCSC HTTP API only when a part's
local record is missing or its `Datasheet` field is empty. When all parts hit the
local catalog, no network requests are made.

The tool response includes additional structured metric fields:
- `local_hits`: number of unique LCSC IDs resolved from the local catalog;
- `api_hits`: number of unique LCSC IDs resolved via the LCSC HTTP API;
- `misses`: number of unique LCSC IDs not found in either source;
- `skipped_existing_values`: number of placed symbol instances whose non-empty
  datasheet was preserved because `overwrite_existing` was `false`;
- `attempted_sources`: list of sources queried, such as `["local_catalog"]`,
  `["local_catalog", "lcsc_api"]`, or `["lcsc_api"]`. `local_catalog` is listed
  only when a catalog was opened and read;
- `local_catalog_skipped`: present when no catalog was read because none is
  configured or present at the configured or default path;
- `local_catalog_error`: present when the configured or default catalog exists
  but could not be read; the parts were looked up through the LCSC API instead.
- `local_catalog_unreadable_ids`: present when the catalog was read but some
  parts' `Datasheet` can't be read as text (a blob, a number, or text that
  isn't valid UTF-8), which a catalog built by `download_jlcpcb_database` never
  has; those parts were looked up through the LCSC API instead. A NULL `Datasheet` counts as empty and is not listed.

A `db_path` given in the arguments is not replaced by the network: when it is
missing or cannot be read as a catalog, the call is refused as `file_not_found`
before any lookup and the schematic is left unchanged.

Previous fields (`datasheets_enriched`, `lcsc_ids_found`, `updated`, and
`schematic`) remain present and preserve their behavior.

### `estimate_cost` reports the board's size from its whole Edge.Cuts outline (patch release)

`board.width_mm` and `board.height_mm` were 0 for every board KiCad 10 saved,
because the size was read by scanning the file text for single-line `gr_line`
items, and KiCad writes one field per line. Arc, rectangle, circle and polygon
outlines were never read. The size is now the bounding box of every Edge.Cuts
outline graphic on the board, arcs by their real extent, read the way
placement reads the outline. It is rounded to KiCad's 1 nm grid.
`get_board_extents` is unchanged: it measures every item, not only the outline.

A board without an outline still reports 0 x 0, and so does one with an
outline graphic that cannot be read. Both now add a warning to `warnings`
saying the size was not read. Callers that took 0 to mean "unknown" can keep
doing so, or check `warnings`. No price changes: the PCB price uses only the
layer count.

### `estimate_cost` prices JLCPCB parts from the local catalog (minor release)

With `fab_house: "jlcpcb"`, parts whose footprint has an `LCSC` field are now
priced from the local JLCPCB catalog instead of at a flat $0.05. Each part is
priced at the catalog's price break for the order's quantity of it: its count
per board times `quantity`. Below the first break, the first break's price
applies. A part sold in steps (`10-90:…,100-590:…` sells in tens) rounds an
order between two breaks up to the next one. A catalog built before price breaks were kept, or a part whose breaks
can't be read, gives the first break's price. The feed rounds prices to 3
decimals and drops breaks below $0.01 except the first, so a cheap part has one
price. A price under $0.0005 rounds to `0.000`, and a catalog with price breaks
prices such a part at $0. In a catalog from before #63, 0 meant unknown, so
those parts still get the average. Parts without an `LCSC` field,
parts the catalog lacks, and parts it has no price for still use the $0.05
average. For each unique Extended part, the estimate adds JLCPCB's Economic
PCBA fee of $3.07 once per order.

Footprints the BOM leaves out (`exclude_from_bom` or `dnp`) are no longer
bought or placed, for JLCPCB and PCBWay: `components_estimate` and
`smt_assembly` count only the parts the BOM lists.

The response adds:
- `cost_estimate.extended_parts_fee`, which `total_estimate` and `per_board`
  include. It is `$0.00` for other fab houses.
- `cost_estimate.approximate`, true when the fab house's PCB and assembly
  prices have no cited source, as all of them have none today. `notes` then
  says so.
- `components`, which lists the parts `priced_from_catalog` and those
  `estimated` at the average, each with a `reason`. A part priced from the
  catalog gives its `order_quantity`, its `unit_price` at that quantity, and
  the `price_break` that gave it, as the feed writes it (`10-99:0.002`), or
  null when the catalog has no breaks it can read for the part. When the
  order is below the part's first break, `below_minimum_order` gives that
  break's lower end: JLCPCB sells at least that many, but the estimate prices
  only the parts the boards use. A part priced at $0 has a `note` saying its
  price rounds to $0.000. It also gives the `catalog` that
  was read or why none was, with `price_breaks` saying whether it keeps them
  and, when it doesn't, a `reason`. Then `average_unit_price`,
  `extended_unique_parts`, and the references `excluded_from_bom`. Other fab
  houses get `priced_from_catalog: []` and `excluded_from_bom`.

`components_estimate`, `smt_assembly` and the totals change for JLCPCB boards,
and for PCBWay boards with footprints the BOM leaves out. The note that named a
nonexistent `generate_bom` tool is gone. `generic` estimates are unchanged.

### `evidence_source` values, the viewer's app id and the bridge's server name use `copperpour` names (minor release)

`get_editor_state` capabilities now report `evidence_source` as
`copperpour_bundled_kicad_protocol` instead of `konnect_bundled_kicad_protocol`,
and `copperpour_saved_structure_and_typed_live_context` instead of
`konnect_saved_structure_and_typed_live_context`. The old values are no longer
returned, so a caller that matches them should accept both while it talks to
older servers.

The schematic viewer's Tauri identifier is
`com.github.copperpour.copperpour.viewer` instead of
`com.github.mixelpixx.konnect.viewer`. On Linux and Windows it names the
viewer's WebView data directory under the local data directory (`~/.local/share`,
`%LOCALAPPDATA%`). The viewer stores no settings, so nothing is lost: it starts
with a new directory, and the old one can be deleted.

The plugin's native bridge sends `Server: CopperpourNativeBridge/1` instead of
`KonnectNativeBridge/1`
([#250](https://github.com/Copperpour/Copperpour/issues/250)).

### `generate_jlcpcb_order_link` (minor release)

A new `manufacturing` tool uploads a board to JLCPCB and returns the link to
its quote page ([#208](https://github.com/Copperpour/Copperpour/issues/208)):
`generate_jlcpcb_order_link(board, schematic?, include_assembly?, skip_drc?,
quantity?, thickness?, color?, surface_finish?, copper_weight?,
jlcpcb_cpl_corrections_path?)`. It writes the JLCPCB package as
`export_manufacturing_package` does and runs DRC on the board it was exported
from. Then it posts the Gerbers and drill files, and with assembly the BOM and
CPL, to EasyEDA's order endpoint. This sends the design to a third party; it
places no order. The tool comes with the `jlcpcb` build feature, which release
builds have.

`schematic` is required when `include_assembly` is true, the default. The BOM
sends the schematic's `LCSC`, `MPN` and `Manufacturer` fields. An incomplete
package, a DRC error, or a board without an Edge.Cuts outline refuses the
upload before anything is sent. `skip_drc` skips DRC.

#### Response

`upload_outcome` is `not_sent`, `sent` or `uncertain`, and `uploaded` is
`false`, `true` or `null` with it:

- `sent` with `order_url`: JLCPCB's link to the uploaded files. It asks for a
  JLCPCB login, then opens the quote page with the files loaded. `upload_id`
  is EasyEDA's id for the upload.
- `not_sent`: a refusal before the request, or a failure to build the request
  or to connect. Nothing left the machine.
- `sent` with `order_url: null`: the endpoint received the files, but its
  answer was not a success (redirects are not followed), could not be read,
  or had no link. The first two give `http_status`. A sent result does not
  prove the upload was accepted or that a quote exists.
- `uncertain`: another transport failure, which may come after the files left
  the machine. Check the earlier outcome before uploading again; don't retry
  automatically.

A failure once the request is under way keeps `order_id` and the reason, and
a failed request adds `recovery`, which says whether retrying is safe.

### Over HTTP, progress arrives on the call's own SSE response (minor release)

Over the Streamable HTTP transport, a `tools/call` that carries
`_meta.progressToken` from a client whose `Accept` header lists
`text/event-stream` is now answered with an SSE stream of its own: the call's
`notifications/progress`, then the JSON-RPC response as the last event, then
the end of the stream. Only that client sees them.

Progress no longer goes to the `GET /mcp` streams, which every client shares:
a client could see progress for a token it never sent. Those streams keep
carrying the notifications not tied to a request, such as
`notifications/tools/list_changed`.

Every other request, including a `tools/call` without a token or from a client
that accepts only `application/json`, still gets a plain JSON response.
Callers that follow the MCP Streamable HTTP specification need no change; stdio
is unchanged.

### `copperpour init` replaces the hooks of the `konnect` alias (patch release)

The `konnect` alias beside `copperpour` runs that binary, so `init` now treats
the Claude hooks an older install wrote for it as its own and replaces them
with ones naming `copperpour`. Before, both were kept and each hook ran twice
for a client that still registers the server as `konnect`. `uninstall`
removes them as well. `status` and `get_installation_info` report a hook that
only the alias holds as `different` with the new reason `alias_handler`,
instead of `other_executable`. Hooks naming a `konnect` or `copperpour` in
another directory are left alone
([#244](https://github.com/Copperpour/Copperpour/issues/244)).

### The IPC client, temp directories and bridge thread use `copperpour` names (minor release)

Copperpour names itself `copperpour-<pid>` instead of `konnect-<pid>` in every
KiCad IPC request header, and the plugin's native bridge thread is
`copperpour-native-bridge`. The schematic viewer renders into
`<temp>/copperpour-viewer-<pid>` instead of `<temp>/konnect-viewer-<pid>`.
`get_schematic_view` writes its SVG under `<temp>/copperpour-schematic-views/`
instead of `<temp>/konnect-schematic-views/`, so the path it returns changes
too; nothing reads the old directory any more, and it can be deleted. Update
any sandbox rule, log filter or temp-dir cleanup that matches the old names
([#250](https://github.com/Copperpour/Copperpour/issues/250)).

### Coordinates and sizes sent to KiCad round to the nearest nanometre (patch release)

A tool writing to a board KiCad holds open converted millimetres to KiCad's
nanometres by truncating toward zero, so a value binary cannot hold exactly,
such as `4.1` or `128.2 - 5.9`, reached KiCad 1 nm toward zero, and KiCad kept
it ([#84](https://github.com/Copperpour/Copperpour/issues/84)). Read-back
showed `122.299999`, the position file and Gerbers carried the same
nanometre, and an `R_0805_2012Metric` pad of 1.025 mm arrived as 1.024999,
which DRC reports as `lib_footprint_mismatch`
([#238](https://github.com/Copperpour/Copperpour/issues/238)). The conversion
now rounds to the nearest nanometre, a half-way value away from zero. Anchors,
pads, tracks, vias, zones, graphics and text from `place_component`,
`move_component`, `set_component_placements` and every other live board write
move by at most 1 nm and now land on the value asked for; values that were
exact are unchanged. File writes, schematic grid snapping and JSON responses
are not affected. A caller that compensated for the lost nanometre should
stop.

### JLCPCB catalog tools report unknown prices and stock as `null` (minor release)

A price or stock that the JLCPCB feed doesn't give, or gives as something other
than a number, used to be stored and reported as `0`. A caller couldn't tell
"unknown" from free or out of stock. Unknown values now survive the import:

- `download_jlcpcb_database` stores an empty or non-numeric price or stock as
  NULL. It also keeps the feed's price breaks in a new `Price_Breaks` column,
  and marks the catalog as schema version 2.
- In `search_jlcpcb_parts`, `get_jlcpcb_part` and `suggest_jlcpcb_alternatives`
  results, `price` and `stock` are now a number or `null`. So are `mpn`,
  `package`, `manufacturer`, `library_type` and `description`, which are `null`
  when the catalog holds no value. A text price that holds a number is
  reported as that number.
- With `in_stock: true` (the default), `search_jlcpcb_parts` still leaves out
  parts whose stock is unknown, and reports how many in the new
  `unknown_stock_excluded` field.
- `suggest_jlcpcb_alternatives` excludes a part with unknown stock and counts it
  in the new `exclusions.unknown_stock_count`. It used to count such a part in
  `below_min_stock_count`. A part with an unknown price ranks after the parts
  with a known price, as before.
- A catalog row with no LCSC number is now an error instead of a missing result.
- `get_jlcpcb_database_stats` adds `schema_version`. For a version 2 catalog it
  also adds `unknown_price_count` and `unknown_stock_count`.

A catalog built before this change stores unknown values as 0, which can't be
told apart from a real 0. Its zeros are reported as they are. The catalog tools
add a `catalog_note` asking for a rebuild with
`download_jlcpcb_database` and `force: true`, and they don't report
`unknown_stock_excluded`.

Callers that read `price` or `stock` as a number must accept `null`.

### JLCPCB CPL rotations: rules backed by observations, unverified families warned (minor release)

`export_manufacturing_package` with `fab_house: "jlcpcb"` changes the CPL
rotation of one footprint, and reports more:

- The built-in policy becomes `copperpour-jlcpcb-cpl-v2`. Its
  `USB_C_Receptacle_HRO_TYPE-C-31-M-12` rule (+180) is withdrawn: it turned a
  correctly rotated connector upside down. The footprint is now unverified: it
  keeps KiCad's rotation and is listed in `warnings`. The SOIC-8 rule is
  unchanged.
- `warnings` now lists unverified matches and the polarized or multi-pin
  footprints no rule covers (all but resistors, capacitors, inductors, fuses,
  fiducials, test points and mounting holes; resistor arrays are reviewed); the
  package is not marked incomplete for them, but the summary no longer says
  "No warnings".

The `jlcpcb_cpl_corrections` policy file gains optional `footprint_exact`,
`status: "unverified"`, `evidence` (with `lcsc` and `side`),
`rotation_insensitive_prefixes`, `rotation_sensitive_prefixes` and `note`. A
rule whose `rotation_degrees` disagrees with its own `evidence` is refused, and
so is a bottom-side observation. Existing v1 files stay valid.

### `kicad_cli_timeout_seconds` sets the long kicad-cli timeout; a timed-out kicad-cli is killed (minor release)

The timeout of long kicad-cli operations (DRC, ERC, exports, upgrades) was a
fixed 600 s. The new config key `kicad_cli_timeout_seconds` sets it (default
600, so nothing changes without it; 0 is read as 1). A call that times out now
kills kicad-cli instead of leaving it running, then as a zombie.

### Catalog tools report a missing or unreadable JLCPCB catalog alike (minor release)

The tools that read the local JLCPCB catalog now find it the same way (the
tool's `db_path` or `output_path` argument where it has one, then the
`jlcpcb_db_path` setting, then the default path) and
report a missing or unreadable one in the same words
([#209](https://github.com/Copperpour/Copperpour/issues/209)):

- no path: `no catalog path: jlcpcb_db_path is not set and the home directory is unknown`;
- no file: `no catalog at <path>; run download_jlcpcb_database to build it`;
- unreadable: `cannot read the catalog at <path>: <error>`.

Where a tool reports the catalog as an object, it is `{ read, path, reason }`:
`path` when there is one, `reason` when the catalog wasn't read.

- `add_schematic_component` and each `placed` entry of
  `batch_place_components` add `lcsc_catalog` when the symbol has an LCSC
  number: the catalog report, plus `part_found` when the catalog was read.
  Before, a missing or unreadable catalog left `MPN`, `Manufacturer`,
  `Datasheet` and `Description` unfilled without saying so. Placement still
  succeeds without the catalog. Their `lcsc_id` description now names the
  `jlcpcb_db_path` setting instead of the old `~/.konnect/jlcpcb.db` path.
- `import_jlcpcb_part` adds `lcsc_catalog` when EasyEDA has no datasheet and
  the catalog's is used instead.
- `get_datasheet_url` adds `local_catalog_error` when the catalog can't be
  read, and its "not found" `note` gives the reason the catalog wasn't read.
  Before, an unreadable catalog was passed over as if it had missed. A part
  whose `Datasheet` is NULL is now a miss, where the lookup used to fail on it,
  and the catalog is opened read-only. The LCSC API's URL is read as
  `enrich_datasheets` reads it: trimmed, with an empty URL or `~` taken as no
  datasheet, where `get_datasheet_url` used to return them as given.
- `enrich_datasheets` keeps its fields. `local_catalog_error`, the skipped
  reason and the refusals of an explicit `db_path` use the wording above.
- `estimate_cost`'s `components.catalog.reason` uses the wording above.
- `search_jlcpcb_parts`, `get_jlcpcb_part`, `list_jlcpcb_categories` and
  `suggest_jlcpcb_alternatives` refuse a missing catalog with the wording above,
  in place of `JLCPCB database not found. Run download_jlcpcb_database first.`,
  and with no catalog path in place of `Cannot locate the JLCPCB database …`.
  An unreadable catalog is still a `handler_error` for them and for
  `get_jlcpcb_database_stats`, now with the wording above. The stats still
  report `exists: false` for a missing catalog. All five open the catalog
  read-only; only `list_jlcpcb_categories` did before.

### `update_footprints_from_library` no longer replans `graphics` after an apply for a polygon that repeats its first point (patch release)

892 of KiCad 10.0.8's stock footprints have a polygon whose last point
repeats its first. KiCad keeps that point when it loads a board from its
file, but drops it when refresh sends the footprint over the API. So after
an apply, every later dry run planned `graphics` for that footprint again
([#320](https://github.com/Copperpour/Copperpour/issues/320)). Refresh now
ignores a closed outline's repeated last point when it compares, and the dry
run after an apply plans no change. What refresh sends KiCad is unchanged.

### `update_footprints_from_library` stops planning pad changes for corner rounding (patch release)

A dry run planned `pads` for any footprint with a circular or rectangular
pad, though KiCad's DRC reports no `lib_footprint_mismatch` for it
([#254](https://github.com/Copperpour/Copperpour/issues/254)). KiCad
reports its default corner rounding, 0.25, on every pad, where the library
build leaves 0. The comparison now ignores corner rounding on shapes other
than rounded and chamfered rectangles, the only ones that use it, so such
footprints plan no change: a board whose footprints match their libraries
dry-runs to `noop` and an apply leaves them alone. Real differences are
still planned: a footprint whose board copy lacks the library's
attributes, properties or text settings still reports `attributes`,
`metadata` or `graphics`.

Graphics still compare exactly, which is stricter than DRC: KiCad's
library-parity check accepts graphic points within 10 nm. A board copy
whose points drifted by a nanometre or a few still plans a `graphics`
change that DRC does not flag, and the update corrects the drift. A caller
that discounted planned `pads` changes as noise no longer needs to.

### `update_footprints_from_library` refreshes footprints with pad fabrication properties or a reference point on KiCad 10.0.7+ (minor release)

Typed library refresh refused a library footprint whose pads have a
fabrication property, `(property pad_prop_…)`, or that has a reference
point, `(point …)`, as `unsupported_library_footprint`
([#283](https://github.com/Copperpour/Copperpour/issues/283)). 1,364 of
KiCad 10.0.8's stock footprints have pad properties (heatsink, BGA,
mechanical, fiducial) and 617 have a reference point, among them the DIP
packages.

On KiCad 10.0.7 and later, refresh now reads both:

- Each pad's property is sent as the pad's fabrication property, as KiCad
  loads it from the file. A pad whose property differs from its library
  pad plans `pads`.
- Each point is sent as a child of the footprint, placed, turned and
  mirrored to the back as KiCad places it. A point that differs from the
  library's, or that one side has and the other doesn't, plans `graphics`.

KiCad before 10.0.7 can't take either over its API, so there refresh still
refuses these footprints as `unsupported_library_footprint`, with a message
that names KiCad 10.0.7. Footprints with neither clause refresh as before on
every version.

Many of these footprints also set a pad's `zone_connect`, which refresh
reads as well since
[#300](https://github.com/Copperpour/Copperpour/issues/300). A footprint with
a clause refresh still refuses is still refused, and the message names that
clause.

### `update_footprints_from_library` refreshes footprints with pad zone connections or thermal relief settings (minor release)

Typed library refresh refused a library footprint whose pads set a zone
connection, `(zone_connect N)`, or thermal relief settings,
`(thermal_bridge_angle …)`, `(thermal_bridge_width …)` or `(thermal_gap …)`,
as `unsupported_library_footprint`
([#300](https://github.com/Copperpour/Copperpour/issues/300)). 1,141 of KiCad
10.0.8's stock footprints set a pad zone connection and 137 a pad spoke
angle, among them the exposed-pad packages and the plated mounting holes.

Refresh now reads them on every KiCad 10 version:

- Each pad is sent with its zone connection and thermal settings, as KiCad
  loads them from the file. A pad without a connection inherits one, and a
  pad without a spoke angle gets KiCad's default for its shape: 45° for a
  round pad, 90° for the others.
- A pad whose connection or thermal settings differ from its library pad
  plans `pads`. That includes a placed pad that inherits its connection but
  whose spoke angle, spoke width or gap was changed on the board. Refresh
  used to leave such a pad's settings out of the comparison; it now restores
  the library's.

A footprint that also has a pad fabrication property or a reference point
still needs KiCad 10.0.7 for those, as before.

A footprint-level `(zone_connect …)` is still refused, and so is a footprint
with any other clause refresh doesn't read, with the clause named.

### `list_jlcpcb_categories` lists the values `search_jlcpcb_parts` accepts as `category` (minor release)

New tool in the `integration` toolset. Without arguments it lists the
top-level category groups of the local JLCPCB database, each with
`part_count`, `in_stock_count` and `subcategory_count`. With `contains`, it
lists every full category name (`Group / Subcategory`) containing that text,
case-insensitive, with `part_count` and `in_stock_count`.

`search_jlcpcb_parts`' `category` filter now matches `%` and `_` literally,
as the query words already did; it was a substring match before and remains
one. `get_jlcpcb_database_stats` adds `category_count`.

### Live PCB writes with no PCB editor open say so (patch release)

With KiCad running and no PCB editor open, live PCB writes such as
`set_board_title_block`, `add_board_text`, `set_component_placements` and
`update_footprints_from_library` still refuse and leave the board file alone.
The refusal no longer says KiCad "may hold this board open". It now says that
KiCad reports no PCB editor at the endpoint, and asks the caller to open the
board in the PCB Editor and retry. The result is still an error of the same
shape (`update_footprints_from_library` keeps its `conflict` diagnostic).
Callers matching the old sentence should match the new one.

### a move or a wire delete judges a junction dot by its exits (patch release)

The tools that re-judge junction dots where pins moved or went away
(`move_schematic_component`, `rotate_schematic_component`,
`mirror_schematic_component`, `move_region`, `replace_component`,
`delete_schematic_component`, `bulk_move_schematic_components`,
`batch_place_components`, `batch_delete` and
`batch_delete_schematic_components`) and the wire deletes
(`delete_schematic_wire`, `batch_delete_schematic_wire`) used to keep every dot
with two or more wires under it, and the first added one only where a pin
landed mid-span on exactly one wire. A pin moved onto a wire corner got no dot,
and a T whose branch was deleted kept its dot at the corner left.

Now each dot at a point they touch is judged by the count of exits the wire
tools write dots by (see *wire tools dot a T built from wire ends*)
([#136](https://github.com/Copperpour/Copperpour/issues/136)). A dot is kept at
three or more exits and goes below, and a pin that makes three gets one. So a
pin landing on a corner gets a dot, and a dot at a plain corner, at two wire
ends meeting in line, or at one wire ending on a pin goes. Where a wire passes
mid-span and another wire is at the point, as at a crossing, a collinear
overlap or a T whose wire was not split, only a dot (or a label over them)
joins them, so none is added there and none removed. A pin under a no-connect
gets no dot, and bus points are left alone. When a sheet's pins cannot be
resolved, a dot with a wire under it is kept. Schemas and response shapes are
unchanged. A caller that added a dot after such a move, or removed one after
such a delete, can drop that step.

### `connect_to_net` stubs refuse to join another net (patch release)

`connect_to_net`, and `batch_connect_to_net` with `stub_length` above 0, drew
the stub with no check of what it met. A stub ending on another pin, or
running over one, dotted it, so that pin joined the requested net and the call
still reported success
([#117](https://github.com/Copperpour/Copperpour/issues/117)).

A stub is now checked before it is written. It may join only what a label
named `net` on the pin would: the pin's own net, and every item already on
`net`. In `batch_connect_to_net` that includes every pin the call names.

- With `direction: "auto"`, a stub that would join another net turns across
  the pin instead, to either side, and never runs back over the symbol. A pin
  given by coordinates whose outward direction is unknown tries all four. The
  response's `direction` names the one drawn. A stub turned up or down keeps
  the outward label rotation, so its text still runs away from the symbol.
- When the named direction, or every `auto` one, would join another net, or a
  placed symbol's pins cannot be resolved so the check cannot see them,
  `connect_to_net` refuses with `plan_blocked` and writes nothing. `reasons`
  holds one entry per direction tried.
- `batch_connect_to_net` skips that pin, adds
  `"<reference>.<pin_number>: <reasons joined by '; '>"` to `errors`, and still
  writes the other pins.
- `batch_connect_to_net` now sets `isError` when it connected no pin and
  `errors` is not empty, as `batch_connect_pins` does. That also covers a call
  whose every pin failed to resolve, which used to report success.

A zero-length stub, a label on the pin, is unchanged.

### The operating-rules skill is now `copperpour` (minor release)

The bundled skill that holds Copperpour's operating rules installs as
`copperpour` instead of `konnect`: `~/.claude/skills/copperpour/` (Codex:
`~/.agents/skills/copperpour/`), frontmatter `name: copperpour`, and
`copperpour/SKILL.md` in `status` and `get_installation_info`. The bundled
agents preload it under the new name. `init` removes the `SKILL.md` and
`references/reliability-contract.md` it wrote under `konnect/`, and the
directory once it is empty; files you added there are kept, and a `konnect`
or `konnect/references` that is a link is not followed. `uninstall` does the
same. `copperpour skill konnect` still prints the rules. Update your own
skills or agents that preload `konnect`
([#239](https://github.com/Copperpour/Copperpour/issues/239)).

### Placements refuse to land a pad on another net's copper (minor release)

`set_component_placements`, `move_component` and `rotate_component` now check
a live board before they move anything
([#96](https://github.com/Copperpour/Copperpour/issues/96)). A pad dropped on
another net's via makes KiCad re-net the via to the pad's net, silently, and
DRC cannot see the change afterwards; a pad dropped on a track shorts it. For
each moved footprint the tools ask KiCad for its pads' copper outlines
(`GetPadShapeAsPolygon`) on every copper layer the pad has copper on
(`CheckPadstackPresenceOnLayers`), move them to the planned pose, and test them
against every via, track and arc of another net on that layer. Only overlap
counts: touching is a conflict, a near miss is not. Clearance, zones, and the
pads of other footprints, including two footprints of one batch, are not
checked. Copper with no net is never the same net as anything.

A move that would put a pad on such copper is now refused as `plan_blocked`
before any change: no commit is opened and nothing moves, and
`set_component_placements` refuses the whole batch. `error.reasons` names each
conflict in words, and `copper_check.conflicts` lists each as `reference`,
`pad`, `pad_net`, `layer`, `item_kind` (`via`, `track` or `arc`), `item_uuid`
and `item_net`. A check that cannot complete, for example because KiCad gives
no outline for a pad, refuses the call too, and nothing moves. A caller that
puts a part on such copper on purpose, to remove the copper next, passes
`allow_copper_conflicts: true`.

All three tools take two new optional booleans, both default `false`:

- `allow_copper_conflicts: true` applies the move anyway and still returns the
  conflicts, with a `warning`.
- `dry_run: true` moves nothing and returns the check, `dry_run: true`,
  `source`, and `count` and `placements`, each footprint's `reference` with its
  `current` and `target` pose (`x`, `y`, `rotation`).

Each success response of the three tools, and the `plan_blocked` refusal, now
carries `copper_check`. On a live board it holds `status` (`clear` or
`conflicts`), `conflict_count`, `conflicts`, and `coverage`: `pad_count`, the
moved pads tested; `layers`, the copper layers they were tested on; and
`via_count`, `track_count` and `arc_count`, the copper read from KiCad. The
other response fields are unchanged.

Holes are not checked. Only a pad's copper is tested and an NPTH pad has none,
so a footprint whose only pads are NPTH, such as `MountingHole_3.2mm_M3`,
reports `status: "clear"` with `pad_count: 0` and `layers: []`: a mounting
hole moved onto a track reads as clear. Read `clear` with a `pad_count` of 0
as nothing tested.

The closed-file path cannot run the check, because it needs KiCad's own pad
shapes. With no live KiCad the tools still edit the saved board as before, and
report `copper_check` as `{"status": "not_run", "reason": "no_live_board",
"detail": …}`: read that as no check, never as a pass. A `dry_run` there reads
the poses from the file and writes nothing. Open the board in KiCad to have
placements checked.

### Placement refusals Copperpour makes itself say so, with an error kind (patch release)

On a live board, `set_component_placements`, `move_component`,
`rotate_component` and `align_components` refuse some requests themselves,
on what they read from KiCad, before KiCad keeps any change
([#240](https://github.com/Copperpour/Copperpour/issues/240)):

- a rotation that is not a multiple of 90° of a footprint holding a
  rounded rectangle or a textbox;
- a footprint holding an item Copperpour cannot carry along, such as a
  barcode (`kiapi.board.types.Barcode`) or a table
  (`kiapi.board.types.Table`);
- a reference no footprint on the board carries, or, in a
  `set_component_placements` batch, one two footprints carry;
- a copper check that could not complete.

These refusals were plain text that blamed KiCad: "KiCAD rejected the …
over IPC: … KiCAD is reachable and may hold this board open …", and for
`align_components` "IPC align error: KiCad batch failed; changes dropped: …".
They now read `The {what} was not written: {reason}. The board file was not
modified.`, where `{what}` is `move`, `rotation`, `component placement
batch` or `alignment`, and carry an `error`:

| Refusal | `error` |
|---|---|
| A rotation that is not a multiple of 90° | `invalid_argument`, `field` `rotation` or `placements[i].rotation` |
| A reference missing, or held twice | `invalid_argument`, `field` `reference`, `placements[i].reference` or `references[i]` |
| An item Copperpour cannot carry | `unsupported_capability`, `capability` the tool's name, `kicad_version` null |
| A copper check that could not complete | `plan_blocked`, `operation` the tool's name, `reasons` holding the refusal |

An `invalid_argument`'s `reason` is the refusal's text. Nothing was changed
on the board: the refusal comes before any change is sent, or inside a
commit that is then dropped. A refusal KiCad itself returns keeps the
"KiCAD rejected …" wording and has no kind. A caller that matched the old
sentences should match `error.kind` instead.

### The project-file writers refuse a `.kicad_pro` changed after their read (patch release)

`set_design_rules`, `set_predefined_sizes`, `create_netclass` and
`assign_net_to_class` now replace the board's `.kicad_pro` only while it still
holds the text they read. Until now each replaced it unconditionally, so a
project file that KiCad, another server or a concurrent HTTP call rewrote in
between was put back to the older read, and that change was lost while both
calls reported success
([#153](https://github.com/Copperpour/Copperpour/issues/153)).

A file changed before the write now returns `conflict`, with the project file
in `paths`, and is left as the other writer left it. Retry the call to apply
the change to the file as it is now. A file that no longer holds the change
when read back after the write returns `mutation_outcome_uncertain`; read the
project file before retrying. Arguments and successful responses do not change.

The four writers also ask for KiCad's project lock again at the write, so a
KiCad program that opened the project after the first check is refused with
`unsafe_file_fallback`, as before the read. Board file fallbacks and the
symbol-library writers now share the same revision-checked write: their
`conflict` message reads "The board '…' changed after Copperpour read it, …
Reload it and retry.", and a symbol library's `mutation_outcome_uncertain`
`reason` names "the symbol library" instead of "the library". Kinds and fields
are unchanged.

### Footprints with a reference point can be moved and rotated on KiCad 10.0.7+ (patch release)

KiCad 10.0.7 started sending a footprint's reference point, its `(point …)`,
as a child of the footprint (`kiapi.board.types.ReferencePoint`). 617 of
KiCad 10.0.8's stock footprints have one, among them the DIP packages. On
KiCad 10.0.7 and later, `move_component`, `rotate_component`,
`set_component_placements` and `align_components` refused every move of such
a footprint, as an item Copperpour could not carry along
(`unsupported_capability`, [#270](https://github.com/Copperpour/Copperpour/issues/270)).

They now move and turn the point with the footprint, about its anchor, as
KiCad does. Nothing else changes. Footprints holding other items Copperpour
cannot carry, such as a barcode or a table, are still refused the same way.

### `rename_schematic_net_label` (minor release)

A new `sch_hierarchy` tool renames placed net labels in place:
`rename_schematic_net_label(schematic, new_name, uuid? | net + x + y | net +
scope, allow_merge?, allow_split?)`. `uuid` chooses one label, as
`list_schematic_labels` reports it; `net` with `x` and `y` chooses the one label
of the name at that position; `net` with `scope` chooses every label of the
name, `sheet` in this file, `hierarchy` in this file and every sheet file below
it, as `set_schematic_title_block` scopes. Only each label's name string is
rewritten, so its uuid, position, rotation, effects and fields stay as written;
the files are written in one transaction, refused while KiCad holds a target or
the project's root schematic open
([#146](https://github.com/Copperpour/Copperpour/issues/146)).

`new_name` is written as eeschema's label dialog writes it: `/` as `{slash}`,
line breaks dropped, an empty name refused. `net` is matched in that form, so a
label written with a raw `/` is found too; two labels of the name at one
position return `ambiguous_target` with their uuids. Bus names, names holding a
text variable, names nesting braces more than 16 deep, and a name that a bus on
a renamed label's sheet carries as a member, bus aliases included, are refused.

KiCad joins nets by name: on one sheet, wires that share a name; across
sheets, nets whose chosen driver is global (a global label, a power symbol not
`(power local)`, or a hidden `power_in` pin of another symbol), by the global
names they carry and by a global name such a net did not choose;
and a sheet pin with the hierarchical labels of its name. The check follows
those rules over the whole hierarchy. A rename that would join two nets
returns `plan_blocked` naming them, unless `allow_merge`; one that would break a
net apart, unless `allow_split`. Under `hierarchy`, sheet pins of the name in
the files reached are renamed with their labels. A hierarchical label whose
sheet pin is not in the files reached is renamed alone, which breaks that
connection: a split.

The response gives `old_name`, `new_name`, `count`, `labels` (`uuid`, `type`
as the file's tag, `file`, `x`, `y`) and `sheet_pins`, each read back from the
written file; `merged` and `split` as allowed; `two_names` for each renamed
label's wire left with another name (KiCad's `multiple_net_names`);
`sheet_pins_left` for the sheet pins that kept the old name; `hierarchy_root`,
the root the check read from; and `source: "file"`. Until now a rename was
`delete_schematic_net_label` and `add_schematic_net_label`, which loses the
uuid, the effects and a global label's fields, and needs the position,
rotation and shape read back first. No existing tool's arguments or responses
change. `sch_hierarchy` rises from 15 to 16 tools; `sch_wiring`, which holds
the other label tools, is at its 20-tool cap.

### `renumber_sheet_pages` numbers each placement of a reused sheet file (minor release)

`renumber_sheet_pages` failed with `duplicate transaction target` on a
hierarchy that places a sheet file holding sheets more than once and changes
the pages of those sheets, since it prepared a write of that file at each
placement ([#351](https://github.com/Copperpour/Copperpour/issues/351)). It
now writes each file once, with a page record for every
placement of each sheet in it, as eeschema keeps them; the walk order and the
numbering are unchanged. Each entry of `pages` carries `path`, the sheet
instance's own hierarchy path (its record's path plus its uuid), since one
`sheet_name` and `file` now appear once per placement.

### `repair_instance_metadata` (minor release)

A new `sch_hierarchy` tool repairs the placed-symbol instance records that make
every write to a sheet fail as `stale_target`
([#128](https://github.com/Copperpour/Copperpour/issues/128)):
`repair_instance_metadata(schematic, dry_run?, expected_plan_revision?)`;
`sch_hierarchy`'s description now names it. It drops a path of the owning
project that its sheet tree does not give the file, a repeat of a path a symbol
already records, and every record under a project name that no candidate
`.kicad_pro` defines; the candidates are the project files in the sheet's
directory and those above it, as for ownership. It adds each path the owning
project gives the file and a symbol does not record, with the reference and
unit of a dropped record at that path, as a renamed project's records have,
else with the symbol's Reference and unit. A record of another project that a
candidate defines, or one with no project or path, is kept, and the repair is
refused. A project in another directory that places the sheet through `../` is
not a candidate, so its records are dropped; the dry run lists them first.

`dry_run` defaults to true and returns `status` (`ready`, `partial`, `noop` or
`blocked`), `project`, `instance_paths`, `plan_revision`, the `drop`, `add`
and `keep` records (each `project`, `path`, `symbols`, and for `drop` and `keep`
a `reason`), `stale_after`, `applied: false` and `source: "file"`.
`stale_after` says why the sheet would still be refused once repaired, or is
null; with it, a plan that changes the sheet is `partial`, one that does not is
`noop`. Apply requires `expected_plan_revision` and returns the same keys with
`status: "applied"` and `applied: true`, or `noop` when there is nothing to
write. It returns `plan_blocked`, naming each kept record, for a plan the dry
run calls `blocked`; `stale_target` when the sheet or its project changed since
that dry run, or when the text it prepared would change more than instance
records; and `conflict` while KiCad holds the sheet or its project's root
schematic open, or when the sheet changed after it was read. A file that is not
the text written is `mutation_outcome_uncertain`. A missing sheet is
`file_not_found`; a sheet with no `(uuid …)`, or of a project that lists another
top-level sheet or gives its root another uuid, `invalid_argument`; one whose
project cannot be told, `conflict`. No existing tool's arguments or responses
change.

### `replace_board_outline` (minor release)

A new `pcb_board` tool replaces the board outline with closed contours of
lines and arcs ([#47](https://github.com/Copperpour/Copperpour/issues/47)):
`replace_board_outline(board, contours, dry_run?, expected_plan_revision?)`.
Each contour is an ordered list of `{type: "line", start, end}` and
`{type: "arc", start, mid, end}`, points as `{x, y}` in mm, the line and arc
`set_footprint_graphics` takes. Each primitive ends where the next starts, and
the last where the first starts. A contour inside an outline is a cut-out, and
one inside a cut-out is another outline, as KiCad reads them.

`dry_run` defaults to true: it checks the contours, lists under `replaced` the
board-owned Edge.Cuts shapes it would delete, and returns `plan_revision`. An
apply takes `dry_run: false` and that revision as `expected_plan_revision`. If
the board's Edge.Cuts shapes, the contours or the source have changed since,
the apply is refused as `stale_target`, as `delete_zone` refuses a stale
revision. Edge.Cuts shapes that footprints own are left alone and counted in
`footprint_edge_cuts_count`; the checks below do not include them. Text and
dimensions on Edge.Cuts are not shapes and stay.

Before writing, it refuses with `invalid_argument`, naming the primitive as
`contours[i][j]`: a joint whose two points differ at all; a line of 0.001 mm or
less, or an arc of 0.001 mm or less measured start to mid to end, as KiCad
measures them; an arc whose three points lie on a line, or one so nearly
straight that its centre lies beyond the ±2147.483637 mm KiCad keeps, as does
any coordinate beyond it; and primitives that cross or touch anywhere but at
their shared joint. Arcs are checked as chords within 0.001 mm of them.

On a board KiCad holds, the delete and the draw are one commit and one undo
step; otherwise the saved file is edited. Either way the outline is read back,
and a read-back that differs returns `mutation_outcome_uncertain`. KiCad may
store an arc reversed, with its own midpoint as `mid`, so the read-back
compares arcs by their end points and circle. The response gives each
contour's `role`, the line and arc counts, the box as `get_board_extents` names
it (`x_min` to `height`), `replaced`, `drawn` and `source`.

No existing tool changes. `pcb_board` rises from 17 to 18 tools.

### `replace_component` embeds a symbol once per sheet (patch release)

`replace_component` looked for the new symbol's embedded copy by the text
`(symbol "<lib_id>"`, but the copy it and `update_symbols_from_library` write
has the name on the line after `(symbol`. So the second part replaced by one
symbol embedded another copy in `lib_symbols`
([#315](https://github.com/Copperpour/Copperpour/issues/315)). It now finds
the copy among `lib_symbols`' children by name, as
`update_symbols_from_library` does, wherever the name sits. A sheet that
already holds two copies keeps them until KiCad saves it, which keeps one.
Arguments and response are unchanged.

### Footprints with square-cornered rectangles rotate off-axis over IPC (patch release)

`rotate_component` and `set_component_placements` refused any non-90° rotation
of a footprint holding a rectangle graphic, because KiCad sends every
rectangle with a `corner_radius`, 0 for square corners
([#224](https://github.com/Copperpour/Copperpour/issues/224)). Such a
rectangle now rotates into a polygon, as KiCad's own rotation does, so stock
footprints such as `C_0805_2012Metric` rotate to 45°. Only a rectangle with a
positive corner radius is still refused, and the refusal now names the
footprint and the graphic's layer, for example
`cannot rotate footprint 'Y1' by a non-90° angle: its rounded-rectangle graphic
on F.Fab has no off-axis form`. The textbox and unsupported-item refusals of
the same tools, and of `move_component` and `align_components`, name the
footprint too. A caller that matched the old message text should match the
new one, or rotate that footprint by a multiple of 90°.

### `route_specctra_dsn` keeps Freerouting's JVM crash reports out of the working directory (patch release)

The Freerouting JVM inherits Copperpour's working directory, usually the KiCad
project, so a HotSpot crash wrote `hs_err_pid<pid>.log` there, and could dump
core there. The JVM now starts with `-XX:ErrorFile` pointing at the
directory that already holds Freerouting's logs (`$XDG_STATE_HOME/freerouting`,
else `~/.local/state/freerouting`, created if missing), or at the temporary
directory when that one is relative or cannot be created, and with
`-XX:-CreateCoredumpOnCrash`. Look for crash reports there; nothing changes in
the tool's arguments or responses.

### `route_specctra_dsn` reads Freerouting's log incrementally (minor release)

Progress and `unrouted_connections` come from Freerouting's own log. Each poll
used to read only the last 256 KB of it, while one optimizer pass can write
over a megabyte of DEBUG lines between two lines that say where the job
stands. On a long optimizer run, progress froze on an old pass, and
`unrouted_connections` came back `null` on a fully routed board, so the call
could not tell a complete board from an incomplete one.

Each poll now reads what the log gained since the previous one, keeps a line
cut by a read until it is complete, and remembers the latest activity and
unrouted count. The first read still starts 256 KB from the end; a log that
becomes shorter than what was read is read again from its tail. Callers need
no change: on long runs, progress and `unrouted_connections` now follow the
job to its end.

### `route_specctra_dsn` survives unanswered job polls (minor release)

A JVM short of CPU, or in a long garbage collection, can stop answering for
more than 30 seconds in the middle of a long route. The first job poll left
unanswered used to fail the call with `Freerouting MCP request 'tools/call'
timed out`, and the routing done so far was lost. Up to 10 polls in a row may
now go unanswered: each one is reported as progress, `Freerouting not
answering, 3/10 polls missed in a row (12m05s)`, and the job is polled again.
The next answer resets the count; the 11th unanswered poll in a row fails the
call as before. The overall timeout still bounds the whole run.

The late answer to a poll that was given up is skipped instead of failing the
call as an unexpected response id. Callers need no change.

### `route_specctra_dsn` refuses negative `router_settings` numbers, before Java starts (minor release)

Freerouting takes a negative cost, count or distance without a warning and
routes with it, and none of its settings has a meaning below zero. A negative
number in `router_settings` was sent as given. The call now fails with
`invalid_argument` before the JAR is looked up, so no Java process starts and
no SES is written. `field` is the path of the first negative value, such as
`router_settings.scoring.via_costs`, and the message names every one, such as
`router_settings.scoring.via_costs is -5`.

Only the values that would be sent are checked: a `router_settings` value that
a named argument replaces (`max_passes` over `autorouter.max_passes`, for
example) is not sent and is not refused. Remove the sign, or the setting, and
call again.

### `route_specctra_dsn` accepts `optimize_seconds` (minor release)

New optional argument `optimize_seconds` (0 to 86400). Once routing is complete
and Freerouting's optimizer has started (`optimizer_enabled`), the call lets it
run that many seconds, then keeps the best board found so far, stops the job and
writes that board to `ses_output_path`. The result then has `final_state`
`OPTIMIZATION_STOPPED`. The board is the best one so far: Freerouting
republishes it at the start and end of every optimizer pass, and works
candidates on copies. It is complete only if the router finished: the result's
`last_activity` gives its unrouted count.

`overall_timeout_seconds` (900 by default) still bounds the whole call, and a
call that reaches it keeps no board. Raise it above the routing time plus
`optimize_seconds`.

The optimizer is seen in Freerouting's log, read as for progress, or in the
job's `stage`. When neither shows it, the optimizer runs to its end as before.

Until now the only bounds were `overall_timeout_seconds`, which kills the job
and keeps nothing, and `job_timeout_seconds`, whose `TIMED_OUT` job has no
output in Freerouting. Its description now says so. Calls without
`optimize_seconds` behave as before.

### `route_specctra_dsn` sizes its default overall timeout for `optimize_seconds`, and refuses one that leaves no room for it (minor release)

The optimizer window opens only once routing is done, but the overall timeout
defaulted to a flat 900 s: with `optimize_seconds` above that, the call was
killed while the optimizer was still inside its window, and no board was kept.
Without `overall_timeout_seconds`, the default is now 900 plus
`optimize_seconds`, at most 86400. A call without `optimize_seconds` keeps
900.

A call that gives `optimize_seconds` with an `overall_timeout_seconds` that
does not exceed it now fails with `invalid_argument` and `field`
`overall_timeout_seconds` before the JAR is looked up, so no Java process
starts and no SES is written. Raise `overall_timeout_seconds` above the
routing time plus `optimize_seconds`, or drop it to take the default.

The largest `optimize_seconds` is now 86399, in the schema and in the
tool's own check: `overall_timeout_seconds` is at most 86400 and must exceed
it, so a window of 86400 could never run. A call with `optimize_seconds`
86400 now fails at the schema with `invalid_argument` and `field`
`optimize_seconds`: lower it to 86399 at most.

The `overall_timeout_seconds` schema no longer carries `"default": 900`; its
description states the default.

### `route_specctra_dsn` takes `plane_nets` and `plane_as_obstacle` (minor release)

Two new optional arguments, passed to Freerouting's job settings under its own
names:

- `plane_nets` (array of net names): nets Freerouting treats as power-plane
  nets, with plane routing mode and cheaper vias to the plane. A `(plane ...)`
  declared in the DSN already marks its net the same way, so this matters for a
  DSN whose planes are not declared.
- `plane_as_obstacle` (boolean): whether copper pours block foreign traces
  (Freerouting's default is false).

Calls without these arguments behave as before: nothing is sent for them.

### `route_specctra_dsn` reports progress and returns `last_activity` (minor release)

A `tools/call` that carries `_meta.progressToken` (a string or a number) now
receives MCP `notifications/progress` while `route_specctra_dsn` runs: the
routing pass with its unrouted connections and violations, then each optimizer
pass with its score, read from the job's own lines in Freerouting's log. An
unchanged job still reports once a minute. All of a call's notifications are
written before its response. Calls without a token get no notifications.

The result gains `last_activity`, the last state read from the log (for example
`"pass 17: 0 unrouted, 218 violations"`), or `null` when the log could not be
read. Callers need no change.

The log is `$FREEROUTING_LOG` when set, else
`$XDG_STATE_HOME/freerouting/logs/freerouting.log` (by default under
`~/.local/state`), where Freerouting writes it on Linux. Elsewhere, set
`FREEROUTING_LOG` to the file Freerouting writes; without it, progress carries
only the job state and pass number, and `last_activity` is `null`.

### `route_specctra_dsn` sends the KiCad project's edge and hole rules, and takes `project_path` (minor release)

Freerouting does not find the board edge clearance or the hole rules in a
Specctra DSN: KiCad leaves the first out of it, and the hole rules have no
Specctra form. Through its job API Freerouting then routed with none at all,
so traces could run up to the board edge and drilled holes.

`route_specctra_dsn` now reads the KiCad project and sends three of its design
rules, in micrometres:

| `.kicad_pro` rule (mm)        | Freerouting setting           |
|-------------------------------|-------------------------------|
| `min_copper_edge_clearance`   | `copper_to_edge_clearance_um` |
| `min_hole_to_hole`            | `hole_to_hole_um`             |
| `min_hole_clearance`          | `hole_clearance_um`           |

- The project is the new optional `project_path` argument, else the only
  `.kicad_pro` next to the DSN, else the only one in its parent folder. With
  several in a folder none is guessed and no project rule is sent.
- A rule at 0 or absent is not sent: Freerouting keeps its own default.
- `router_settings` and the named arguments win over a project rule. What the
  caller asked for is still refused when Freerouting does not apply it.
- A project rule that Freerouting does not apply (Freerouting 2.5.0 has no
  `hole_to_hole_um`, and a JAR without `update_job_settings` takes none) does
  not refuse the run: it is listed in the answer.
- A `project_path` that is not a file is refused with `file_not_found`; one that
  is not a `.kicad_pro`, or a named or found project that is not readable
  JSON, with `invalid_argument` on `project_path`. Nothing is routed.

The answer has a new `project_rules` object: `project_path` (the project read,
or null), `sent` (the settings taken from it), `not_applied` (as
`"key: reason"`), and `note` (why no project was used, or null).

A DSN routed next to a `.kicad_pro` can come out different from before, with
more clearance at the board edge and around holes. To use other values, set
these settings in `router_settings`: they win over the project's.

### `route_specctra_dsn` takes `router_settings` and reports `settings_not_applied` (minor release)

New optional argument `router_settings` (object): any of Freerouting's router
settings, in the JSON shape its `get_effective_settings` returns (for example
`{"scoring": {"via_costs": 80}, "hole_clearance_um": 200}`), passed through as
given. The named arguments (`max_passes`, `optimizer_max_passes`,
`plane_nets`...) are deep-merged on top and win. Its improvement threshold,
`router_settings.optimizer.improvement_threshold`, is refused above 0 and
below 0.1 like `optimizer_improvement_threshold`, when no
`optimizer_improvement_threshold` replaces it.

Freerouting accepts keys it does not know and drops them without a word. After
the job settings are sent, they are read back from `get_effective_settings`,
and the result has three new keys:

- `settings_checked` (boolean): `true` when the settings sent were read back
  and compared. `false` when nothing was sent, or when the Freerouting server
  has no `get_effective_settings` or its answer could not be read: then
  `settings_not_applied` is empty because nothing was compared.
- `settings_not_applied` (array of strings): each setting sent that Freerouting
  does not have, or holds with another value, as `"path: not a Freerouting
  setting"` or `"path: sent X, effective Y"`. Arrays are compared element by
  element, with the index in the path (`layers[0].bend_cost`): what an element
  leaves out, and elements that were not sent, are Freerouting's defaults and
  not reported, while a sent element missing from the effective array is
  reported as `"path[i]: sent X, not in the effective settings"`. Empty when
  everything took, or when `settings_checked` is `false`.
- `settings_warnings` (array): Freerouting's own `validation_warnings` for the
  effective settings.

The routing still runs when a setting did not take. Calls without
`router_settings` behave as before, apart from the three new keys in the result.

### `route_specctra_dsn` settings now take effect; optimizer passes and threshold (minor release)

`max_passes` and `job_timeout_seconds` used to reach Freerouting as `maxPasses`
and `jobTimeoutString`. Freerouting 2.5 accepts both keys and ignores them: its
`get_effective_settings` still showed unlimited routing passes and a 12-hour job
limit. They are now sent as `autorouter.max_passes` and `job_timeout`, the names
Freerouting reads, so both now apply. A caller that passed them gets the
behavior it asked for: routing stops after `max_passes`, and a job that reaches
`job_timeout_seconds` ends `TIMED_OUT`, without output.

Two new optional arguments:

- `optimizer_max_passes` (1 to 100): at most this many optimizer passes
  (Freerouting's `optimizer.max_passes`, default 100).
- `optimizer_improvement_threshold` (0 to 100, percent): the optimizer stops
  after a pass that improves its score by less (Freerouting's
  `optimizer.improvement_threshold`, default 2.5). Values above 0 and below
  0.1 are refused: Freerouting reads them as fractions and multiplies them by
  100, so 0.05 would run as 5%. 0 is sent as given.

Values out of range are refused before Java starts. Calls without these
arguments behave as before.

### `route_specctra_dsn` and `check_freerouting` errors give the cause first, then the end of Freerouting's stderr (patch release)

When Freerouting had written to stderr, an error carried all of it in front of
the cause: about ten thousand characters of banner and warnings, with the
cause at the very end. The error now starts with the cause, followed by the
last 12 lines of stderr (at most 2000 characters, cut from the front with
`...`). When the run wrote a `.freerouting.log` next to the SES, the error
names it: it still holds all of stderr. Callers that parse the error text for
the cause no longer have to look past the banner.

### `route_specctra_dsn` fails at once on `TIMED_OUT`, `TERMINATED` and `INVALID` (minor release)

A Freerouting job that ends `TIMED_OUT` (its `job_timeout_seconds` reached),
`TERMINATED` or `INVALID` now fails the call at the next poll, with the state in
the error. These states were not seen as terminal: the call polled on until
`overall_timeout_seconds` and then failed with a timeout. Freerouting refuses
the output of all three, so no board was ever returned.

The error says to bound the optimizer with `optimize_seconds` rather than
`job_timeout_seconds`. Calls whose job completes, fails or is cancelled behave
as before.

### `route_specctra_dsn` refuses settings Freerouting did not apply, before routing (minor release)

The job settings are read back from `get_effective_settings` before the job is
started. A setting Freerouting does not have or holds with another value (an
unknown key, a typo, a value it replaced) was listed in `settings_not_applied`
once the whole run was over, and the board was routed without it. The call now
fails at that point, before anything is routed, with an `invalid_argument`
error on `field: "router_settings"`. Its `reason` names each such setting as
`"path: not a Freerouting setting"` or `"path: sent X, effective Y"`, joined by
`"; "`. No SES is written.

`settings_not_applied` stays in the result, for callers that read it, and is
now always empty. Fix the settings named in the error and call again. A
Freerouting server without `get_effective_settings` is not checked, as before:
the routing runs and `settings_checked` is `false`.

### `route_specctra_dsn` answers `success: false` when connections stay unrouted (minor release)

Freerouting ends a job `COMPLETED` when `max_passes` runs out or no pass makes
progress, whatever is left unrouted, and `route_specctra_dsn` answered
`success: true` for it. It now reads the job's last unrouted count from
Freerouting's log and, when it is not zero, answers `success: false` with a
`message` naming the count. The SES is still written, for inspection.

Two fields are added: `unrouted_connections` (the count, or `null` when the log
could not be read) and `message` (`null` when the log counts 0 unrouted). An
unknown count leaves `success: true`, as before, with a `message` saying the
count could not be read from Freerouting's log and naming the log, so the SES
was not checked for completeness. Callers that took `success: true` as "the
board is routed" now get the stricter answer; callers that want a partial SES
anyway can still read it from `artifacts.ses_output_path`.

### Routing tools refuse a `layer` that is not copper (patch release)

`route_trace`, `route_pad_to_pad`, `modify_trace` and `route_differential_pair`
now refuse a `layer` other than `F.Cu`, `B.Cu` or `In1.Cu`..`In30.Cu`, spelled
as KiCad writes it, as `invalid_argument` on `layer`, before KiCad is asked
([#205](https://github.com/Copperpour/Copperpour/issues/205)). They used to
send an unknown name such as `F.Silk` or `In0.Cu` to KiCad as `BL_UNDEFINED`,
and put a track on a non-copper layer such as `F.SilkS` and report success.
`modify_trace` now refuses before it deletes the old track. Pass a copper layer
name.

### `list_schematic_texts`, `edit_schematic_text`, `delete_schematic_text` (minor release)

Three new `sch_batch` tools read and change a sheet's free text items, the
plain `(text …)` items `add_schematic_text` writes
([#56](https://github.com/Copperpour/Copperpour/issues/56)); `sch_batch`'s
description now names them. `list_schematic_texts(schematic)` returns `count`,
`texts` (`uuid`, `text`, `x`, `y`, `rotation`), the sheet's `revision` and
`source: "file"`. Labels, fields, text boxes and text inside library symbols
are not listed. The revision is the `DocumentRevision` of the saved file,
written `<hash>/<bytes>`.

`edit_schematic_text(schematic, uuid, revision, text)` replaces the item's
quoted string and nothing else, so its uuid, position, rotation and effects
stay as written. `text` is written as `add_schematic_text` writes it: line
breaks as `\n`, carriage returns dropped; a text empty once they are dropped,
or the text the item already holds, is `invalid_argument`.
`delete_schematic_text(schematic, uuid, revision)` removes the item and its
line, and returns `plan_blocked` when a group lists it as a member. Both edit
the sheet's file, so on a sheet placed more than once the change reaches every
instance.

Both prepare their text with `SchematicCommand` and `prepare_command`, only on
a sheet that still has the listed revision. They return `stale_target` when the
sheet no longer has it, when no item has the uuid, or when the prepared text
changes a top-level item other than that one, or more of it than its string;
`invalid_argument` for the uuid of another kind of item; `ambiguous_target`
when several top-level items carry it; `conflict` while KiCad holds the sheet or
its project's root schematic open, when the sheet changed after it was read, or
when its project cannot be told; and `unsupported_capability` for a sheet
outside its project's directory. Each reads the sheet back and returns the item
and the sheet's new `revision`; a file that is not the text written is
`mutation_outcome_uncertain`. No existing tool's arguments or responses change.

### Schematic writes follow a project's `top_level_sheets` (patch release)

A project's top-level sheets are the files its `.kicad_pro` lists in
`schematic.top_level_sheets`, read as eeschema 10 reads them; a project that
lists none still has `<project>.kicad_sch` alone. A write to another listed
sheet, or to any sheet under one, used to be refused as `conflict`; it now
works ([#130](https://github.com/Copperpour/Copperpour/issues/130)). Each
top-level sheet's instance paths start at the uuid its entry gives unless that
is nil, so a project that gives its sheet another uuid is no longer refused as
`stale_target` ([#125](https://github.com/Copperpour/Copperpour/issues/125)).
A file placed under two top-level sheets keeps the paths each gives it. A file
that a project's list leaves out is no root of it, as eeschema does not load
it, so a write that took `<project>.kicad_sch` for the root although the list
leaves it out is now refused as `conflict`.

On a project that lists more than one top-level sheet,
`rename_schematic_net_label` and `annotate_schematic` with `schematic_scope`
`file` are refused as `invalid_argument`, as `schematic_scope` `hierarchy`
already was: each reads one top-level sheet's hierarchy as the whole design.
Hierarchy-scope annotation still refuses a project that gives its sheet another
uuid, and reads the list as above, so a project file it cannot parse no longer
stops it. `run_erc` on a sheet under a top-level sheet other than
`<project>.kicad_sch` is refused as `unsupported_capability`. The tools that
check the editor lock on a project's root as well as on the files they write
(`edit_schematic_text`, `delete_schematic_text`, `set_schematic_title_block`,
`rename_schematic_net_label`, and `annotate_schematic` over a hierarchy) check
the one beside `<project>.kicad_sch`, the file eeschema opens and locks.

### `search_jlcpcb_parts` ranks results instead of ordering them by LCSC number (minor release)

Results now rank in-stock parts first, then as `suggest_jlcpcb_alternatives`
ranks them: Basic, then Preferred, then Extended parts, then known price before
unknown, price ascending, stock descending, and the LCSC number last, so a page
is still the same on every run. The response states this order in a new
`ranking` field. The in-stock tier matters only with `in_stock: false`; the
default already leaves out parts with no stock.

`limit` applies after ranking, so a limited search can now return different
parts than before: the best-ranked ones rather than the lowest LCSC numbers.
Callers that relied on LCSC order should sort the results themselves.

### `set_board_page` (minor release)

A new `pcb_board` tool sets the paper size and orientation of a board KiCad
does not hold open, the board counterpart of `set_schematic_page`
([#257](https://github.com/Copperpour/Copperpour/issues/257)):
`set_board_page(board, size, portrait?)`. `size` is one of the sizes
`set_schematic_page` takes (A0–A5, A–E, USLetter, USLegal, USLedger); a `User`
size is not offered. `portrait` defaults to `false`, landscape. Nothing on the
board moves.

The saved file's `(paper …)` token is replaced whole, whatever its form, or,
on a board that has none and so is A4 to KiCad, inserted directly after
`(general …)`, written as KiCad 10 writes it: `(paper "A3")`,
`(paper "A3" portrait)`. A KiCad 5 board's `(page …)` node is replaced the same
way. The write takes the board's lock and is read back. A board whose file
already holds that token is not written, and returns `changed: false`.

KiCad 10 has no command that sets a live board's page settings, so a board
KiCad holds open is refused with `unsupported_capability`, its `capability`
`set_board_page`: change the page in the PCB Editor (File > Page Settings), or
close the board and retry. The live-board gate the other board writers use
decides this, so its own refusals stand too: KiCad running with no PCB editor,
and a board this session saw KiCad hold, which stays refused once KiCad no
longer answers for it.

The response gives `paper` and `paper_size_mm` as `get_board_info` reports
them, read back from the written file: `paper` names the size, and
`paper_size_mm` is `null`, as it is for every named size. `portrait` gives the
orientation read back, which `get_board_info` does not report. With them come
`changed`, `file`, `source: "file"`, `saved: true`, and the `fallback_reason`
and `warning` of `set_board_title_block`'s file writes. A file that does not
read back as written returns `mutation_outcome_uncertain`.

No existing tool's arguments or responses change.

### `set_board_stackup` (minor release)

A new `pcb_board` tool replaces the physical stackup of a board KiCad does not
hold open ([#78](https://github.com/Copperpour/Copperpour/issues/78)):
`set_board_stackup(board, copper_layers, dielectrics, solder_mask?, silkscreen?,
finish?, impedance_controlled?, board_thickness_mm?)`. `copper_layers` runs top
to bottom, one per copper layer of the board, each `{thickness_mm}` or
`{weight_oz}`, an ounce read as KiCad reads `oz` typed into a field, 1.37 mil.
`dielectrics` runs top to bottom between them, each `{type: "core" | "prepreg",
thickness_mm, material?, epsilon_r?, loss_tangent?}`. `solder_mask` (`color`,
`thickness_mm`) and `silkscreen` (`color`) apply to both sides; a color is one
of KiCad's names (Green, Red, Blue, Purple, Black, White, Yellow) or
`#RRGGBB`/`#RRGGBBAA`, written as KiCad writes one, `#RRGGBBAA`. `finish` is
one of Board Setup's finish names.

What a call leaves out is kept from the board's stackup: a dielectric's
material, εr, loss tangent, color and thickness lock, taken from the dielectric
in the same place, as KiCad numbers them; the mask's and silkscreen's colors
and the mask's thickness, material, εr and loss tangent; the finish, impedance
control and the edge settings. Where the board has no stackup, KiCad's
defaults: FR4, εr 4.5 and loss tangent 0.02 for a dielectric, a 0.01 mm mask
with no color, finish "None".

The stack is written as KiCad writes one, in its order and layout, and the
board thickness under `(general …)` is always the stack's sum, which KiCad
reports and exports. `board_thickness_mm` only checks it: a sum more than
0.001 mm away is refused with `invalid_argument`, naming the sum. Refused the
same way: a count of copper layers or dielectrics that does not fit the board,
a copper layer with both or neither of `thickness_mm` and `weight_oz`, a
thickness that rounds to under 1 nm or that KiCad's reader would clamp, a
`solder_mask` or `silkscreen` on a board without those layers, and a value of
the wrong type or outside the schema. The copper-layer count is never changed.
Refused as `plan_blocked`: a board file older than format 20200922, whose
layer table may name copper otherwise, until KiCad 10 has saved it; copper
that is not F.Cu, In1.Cu … B.Cu; a dielectric that holds sub-layers, left to
Board Setup.

Before writing, kicad-cli loads and saves a copy with the new stack (`pcb
upgrade --force`); unless KiCad's save gives back every layer, value and the
thickness, or when there is no kicad-cli, the tool returns `plan_blocked`
naming each difference, and writes nothing. A board KiCad holds open is
refused, before the copy and again before the write; a file saved after the
read returns `conflict`; the saved stack is read back. The response gives
`changed`, `copper_layer_count`, `board_thickness_mm`, `finish`,
`impedance_controlled`, `edge_connector`, `has_edge_plating`, `count` and
`layers`, each layer as `get_board_stackup` gives one, less `enabled`,
`user_name` and a copper layer's `material`, and with the `color` the file
names; `source: "file"`, and `warning` when the file changed.

`get_board_stackup`'s `hint` and description now name `set_board_stackup` for
a closed board. No existing tool's arguments or responses change otherwise.

### `set_custom_rule` (minor release)

A new `verification` tool adds or replaces one named rule in the board's
sibling `.kicad_dru` custom rules file:
`set_custom_rule(board, name, constraints, condition?, layer?, severity?)`
([#108](https://github.com/Copperpour/Copperpour/issues/108)). Each constraint
is `{type, min?, opt?, max?}`, for the types whose values are min, opt and max;
values are written in mm, except `track_angle` and `via_count`, which KiCad
reads without units. `layer` is a layer name as the board names it, `outer` or
`inner`. A rule of the same name is replaced where it stands; a new one goes at
the end, where KiCad gives it precedence over every earlier rule that matches
the same items. The rest of the file is left as written. A missing file is
created with `(version 1)`.

`kicad-cli` drops a rules file it cannot parse and checks against KiCad's
implicit rules alone, without a word. Before writing, the tool checks the whole
resulting file as KiCad 10's rule parser and expression compiler read it, and
when any rule, old or new, has a fault it returns `plan_blocked` with each fault
in `reasons`, naming its rule and line, and writes nothing. That check does not
know property names in conditions (`A.Width`), which KiCad looks up at run
time, so the tool then runs `kicad-cli pcb drc` on a copy of the board with the
file and a probe rule that fails on every item. When kicad-cli does not report
the probe, or cannot run, the tool returns `plan_blocked` and writes nothing. A
board with no item yet gives the probe nothing to fail on, and no rule anything
to act on, so there the first check alone decides. The response gives
`rules_file`, `name`, whether the file was `created` and `changed`, `previous`
and `current`, the rule's text before and as read back, `kicad_checked`, false
when the probe did not run, and `unchecked_properties`, the property names the
file uses that no check verified. Two rules of the name return
`ambiguous_target`; a file saved after the read returns `conflict`.

No existing tool's arguments or responses change. `verification` rises from 10
to 11 tools.

### `set_erc_severity` (minor release)

A new `sch_export` tool sets the severity of ERC checks in a project file
([#231](https://github.com/Copperpour/Copperpour/issues/231)):
`set_erc_severity(project, severities)`. `project` is the `.kicad_pro`;
`severities` maps a check, by its key under `erc.rule_severities` (for
example `single_global_label`), to `error`, `warning` or `ignore`. A check is
one KiCad 10.0.6 has or one the file already names, as a later KiCad writes
the checks it adds. For `pin_to_pin`, `error` and `warning` both turn the check
on, and KiCad's pin map sets each conflict's severity. Only the named keys are
written, through the project file's revision check, and a project with no
`erc` section gets one holding only them. Any other check or severity, an
empty map, a path that is not a `.kicad_pro`, and a project KiCad holds (its
`~<project>.kicad_pro.lck`) are refused, and nothing is written.

The response gives `file`, `changed` (false when the file already held every
severity named, and then nothing is written) and `severities`, each check's
`previous` and `current`, `previous` null where the file did not name the
check. `run_erc` reports by the new severities from its next run. No existing
tool's arguments or responses change. `sch_export` rises from 10 to 11 tools.

### `add_hierarchical_sheet` and `delete_sheet` relink every file below the sheet (patch release)

`add_hierarchical_sheet` recorded the new sheet's instance path on the symbols
of the file it placed, and `delete_sheet` dropped it from them, but neither
reached the files that file places through its own sheets. Placing a file that
holds sheets, re-adding one, or deleting one left every deeper symbol without
a record for the new path, or keyed to the old sheet, and the next write to
those files was refused as `stale_target`
([#126](https://github.com/Copperpour/Copperpour/issues/126)). Both tools now
relink every file reachable below the sheet in the same transaction, one
record per placement, so a file placed twice inside the placed file gains two.
`patched_symbol_instances` and `unlinked_symbol_instances` count those symbols
too. The add refuses, before writing, a file below the placed sheet that
cannot be read, a hierarchy below it deeper than `add_hierarchical_sheet`'s
own limit, and a file that places the parent itself; the delete leaves a file
it cannot read as it is. Not changed: the page records of the sheets inside
the placed file, and each symbol's Reference property, which eeschema writes
from one instance, so a delete can leave it naming the deleted placement's
designator and the file refused as `stale_target` until the property is
rewritten, as for the directly placed file before.

### `edit_sheet` and `edit_sheet_pin` keep pins on their edges (patch release)

Resizing a sheet with `edit_sheet` now moves the pins on its right and bottom
edges and its `Sheetfile` caption with those edges, and pulls a pin past the end
of a shrunken edge back to the corner. Before, the pins were left behind and
KiCad relocated them on load
([#285](https://github.com/Copperpour/Copperpour/issues/285)).

`edit_sheet_pin` given `x` and `y` on another edge, without `side`, now turns the
pin to that edge, and `changed_fields` includes `side`. A position on the edge
the pin already names, including either of its corners, keeps the pin's side,
and `changed_fields` stays `["position"]`. A corner of two edges the pin is not
on takes the first of `right`, `left`, `top`, `bottom`. Callers needn't change
anything; a position on no edge behaves as before.

### Specctra jobs use `copperpour` names (minor release)

`export_specctra_dsn` writes its reverse manifest to `<output>.copperpour.json`
by default instead of `<output>.konnect.json`; `manifest_output_path` still
chooses another path. The Rust exporter names the DSN's padstacks
`copperpour_pad_NNNN` and `copperpour_via_NNNN`, its images
`copperpour_image_<ref>` and its net classes `copperpour_class_NNNN`, so
Freerouting's SES carries the same names. A KiCad-native DSN keeps KiCad's
names, as before. `plan_specctra_ses_import` and `apply_specctra_ses` check
the SES against the names in the manifest you pass, so a `.konnect.json`
manifest and its SES from an earlier release still validate. Pass the old
manifest path explicitly; nothing looks for `<output>.konnect.json`
([#250](https://github.com/Copperpour/Copperpour/issues/250)).

### A hook reads current only when `init` would leave it alone (patch release)

A hook read `current` whenever the command `init` writes was present. Now it
is `current` exactly when `copperpour init` would leave our handler for it
unchanged. Three new reasons for a `different` hook:

- `duplicate_handler`: another handler of ours beside the current one, such as
  the `konnect` alias's hook or the pre-hook-JSON `… skill <name>` form, or a
  second entry for it. `init` removes it.
- `stale_matcher`: our entry's tool matcher is from an older release. `init`
  rewrites it.
- `shared_entry`: ours is only inside an entry with your handlers, under your
  matcher. `init` moves it into an entry of its own.

Any of them makes the guidance `out_of_sync`. User handlers, hooks for a
Copperpour binary in another directory, and entries `init` drops without
touching ours still leave the hook `current`. `copperpour status` scans on
every run. `get_installation_info` and the startup notice reuse the check
recorded for the current install marker, so for guidance installed before
this release they keep the earlier result until the next `copperpour init`
([#245](https://github.com/Copperpour/Copperpour/issues/245)).

### Schema errors name the alternative the caller chose (patch release)

When an argument matches none of a `oneOf` or `anyOf`'s alternatives, the
`invalid_argument` refusal now reports the alternative the value names. An
alternative that rejects the value's JSON type, or whose `const` tag (such as
`type`) the value fails, is passed over.

- A `graphics` item of `set_footprint_graphics` or `create_symbol` of type
  `rect` without `fill` was refused as `graphics[0].type: "line" was
  expected`; it is now `graphics[0].fill: "fill" is a required property`.
- An unknown type such as `rectangle` is now `graphics[0].type: "rectangle" is
  not one of "line", "arc", "rect", "circle", "poly"`, where it used to name
  the first type or an unrelated field.
- A `drill` object of `create_footprint` or `edit_footprint_pad` was told it
  is not a number; it now hears about its own fields, such as
  `drill.shape: "round" is not one of "oval"`.
- `load_toolset` with `name: [5]` now reports `name[0]` instead of `name`.

The same calls are refused. `error.field`, `error.reason` and the `message`
built from them change
([#134](https://github.com/Copperpour/Copperpour/issues/134)).

### The live-KiCad test variables and the plugin class use Copperpour names (patch release)

Every `KONNECT_<X>` variable that points an ignored live-KiCad or e2e test at a
board, schematic, library, reference, `kicad-cli` or output directory is now
`COPPERPOUR_<X>`: `COPPERPOUR_LIVE_KICAD_BOARD`, `COPPERPOUR_E2E_KEEP_DIR`,
`COPPERPOUR_CAPTURE_IPC_FIXTURE` and so on. The `KONNECT_<X>` name is still
read when the new one is unset, for one release. An empty value now counts as
unset, so set `COPPERPOUR_CAPTURE_IPC_FIXTURE=1` rather than to nothing. Only
developers running those tests see this; no tool's arguments or responses
change
([#250](https://github.com/Copperpour/Copperpour/issues/250)).

The plugin's action class is now `CopperpourPlugin` instead of `KonnectPlugin`.
KiCad stores the toolbar button's visibility under the plugin file and class
name, so a hidden Copperpour button reappears once after the upgrade; hide it
again under Preferences → PCB Editor → Action Plugins.

### Transaction journals and scratch files are now `.copperpour-*` (minor release)

Multi-file schematic changes write their journal as
`.copperpour-transaction-<id>.json` instead of `.konnect-transaction-<id>.json`,
and `copperpour transaction abandon` renames it to
`.copperpour-transaction-<id>.abandoned.json`. A `.konnect-transaction-*`
journal left by an earlier release is still listed by `transaction status`,
completed by `transaction recover` and by the check every multi-file change
runs first, and abandoned under its old prefix. An older, Konnect-named build
does not see the new journals, so recover any interrupted change before going
back to one. Atomic-write scratch files are `.copperpour-*`, export staging
directories `.copperpour-export-*` (holding `.copperpour-previous-*`), the
Freerouting SES scratch file `.<name>.copperpour-<uuid>.tmp.ses`, the ERC report
directory `copperpour-erc-*` and the JLCPCB catalog work directory, beside the
database, `copperpour-jlcpcb-*`. Add `.copperpour-transaction-*.json` to any
ignore rule that names the old pattern
([#250](https://github.com/Copperpour/Copperpour/issues/250)).

### `validate_wire_connections` and `find_orphan_items` report a wire end lying mid-span without a junction (patch release)

Both tools counted a wire end that lies mid-span on another wire as connected,
with or without a junction there. eeschema joins the two only through a
junction or a label at the point, so KiCad's netlist keeps them apart and its
ERC reports the end as `unconnected_wire_endpoint`. Both tools now report it
too: `validate_wire_connections` among `floating_endpoints`, and
`find_orphan_items` as a `dangling_wire_end`
([#347](https://github.com/Copperpour/Copperpour/issues/347)). A junction or a
label at the point still joins them. To join such an end, add a junction there
with `add_junction`.

### Wire tools dot only the T's their own wire forms (patch release)

`add_wire`, `batch_add_wire`, and the wire stubs of `connect_to_net` and
`batch_connect_to_net` used to add a junction at every junction-less T on the
sheet, wherever it was. KiCad treats a wire end that lands mid-span without a
junction as a separate net, so any call joined those nets without saying so.
These tools now add a junction only where the wire they draw forms a T or
meets three or more exits, as the routed tools have done since mixelpixx/Konnect#887
([#118](https://github.com/Copperpour/Copperpour/issues/118)).
To join a T that has no junction, call `add_junction` at that point.

## v0.15.0

### `annotate_schematic` annotates a whole hierarchy from its root (minor release)

`annotate_schematic` takes an optional `schematic_scope`, as the design-review
tools do. The default, `"file"`, plans one file as before; only the package
rule below changes in it. `"hierarchy"`, given the project's root schematic,
plans every sheet instance of the saved hierarchy together, as eeschema's
Tools → Annotate does with its default "Entire schematic" scope
([#42](https://github.com/Copperpour/Copperpour/issues/42)):

- every `?` on any sheet instance gets the first free number for its prefix
  in the project;
- sheet instances are taken in eeschema's order: page number, after the repair
  eeschema makes to empty or repeated pages when it loads them, then X, then Y;
- a designator duplicated across sheets is reported in `unresolved`, and with
  `resolve_duplicates` the first in that order keeps it;
- a changed symbol's `Reference` property shows its file's first instance in
  that order, the one eeschema saves it from;
- every changed file is committed in one transaction journalled in the root's
  directory.

Like file scope, it follows Annotate's default options: a project's own
numbering method, sort order and `reuse_designators` setting are not read.

A record under the root belongs to the project by its path, and carries the
project's name or none; records under another root are left alone unless they
carry the project's name, which eeschema prunes as obsolete. Nothing is
written when the target is not a proven root (`invalid_argument`, or
mixelpixx/Konnect#189's
`conflict`), when the project lists another top-level sheet or gives the root
another uuid (`invalid_argument`), when any file of the hierarchy has a KiCad
lock (`conflict`), when an unfinished transaction in the root's directory
cannot be settled, or a dry run finds one (`conflict`), when a sheet file is
missing or the walk fails (`file_not_found`, `handler_error`), when a file to
be written lies outside the root's directory (`stale_target`), or when a
placed symbol's records do not match the hierarchy: missing, repeated,
obsolete, or under another project's name (`stale_target`). Nothing is pruned
or created; opening and saving the project in KiCad repairs such records.

The hierarchy response adds `sheets` (`path`, `schematic`, `page`,
`sheet_number`, and `page_in_file` when the repair changed it), `schematic` on
each `assigned` entry, `members` (`schematic`, `path`, `uuid`, `unit`) on each
`duplicates_before` and `unresolved` group, and `remaining_unresolved` after a
write. There, `paths` lists the instances holding the project's records sorted
as strings (`sheets` gives eeschema's order), `other_sheets_consulted` lists
the sheet files below the root, all of them annotated, `other_sheets_unreadable`
is empty because an unreadable sheet refuses the call, and `assigned[].project`
is the name the record carries, `""` where it carries none. Every non-error
response now carries `schematic_scope`, and a file-scope call on a schematic
that places sheets says that its sheets were not annotated. Two new
`unresolved` reasons cover unannotated units of one multi-unit part that
eeschema would put into a package with units elsewhere — on another sheet
instance, or in a package already numbered — which is not reproduced; they
stay unannotated.

In both scopes the units of one package are now recognised by their library
item, as eeschema recognises them, rather than by the name of their embedded
definition: KiCad saves a unit whose definition differs from the library's
with a copy named `Name_1`, and such units were reported as `unresolved`
although they are one part. Their declared unit counts must agree.
Unannotated, such units now take one number between them, where they took one
per embedded copy; when the copies' unit counts differ they stay unannotated
and are reported in `unresolved`, where before each copy was numbered.

### A bare `kicad_cli` or `kicad_binary` is looked up on `PATH` only (patch release)

A bare name, such as the default `kicad-cli`, no longer resolves to a file of
that name in the server's working directory, and empty or relative `PATH`
entries are skipped. A stray `kicad-cli` there used to stop discovery:
`get_installation_info` reported `cli_path: "kicad-cli"`, and on Windows the
installed KiCad was never found. The lookup now continues to `PATH` and the
known install locations, and `cli_path` names the binary found. To use a
binary in the working directory, configure it as `./kicad-cli`
([#182](https://github.com/Copperpour/Copperpour/issues/182)).

### The native bridge registers only where the server looks (patch release)

The KiCad plugin now picks its native-bridge directory by the server's rule.
It ignores an empty or relative `XDG_DATA_HOME` (and, on Windows,
`LOCALAPPDATA`) instead of writing below KiCad's working directory. If no
absolute directory remains, the settings dialog shows the bridge as
unavailable and it stays off. On
Windows the server reads the LocalAppData known folder, so a `LOCALAPPDATA`
changed to name another folder still leaves the two apart.

`COPPERPOUR_BRIDGE_DIR` must be an absolute path on both sides. A relative
value, or one starting with `~`, now leaves the bridge off, and
`export_specctra_dsn` reports it in `native_bridge_diagnostics`. Before this,
the plugin and the server each resolved it against their own working
directory ([#181](https://github.com/Copperpour/Copperpour/issues/181)).

### `connect_to_net` with `stub_length: 0` writes no wire, and refuses a negative length (patch release)

`stub_length: 0` used to write a wire whose two ends are the same point. It
now writes only the label, on the pin or point itself, as
`batch_connect_to_net` does, and the response's `wire` is `null` instead of an
object with equal ends. A negative `stub_length` used to flip the stub to the
opposite side; it is now refused with `invalid_argument` naming
`stub_length`, before anything is written. Pass `direction` to choose the
side ([#143](https://github.com/Copperpour/Copperpour/issues/143)).

### New KiCad files name Copperpour as their generator (patch release)

Schematics, boards, footprints and symbol libraries that Copperpour creates
(`create_project`, `create_schematic`, `create_footprint`, `create_symbol` and
the other tools that start a new file) now carry `(generator "copperpour")`
instead of `(generator "konnect")`. KiCad replaces the value with its own the
next time it saves the file, and nothing reads it back. The schematic viewer's
window is titled "Schematic Viewer — Copperpour" and uses the Copperpour icon.

### `edit_schematic_component` removes custom fields (minor release)

`edit_schematic_component` accepts an optional `remove_fields` array of
property names and deletes each one from every placed unit of the component,
in the same atomic write as the call's other edits, `dnp` included. Omitting it
reproduces the previous behavior exactly. An explicit `null` is refused as an
invalid argument on `remove_fields`, as the advertised schema refuses it.

KiCad's mandatory fields (Reference, Value, Footprint, Datasheet and
Description) are refused in any case, as eeschema reads them in any case. So is
a name also given in `fields` or `field_placements`. Both refusals come before
anything is written. A name is matched whole, so removing `MP` leaves `MPN`.
A stray property named `DNP` may be removed here; `fields` still refuses to
write one, and the native attribute is set with `dnp`.

When `remove_fields` names at least one field, the response adds
`removed_fields`, the names deleted from at least one unit, and `absent_fields`,
the names no unit carried. A call in which every name is absent and nothing
else changes writes nothing. The readback checks that each named field is gone
from every unit, before the write and after it.

To carry a field over to a new name, set the new name in `fields` and remove
the old one in the same call. The new field is added hidden at each unit's
anchor with default text effects, as `fields` adds any field; give
`field_placements` in the same call to place or show it. A field KiCad marks
private, written `(property private "NAME" …)`, refuses the whole call as an
invalid argument on `remove_fields`, naming the field and the component, before
anything is written: none of the call's other edits is applied.

### Footprint graphics keep their library line style, and an unchanged refresh plans `noop` (patch release)

`update_footprints_from_library`, `place_component` and the footprints
`update_pcb_from_schematic` adds over IPC used to send every footprint shape
with no line style. KiCad saved each one as `(type default)`, including the
`(type solid)` strokes of every stock footprint. Footprint user text was sent
without keep-upright, so KiCad saved it `(unlocked yes)`. So were the custom
properties the refresh writes, such as `KiLib_Generator`. Each shape now keeps
the library's `(stroke (type …))`. A stroke without a type, or a KiCad 6 bare
`(width …)`, is sent as solid, as KiCad 10.0.6 loads it. User text keeps
upright unless the library marks it `(unlocked yes)` or, in a KiCad 7 or older
file, `(at … unlocked)`. The refresh still refuses unlocked user text and
properties, so its text always keeps upright. `place_component`'s Reference
and Value fields are unchanged
([#157](https://github.com/Copperpour/Copperpour/issues/157)).

Footprint text and refreshed properties are now sent at their angle as placed,
which KiCad turns upright itself, where they used to be turned by 180° past
90°. That flip showed `(unlocked yes)` text upside down from the library. A
rectangle turned by a multiple of 90° keeps its corners in rotated order, so
KiCad saves the library's own `start` and `end`.

`update_footprints_from_library` also stopped reporting changes that are only
KiCad's representation: the parent each child names, an SMD pad's zero-size
drill, chamfer and anchor settings a pad's shape does not use, and a pad angle
of 270° against −90°. A footprint that matches its library now plans `noop`,
and so does a dry run right after an apply. Before, every stock footprint
planned `pads`, `graphics` and `metadata` on every run. A footprint an earlier
Copperpour refreshed plans `graphics` and `metadata` once more, because its text
was saved `(unlocked yes)` and turned; applying that plan settles it.

KiCad 10.0.6 reports a `(type default)` stroke as solid over IPC, so the
planner cannot see strokes that an earlier refresh turned into `default`, and
does not offer to restore them. Use KiCad's own Update Footprints from Library
for those. Arguments and response shapes are unchanged.

### `update_footprints_from_library` can reset Reference and Value text (minor release)

`update_footprints_from_library` accepts two optional booleans, both
`false` by default, named after KiCad 10's own Update Footprints options:

- `reset_text_sizes_and_styles` gives each refreshed footprint's Reference and
  Value the library's text attributes: size, thickness, angle, justification,
  mirroring and style.
- `reset_text_positions` moves them to the library's position.

Either keeps the fields' text, layer and visibility. A library Reference or
Value with no position, layer or effects is refused for that footprint when a
reset is asked for. With neither flag, Reference and Value keep their placed
effects as before, and the plan revision is unchanged.

A plan that resets a field reports `text_effects` in `changed_domains`. Each
change then lists `text_effects`: the field, and its `before` and `after`
position, angle, size, thickness (`null` for KiCad's default of one eighth of
the height), style, mirroring, keep-upright and alignment. After the commit
the board is read back, and a field that does not hold its reset returns
`mutation_outcome_uncertain`.

### `edit_footprint_pad` and `create_footprint` set a pad's fabrication property (minor release)

`edit_footprint_pad` and each `create_footprint` pad accept an optional
`fabrication_property`, one of KiCad's pad properties: `none`, `bga`,
`fiducial_glob`, `fiducial_loc`, `testpoint`, `heatsink`, `castellated`,
`mechanical` or `pressfit`. It is written as KiCad 10 writes it, and `none`
removes the property. Without the field, `edit_footprint_pad` leaves the pad
as it is and `create_footprint` writes no property. An unknown value is
refused as `invalid_argument`, naming the field, and nothing is written.

When the field is used, the response reports `fabrication_property` as read
back from the written pads. A property that doesn't suit the pad type, such
as `castellated` on an SMD pad, is still written, as KiCad allows, and the
response carries KiCad's padstack warning in `warnings`.

### The plugin's cache directory is never relative (patch release)

The KiCad plugin keeps `server.pid`, and on Windows the staged server binary,
in `%LOCALAPPDATA%\copperpour\cache` on Windows and `~/.cache/copperpour/cache`
elsewhere. It no longer reads `LOCALAPPDATA` outside Windows, or falls back to
`%USERPROFILE%\.cache` on Windows. A server recorded under the old directory
is not reaped on the next start; stop it once by hand.

When that directory would be missing or relative to KiCad's working directory
(an unset, empty or relative `LOCALAPPDATA` on Windows, a relative `HOME`
elsewhere), the plugin writes no PID file and runs the server from the plugin
directory unstaged. Stop Server then reaches only the server started by the
same plugin instance: not one orphaned by a crashed session, and not one
started before a plugin reload
([#190](https://github.com/Copperpour/Copperpour/issues/190)).

### A relative `HOME` no longer reaches the working directory (patch release)

The remaining per-user lookups now treat a relative `HOME` (and, on Windows, a
relative `USERPROFILE`, `LOCALAPPDATA` or `ProgramFiles`) as no directory at
all, instead of resolving it against the server's working directory:

- Schematic and board edits refuse, as they already did with no local-data
  directory: the cooperative document lock lives below the home directory.
  Set `COPPERPOUR_STATE_DIR` to an absolute path to edit anyway.
- `check_freerouting` and `route_specctra_dsn` skip the KiCad plugin folders
  below a relative `HOME` or `USERPROFILE`, so `searched_locations` no longer
  lists them. This supersedes the earlier note that a relative value is
  searched below the working directory; it still holds for
  `KICAD*_3RD_PARTY` and `PATH`.
- KiCad install discovery (`kicad-cli`, the bundled libraries) and the native
  Specctra bridge skip the per-user locations.

On Unix, an unset `HOME` falls back to the account's home directory. Set
`HOME` to an absolute path to restore the old locations
([#179](https://github.com/Copperpour/Copperpour/issues/179)).

### Renamed to Copperpour (minor release)

The server now reports `serverInfo.name` `"copperpour"` instead of `"konnect"`,
and the binary is `copperpour` (`copperpour.exe`). A `konnect` binary still
ships in source builds and the standalone archives and runs `copperpour`; it
will be removed in a later release. The KiCad package has a new identifier,
`com.github.copperpour.copperpour`, so it installs beside Konnect's rather than
over it, and `get_installation_info` recognises only the new identifier as a
PCM install. A version line is read as `copperpour <version>` or
`konnect <version>`.

`COPPERPOUR_STATE_DIR`, `COPPERPOUR_BRIDGE_DIR` and `COPPERPOUR_BUILD_COMMIT`
replace the `KONNECT_*` names, which are still read when the new ones are
unset. `copperpour.toml` is searched before `konnect.toml`. User and project
directories named `konnect` or `.konnect` are moved to `copperpour` or
`.copperpour` on first use; when the new one already exists, nothing moves.

`copperpour init` writes hook matchers of the form
`mcp__(copperpour|konnect)__(...)`, and the bundled agents allow both
`mcp__copperpour__*` and `mcp__konnect__*`, so either MCP server name works. No
tool's arguments or responses change.

### Messages and tool descriptions say Copperpour (patch release)

Error messages, warnings, `source_evidence.detail` text, update instructions
from `get_installation_info`, and tool and argument descriptions now name the
server Copperpour instead of Konnect. A Specctra DSN from
`export_specctra_dsn` names its `host_cad` as `Copperpour`. Kinds, reasons,
JSON keys and tool names are unchanged; match on those, not on message text.
An SES that Freerouting returns with `host_cad Konnect` still imports.

### `set_design_rules` sets via annular width and hole clearance minima (minor release)

`set_design_rules` accepts two more optional board-wide minima, in mm:
`min_via_annular_width` (0 to 25) and `min_hole_clearance` (0 to 100), the
ranges KiCad 10.0.6 loads. `min_via_annular_width` applies to plated
through-hole pads as well as vias. `get_design_rules` and the
`set_design_rules` response report both under `rules`, which now holds ten
minima. As with `min_copper_edge_clearance`, `min_text_height` and
`min_text_thickness`, a value outside the range is refused as
`invalid_argument`, naming the field, and nothing is written.

### `set_design_rules` sets copper-to-edge clearance and silkscreen text minima (minor release)

`set_design_rules` accepts three optional board-wide minima, in mm:
`min_copper_edge_clearance` (-0.01 to 25), `min_text_height` (0 to 100) and
`min_text_thickness` (0 to 25). `get_design_rules` reports them under
`rules`, beside the existing five. The ranges are the ones KiCad 10.0.6
loads. It replaces a value outside them with its default when it opens the
project, so Copperpour refuses such a value as `invalid_argument`, naming the
field, and writes nothing.

The `set_design_rules` response also carries `rules`, the eight minima as
re-read from the written project. A rule that already holds the requested
value, compared in nm as KiCad stores it, is no longer rewritten or listed in
`changed`, and a call that changes nothing leaves the project file untouched.
If the written file cannot be re-read, or does not hold a requested value,
the call returns `mutation_outcome_uncertain`.

### `set_symbol_properties` sets Value, and renames and removes custom fields (minor release)

`set_symbol_properties` accepts three new optional arguments: `value`, the
symbol's own Value field; `rename_fields`, custom fields as current name: new
name; and `remove_fields`, an array of custom field names. Omitting them leaves
the other arguments as they were, with two differences. A field written as
`(property private "NAME" …)` is now read by its name; before, its name was
taken to be `private`. And `fields` naming Value now points to the `value`
argument, so `set_symbol_properties` no longer leaves Value alone: it changes
Value only through `value`, and still does not change Reference or Datasheet.

A rename replaces only the field's name, so its value, position, visibility and
text effects stay as they were and it keeps its place among the fields, as
KiCad's own resave keeps it. Names match whole and case-sensitively, as KiCad
matches custom field names, so `MANUFACTURER` can be renamed `Manufacturer`.
Mandatory and `ki_*` names, in any case, cannot be renamed, taken by a rename or
removed. A current name the symbol does not carry, or a new name it already
carries, is refused, and a rename to the same name changes nothing. A name may
appear in only one of `fields`, `rename_fields` and `remove_fields`, and a chain
or swap of names takes one call per step. An explicit `null` for `rename_fields`
or `remove_fields` is refused as `invalid_argument` on that argument, as their
schema types say, rather than read as omitted. Every refusal comes before
anything is written. A `value` for a symbol without a Value field is refused
rather than written hidden. On a derived symbol each argument edits that
symbol's own fields, and an empty Value shows its parent's.

In `changes` a rename appears twice, the old name with `current` null and the
new name with `previous` null, and a removal appears with `current` null. When
`remove_fields` names at least one field, the response adds `removed_fields`,
the names deleted, and `absent_fields`, the names the symbol did not carry. A
call in which every name is absent and nothing else changes writes nothing. The
readback checks, before the write and after it, that each removed or
renamed-away name is gone and that each renamed field is its old block with
only the name changed.

### Per-user paths are never relative to the working directory (patch release)

Per-user paths used to resolve against the server's working directory when
`HOME` (`APPDATA` on Windows) was unset, empty or relative. Now an unset `HOME`
on Unix falls back to the account's home directory, and an unset `APPDATA`
to the roaming profile folder. When there is still no absolute home directory
(a relative `HOME`, say), per-user paths resolve to nothing:

- `load_user_config`, `save_user_config`, `get_effective_config`,
  `list_design_rules` and `add_design_rule` with `scope: "user"` refuse.
- `list_symbol_libraries` and `list_footprint_libraries` with the global table
  in scope, and `register_symbol_library` and `register_footprint_library` with
  `scope: "global"`, refuse.
- The JLCPCB tools refuse unless the server config sets `jlcpcb_db_path`
  (or `download_jlcpcb_database` is given `output_path`); component placement
  and part lookups that use the database only to enrich a result skip it.
- `copperpour install`, `uninstall` and `status`, and the startup guidance
  check, fail or are skipped as they already were for an unset `HOME`.
- User templates, the EasyEDA cache, the global library tables used for
  symbol and footprint lookup, the per-user `config.toml`, the call log and
  the run registry are skipped.

Set `HOME` (or `APPDATA`) to an absolute path to restore the old locations
([#171](https://github.com/Copperpour/Copperpour/issues/171)).

### `update_pcb_from_schematic` puts its verdict first and bounds its change list (minor release)

The sync's response listed every planned change with every pad-to-net pair,
and its keys were sorted, so `status` and `plan_revision` came after the whole
list. For 340 footprints the dry run was 166 KB, more than a client would take,
and the plan could not be applied from the chat session
([#69](https://github.com/Copperpour/Copperpour/issues/69)).

The top-level keys now come in this order: `status`, `plan_revision`,
`coverage`, `changes_count`, `changes_shown`, `changes_truncated`, `staging`,
`undo`, `diagnostics`, `unassigned_footprints`, then `changes`. `changes` is
still an array, now of the first `limit` planned changes, 50 unless the call
names another. `changes_count` is how many the plan has, and
`changes_shown` and `changes_truncated` say how many are listed, as `run_drc`
reports `shown` and `truncated` beside its violations. Only the response is
bounded: `plan_revision` covers every change, and an apply sends every change,
whatever `limit` the dry run used. `diagnostics` and `unassigned_footprints`
are listed whole. A caller that needs every change passes a larger `limit` or
an `output`.

`output` names a file to receive the whole response, every change listed, as
`run_drc` writes its report. It is written with every response that carries a
plan: ready, noop, conflict, a stale revision and applied. A refusal before a
plan exists, or an IPC failure, writes no file and leaves an earlier one in
place. A path that is the board or a file of the saved hierarchy, a directory,
or under something that is not a directory is refused before the board is
read. A write that fails after that check fails the call, as `run_drc` does:
with nothing applied the call can be repeated, and after an apply the error
carries the applied response with an `output_not_written` diagnostic, so the
commit is not repeated. `run_drc` and `get_drc_violations` share the same check
and writer, unchanged.

### `open_schematic_viewer` looks for the viewer next to the server, then on `PATH` (patch release)

The viewer was looked for next to the server binary, then as
`schematic-viewer` or `schematic-viewer.exe` in the server's working
directory. A file found there was returned as a bare name, which the spawn
looked up on `PATH`, so `viewer` named something other than the binary that
ran, or the launch failed. The second step is now a `PATH` lookup over
absolute entries, for the platform's file name only, and `viewer` is the full
path launched. Keep the viewer next to the server binary, as the release
packages install it, or put its directory on `PATH`. The not-found error now
names both places
([#184](https://github.com/Copperpour/Copperpour/issues/184)).

## v0.14.0

### `mirror_schematic_component` (minor release)

A new `sch_components` tool sets or clears the mirror of a placed component:
`mirror_schematic_component(schematic, reference, mirror, unit?)`. `mirror`
takes `"x"`, `"y"` or `"none"`, the vocabulary `add_schematic_component`
already uses, and is absolute rather than a toggle. Without `unit`, every
placed unit takes it. With `unit`, only that unit changes, because KiCad stores
the mirror per placed unit and one gate of a package is often reflected while
its siblings and power unit are not. Field text reflects with the body.
Junctions and no-connect flags are handled as `rotate_schematic_component`
handles them.

Several rotation and mirror pairs draw the same body, and eeschema writes only
one of them: 180° with `x` becomes 0° with `y`, and 90° with `y` becomes 270°
with `x`. The tool stores that pair, so a reflection can change a unit's stored
rotation without turning it, and KiCad's next save changes nothing. A later
`rotate_schematic_component` works from the stored angle, so take it from the
response rather than from the angle the unit was given. The response
lists each selected unit as written, in `mirrored_units` (`unit`, `uuid`,
`rotation`, `mirror_x`, `mirror_y`, `changed`), with `changed_unit_count`. As in
every component tool, the top-level fields describe the lowest-numbered unit. A
call that changes nothing leaves the file untouched.

Until now a placed symbol could not be reflected at all: the only way was to
delete it and place it again with `mirror`. No existing tool's arguments or
responses change. `sch_components` rises from 18 to 19 tools.

### `batch_add_power_symbol`, and no second symbol on a pin already on its rail (minor release)

New tool `batch_add_power_symbol` in `sch_batch`. It takes
`power_net` and `pins: [{reference, pin_number}]`, plus optional `max_gap`
(default 10.16 mm) and `stub_length` (default 2.54 mm, a multiple of 1.27).
Pins that face the same way, end on one row and are within `max_gap` of a
neighbour are joined by stubs and a bar under one power symbol. Every other pin
gets a symbol on its endpoint. A group whose wires would touch another item is
not joined, and its entry carries `not_joined_reason`. The response lists
`groups` (`pins`, `joined`, `symbol`, `wire_uuids`), `already_connected`,
`placed_count`, `wires_added_count` and `junctions_added`.

`add_power_symbol` with `reference` + `pin_number` no longer adds a symbol to a
pin that is already on `power_net`, whether a symbol sits on the pin, on a pin
stacked with it, or is reached through a wire. It writes nothing and returns
`{already_connected: true, power_net, existing_reference, x, y}` instead of the
placement response. A caller that wanted the duplicate can still place it with
`x` + `y`, which is unchanged.

No tool, argument, or response field was renamed or removed.

### schematic component tools set and report KiCad's native DNP attribute (minor release)

KiCad marks a part do-not-populate with the symbol attribute `(dnp yes|no)`.
No schematic tool could set it, so a caller fell back to a custom property
named `DNP`. KiCad does not treat that property as DNP: its plot draws the part
as fitted and `kicad-cli sch export bom --exclude-dnp` keeps it, while the
property fills the BOM's DNP column.

- **New argument:** an optional boolean `dnp` on `edit_schematic_component`,
  and on each `batch_edit_schematic_components` entry. `true` writes
  `(dnp yes)` and `false` writes `(dnp no)` on every placed unit of the
  reference, in the same single write as the rest of the edit. Omitting it
  changes nothing. A symbol from before KiCad 7, which has no token, gets one
  after `(on_board …)`/`(in_pos_files …)`, where KiCad writes it. KiCad 10
  per-variant overrides inside `(instances …)` are not touched. `unit` does
  not select a unit for `dnp`: it scopes `field_placements` only, so
  `edit_schematic_component` refuses `unit` beside `dnp` when no
  `field_placements` are given. A unit carrying two `(dnp …)` tokens refuses
  the whole `edit_schematic_component` call; in the batch it is an entry
  error, like a malformed field.
- **Now refused:** a property named `DNP` in any case, through
  `edit_schematic_component`'s and `batch_edit_schematic_components`' `fields`
  and through `add_component_annotation`'s `key`, whatever the value's type.
  The whole request is refused with `invalid_argument` naming the `dnp`
  argument, before anything is written: no other field or batch entry in it
  is applied. A `DNP` property a file already carries is neither refused on
  other edits nor removed.
- **New response fields:** `dnp` on `get_schematic_component` (the lowest
  placed unit's state, plus `dnp` on each `units` entry) and on each `list_schematic_components`
  row, read from the file. Every response built from the committed component
  readback (`edit_schematic_component`, `move_schematic_component`,
  `rotate_schematic_component`, `replace_component`, `add_schematic_component`
  and the other placement tools) carries the same fields. That readback now
  also checks that the written file holds the expected DNP state: the edit's
  requested one, and otherwise the one the file had before. A
  `batch_edit_schematic_components` entry that set `dnp` reports the state
  read back from the written file.

### project-file writers also refuse while KiCad holds the project (patch release)

`set_design_rules`, `set_predefined_sizes`, `create_netclass` and
`assign_net_to_class` already refused while KiCad held the board. Eeschema
rewrites the project file from its own copy when it saves too, and it holds no
board. So with only the schematic editor open, these tools wrote the
`.kicad_pro`, reported success, and the next schematic save reverted the change.
Measured on KiCad 10.0.5.

All four now also refuse while KiCad's project lock, `~<project>.kicad_pro.lck`,
sits beside the project file. pcbnew, Eeschema and the project manager each
create that lock while they hold the project. The lock does not say which
program holds it, so the project manager's lock refuses too. The refusal is
`unsafe_file_fallback`, with reason `kicad_project_lock_present`, or
`kicad_project_lock_unreadable` when the lock cannot be inspected. It names the
lock and leaves the project file unchanged.

Close the project in KiCad, or make the change there, and retry. A lock left by
a crash, with no KiCad program running, refuses until it is deleted. Response
shapes are unchanged.

### `list_schematic_labels` reports each label's `uuid` (patch release)

Each entry in `list_schematic_labels`' `labels` array gains a `uuid` field
holding the UUID KiCad wrote for that label, for net, global and hierarchical
labels alike. Pass these to `batch_delete` to remove many labels in one call,
as `list_schematic_wires`' UUIDs already allow for wires. The existing fields,
including the `NetLabel`/`GlobalLabel`/`HierarchicalLabel` `type` values, are
unchanged.

### computed schematic coordinates are reported as KiCad places them (patch release)

Pin positions, stub ends and symbol bounds are now rounded to the six decimals
KiCad writes before they reach a response. `batch_get_schematic_pin_locations`
used to report a pin at 101.6 + 15.24 as `116.83999999999999`; it now reports
`116.84`. The same holds for every response that carries a transformed pin
position, for `connect_to_net`'s and `batch_connect_to_net`'s stub ends, for
`create_symbol`'s `units[].pins[]`, and for `check_schematic_overlaps`'
`bounds_*` and `overlap_*_mm` and `get_schematic_layout`'s `width` and
`height`. A value changes only past its sixth decimal, by at most 0.0000005
mm; for the float noise this removes, by less than 1e-9 mm. Nothing else in
the request or response changes.

### computed coordinates are written as KiCad writes them (patch release)

Coordinates that come out of arithmetic rather than the grid snap are now
rounded to the six decimals KiCad writes before they reach a file:

- `move_labels_by_offset` used to write a label at 167.64 moved by −5.08 as
  `162.55999999999997`. It now writes `162.56`.
- `fix_connectivity` used to move a wire end onto a pin at
  `97.78999999999999`. It now writes `97.79`, and `fixes[].to` reports the
  rounded point, both in a dry run and when applied.
- `copy_routing_pattern` rounds the translated `(start …)`, `(end …)` and
  `(at …)` it writes. It finds no tracks on a board KiCad saved, so
  this applies only to boards it can read. Its `dx` and `dy` response fields
  are unchanged.
- Every schematic item written as raw text is rounded the same way: the wires,
  buses, junctions and bus entries of `connect_pins`, `batch_connect_pins`,
  `add_schematic_connection`, `connect_passthrough`, `split_wire_at_point`,
  `add_bus`, `batch_add_bus`, `add_bus_entry` and `connect_pins_to_bus`; the
  labels `batch_connect_to_net`, `connect_passthrough` and
  `connect_pins_to_bus` place at the end of a stub; and the sheets and field
  positions `add_hierarchical_sheet` and `duplicate_sheet` write. A wire
  `connect_pins` draws to a pin endpoint is an example.

A sum like those above moves by less than 1e-12 mm. A coordinate a caller
passes with more than six decimals now moves by at most 0.0000005 mm, finer
than the 0.0001 mm KiCad itself stores in a schematic. Responses are
unchanged except `fixes[].to`: a computed point a response echoes is still
unrounded, and a caller's own coordinate is still echoed as given.

### `launch_kicad_ui` reports a KiCad that exits during startup (patch release)

`launch_kicad_ui` used to return `launched: true` as soon as the KiCad process
spawned, even when KiCad exited straight away, as it does on Linux with no
`DISPLAY` or `WAYLAND_DISPLAY`. With `wait_ready: true` the call then waited
out `timeout_seconds` and returned `ipc_ready: false`, which read as "retry".

Now an exit before KiCad is up is an error whose message gives the exit status
and the last 20 lines of KiCad's stderr, each cut to 500 characters, the same
way `open_schematic_viewer` reports one. With `wait_ready: true` the wait ends
as soon as KiCad exits, even while a ping is waiting for an answer, rather than
at the timeout. With `wait_ready: false` KiCad is watched for one second,
so a successful call now takes about one second longer. Successful responses
are unchanged.

KiCad no longer inherits the server's stdin and stdout, which carry the stdio
transport's JSON-RPC stream. Both are `/dev/null` (`NUL` on Windows). KiCad's
stderr is read by the server and written to the server log as `kicad`
warnings, so that output now stops when the server exits.

### `check_schematic_overlaps` passes symbols that meet at a pin tip (patch release)

`check_schematic_overlaps` used to compare one envelope per symbol, covering
both its drawings and its pins. A power symbol on a pin tip therefore shared
area with the symbol it connects to, and was reported as a
`component_overlap`. The tool now compares the drawings and the pins
separately. A pair is reported when the drawings share area, when a pin runs
into the other symbol's drawing, or when two pins meet anywhere but tip to tip,
as KiCad connects pins only there. Pins meeting tip to tip and drawings that only
touch are not reported. Response fields are unchanged: `bounds_a`, `bounds_b`,
`overlap_x_mm` and `overlap_y_mm` still describe the envelopes, so a pair
reported only for its pins can show a depth of 0 on one axis.

### `move_labels_by_offset` moves the label it names, with its fields (patch release)

`move_labels_by_offset` used to edit the first `(at ` in each label's text. For
a label whose name contains `(at `, that match was inside the name: the tool
rewrote the name, left the label where it was, and still counted it in
`moved_labels`. It also moved only the anchor, so a global label's
`Intersheetrefs` field stayed at its old position.

It now edits the label's own `(at …)` and the `(at …)` of each of its fields,
as KiCad's own move does, and leaves the name alone. Moved coordinates carry no
float noise: `114.3 - 2.54` is written as `111.76`. After the write the tool
reads the file back. If any label of that name is not at its moved anchor, the
call fails with `mutation_outcome_uncertain`; the file has been written, so
reload it before retrying. Arguments and the success response are unchanged.

### `add_power_symbol` accepts a pin (minor release)

`add_power_symbol` takes `reference` + `pin_number` as an alternative to
`x` + `y`, like `connect_to_net`. The symbol is placed on the pin's
endpoint, unsnapped, so an off-grid pin is still reached. When `rotation` is
omitted it is derived from the pin, so the symbol faces away from the
component body; an explicit `rotation` still wins.

`x` and `y` are no longer listed as required in the schema, and the advertised
`rotation` default of `0` is gone because it now applies only to coordinates.
A coordinate call behaves exactly as before. A call must give one selector:
mixing the two, or giving half of one, is `invalid_argument` naming the field.
A reference or pin that is not on the sheet is `stale_target`, and a pin that
more than one placed symbol carries is `ambiguous_target` with the candidates.
None of these refusals writes.

No tool, argument, or response field was renamed or removed.

### `update_pcb_from_schematic` refuses an update that would drop a footprint's groups, points or variants (patch release)

KiCad's API updates a footprint by replacing it with one built from the
footprint message sent, and that message carries none of the groups, points or
variants the footprint owns, so the replacement lacked them. A planned update
of such a footprint now makes the dry run and the apply a `conflict`, before
any commit, with one `footprint_children_not_carried` diagnostic per footprint
naming what it owns. Update those footprints with KiCad's Update PCB from
Schematic, which edits them in place. No item read lists these, so the sync
reads the board as KiCad writes it, and only when the plan updates a footprint;
a footprint missing from that text, or text that does not parse, refuses the
update the same way. A footprint's membership of a board-level group is not
affected: KiCad restores it on replacement. An update still drops what a
footprint owns beyond these three that the message does not carry, such as its
unit metadata, which KiCad's own Update PCB restores. The response shape is
unchanged.

### KiCad 10's schematic editor is reported as unsupported, not stale (minor release)

KiCad 10.x reports an open schematic by its file name alone, with no project
and no sheet path; KiCad 11 adds the schematic editor to its IPC API and
reports both. The editor-navigation tools used to call that a malformed
identity and refuse with `stale_target`, which read as a Copperpour-side race.

- `get_editor_state` now succeeds on KiCad 10 with a schematic editor open.
  The schematic editor is reported with `addressable: false`, no documents,
  its document, selection and cross-probe capabilities `unsupported`, and an
  `unavailable_reason` naming the KiCad version. The PCB editor is observed as
  before. The call used to fail as a whole.
- `get_editor_selection`, `mutate_editor_selection`,
  `resolve_navigation_target` and `resolve_cross_probe_target` refuse a
  schematic request on KiCad 10 with `unsupported_capability`,
  `capability: "schematic_editor_document_identity"`, and `kicad_version`
  where KiCad reports it. They used to return `stale_target`.
- A malformed identity on a supported path is still `stale_target`, now with
  the identity's own reason in every one of these tools.

No argument changed, and no identity is taken from the saved file, the board
or the caller in place of KiCad's.

### `create_netclass` and `get_netclasses` carry the differential-pair settings (minor release)

`create_netclass` could not set a netclass's differential-pair width, gap or
via gap, and `get_netclasses` did not report them. `create_netclass`
now takes `diff_pair_width`, `diff_pair_gap` and `diff_pair_via_gap`,
optional, in mm and greater than zero. An update changes only the ones named.
A new named class without them leaves them out of the project file, so its
width and gap keep resolving from the Default; the four older settings keep
their creation defaults. A Default is still written complete, and an
incomplete one is still repaired without touching values already set.

`create_netclass`'s reply and each class `get_netclasses` reports gain the
three fields. The reply reports the class as stored, `null` where it sets
none. `get_netclasses` reports them resolved, naming in `inherits` those taken
from the Default. KiCad 10.0.6 never fills a named class's `diff_pair_via_gap`
from the Default (`addMissingDefaults` has it commented out), so a named class
without its own reports `null` and does not list it. KiCad 10.0.6's router and
DRC never use a named class's via gap, and its Board Setup, which has no via-gap
column, drops one when its changes are applied.

No argument or field was renamed or removed.

### `get_net_connections` lists the net's pins and all its labels (minor release)

`get_net_connections` was described as returning a net's pins and labels but
returned only the labels and a `connected_points` count. It now adds `pins`,
one `{reference, pin, name, x, y}` entry per component pin on the net. As in
`kicad-cli sch export netlist`, power symbols and `PWR_FLAG`s (`#` references)
name a net but are not listed as its pins.

`labels` is now chosen by net rather than by name, and each entry carries the
`net` it spells. A net with several names (a `+3V3` power symbol beside a `VCC`
label) used to list only the labels spelling the requested name, while
`connected_points` covered the whole net; asked by any of its names, it now
lists every label on it, and `label_count` counts them all. A net with one name
answers as before, apart from the added `net` field.

A schematic where a placed symbol's library entry cannot be found is refused
with an error instead of answering with that symbol's pins missing.

### setting a schematic sheet's title block (minor release)

New `sch_hierarchy` tool `set_schematic_title_block` sets the same fields as
`set_board_title_block` (`title`, `date`, `revision`, `company`,
`comment_1`..`comment_9`) on a schematic sheet file, whose sheets resolve
`${REVISION}`, `${ISSUE_DATE}` and the rest from it. `scope` is `sheet` (the
default) or `hierarchy`, which also sets every sheet file below the given one,
each shared file once, and commits them in one journaled file transaction.
An omitted field keeps its value, an empty string clears it, and a call that
supplies none is refused as `invalid_argument`.

The tool refuses before writing while KiCad's lock is beside any target or
beside the owning project's root schematic (`conflict`), when a placed sheet
file is missing (`file_not_found`), when a sheet lies outside the project
directory or the hierarchy is deeper than 20 sheets
(`unsupported_capability`), and when a sheet changed after it was read
(`conflict`). A title block holding something the model cannot represent is
refused as `unsupported_capability` with `capability:
"unrepresentable_title_block"`, by this tool and by `set_board_title_block`.
It returns each sheet's block read back after the write and `changed`; a
readback that differs is `mutation_outcome_uncertain`, naming every file the
transaction replaced. The `sch_hierarchy` toolset description now mentions
title blocks. Existing tools are unchanged.

### setting the board's title block (minor release)

New `pcb_board` tool `set_board_title_block` sets any of `title`, `date`,
`revision`, `company` and `comment_1` to `comment_9`, the fields that
`${TITLE}`, `${ISSUE_DATE}`, `${REVISION}`, `${COMPANY}` and
`${COMMENT1}`..`${COMMENT9}` resolve from on the board. An omitted field keeps
its value, an empty string clears it, and a call that supplies none is refused
as `invalid_argument`. Values are stored verbatim.

When KiCad holds the board, the write goes through `SetTitleBlockInfo`, which
the PCB editor handles from KiCad 10.0.1. The change is unsaved and has no undo
step. An older KiCad answers `unsupported_capability`, and the file is not
touched. Otherwise the saved file's `(title_block …)` node is rewritten as KiCad
writes it, and nothing else in the file changes. Both paths return the block
read back after the write, `changed`, `source` and `saved` (`false` for the
live board); a readback that differs is `mutation_outcome_uncertain`. Existing tools
are unchanged.

### `move_region` can move a whole block rigidly (minor release)

`move_region` takes an optional `include` argument. `"symbols"`, the default,
is the behavior so far: symbol units move, snapped to the 1.27 mm grid, and
wires stay. With `"all"`, everything inside the box moves by exactly
`(dx, dy)`: symbols and power symbols, wires, buses, bus entries, junctions,
local, global and hierarchical labels, directive labels, texts, text boxes and
sheets. No-connects follow their pins, and a marker on no pin moves with the
box. Graphic shapes and images stay where they are.

The rigid move refuses before writing, with `plan_blocked` and one reason per
problem, when a wire, bus, bus entry, symbol or sheet crosses the box edge (a
wire passing through with both ends outside counts, and so does a symbol with
its origin and a pin on different sides), or when any pin's net would change,
for example because a moved pin lands on a wire outside the box. A successful
response adds `items_moved`, counting the non-symbol items moved by kind;
no-connects stay in `no_connects_moved`. A label now keeps its fields with it when it
moves, as a global label's `Intersheetrefs`. Calls without `include` are
unchanged.

### wire tools dot a T built from wire ends (patch release)

`add_wire`, `batch_add_wire`, `connect_to_net`, `batch_connect_to_net`,
`connect_pins`, `batch_connect_pins` and `add_schematic_connection` used to add a
junction dot only where a wire end landed mid-span on another wire, or where a
wire passed over a pin. When three or more wire ends met at one point, they
wrote no dot. KiCad still connected the ends, but the sheet showed a T that
looked like a crossing.

Now every point a new wire touches is judged by how many distinct exits meet
there, counted as eeschema's `JUNCTION_HELPERS::AnalyzePoint` counts them. A
wire ending there is one exit, and a wire passing through is two. Each symbol
with a pin tip there is one more, and so are a sheet pin and the wire side of a
bus entry. Three or more exits get a dot. So two wire ends meeting at a pin
tip, a sheet pin or a bus entry also get one. A plain corner, or two wires that
overlap and leave in the same direction, gets none. That includes a collinear
overlap whose end lands mid-span, which used to get a dot. Pins that one symbol
stacks on a point, or that two body styles put there, count once.
Connectivity, schemas and response shapes are unchanged.

### sheet tools keep symbol instance paths to live sheets (patch release)

`add_hierarchical_sheet` used to add a path to each symbol of a reused child
file and never remove one. After `delete_sheet` and a re-add, the child kept a
path naming the deleted sheet, and every later Copperpour write to it was refused
with `stale_target`. Linking a file now keys its symbols to exactly the sheets
that place it in the project. Paths naming a sheet that no longer exists are
dropped, but only when every sheet of the hierarchy can be read. Paths under
another project name are kept.

- `delete_sheet` drops the deleted sheet's path from a child file that other
  sheets still place. It adds `unlinked_symbol_instances`, the number of
  symbols it changed. A file nothing else places is left untouched.
- `duplicate_sheet` keys the copy's symbols to the new sheet only, not also to
  the source's sheets.
- A sheet added inside a child sheet is keyed from the project root through
  that sheet, as KiCad resolves it, rather than from the child file's own UUID.
  `project_name` for `add_hierarchical_sheet` and `duplicate_sheet` now
  defaults to the owning project's name, not the parent file's stem. A
  different name is refused as `invalid_argument`, since symbols keyed to it
  fail every later write. A child sheet placed more than once cannot take a
  new sheet (`invalid_argument` on `schematic`). A sheet file in a project
  folder that no project places is refused as `conflict`, because a sheet
  added inside it would be keyed to no real hierarchy. Each refusal comes
  before anything is written.
- Only a project root receives the `sheet_instances` footer. A nested parent
  no longer gets the root's page-1 entry written into it.

### routed connections refuse to join another net (patch release)

`connect_pins`, `batch_connect_pins` and `add_schematic_connection` route an
L-bend, horizontal leg first. A leg that passed over another pin's tip got a
junction there, and a corner that landed on a sheet pin connected to it. Each
route also dotted every junction-less T anywhere on the sheet, which KiCad
reads as two nets. So pins, labels and sheet pins on other nets (or on none)
silently joined, and the call still reported success.

Each route now dots only the T's it forms itself, and is checked before it is
written. If the horizontal-first bend would join anything beyond the nets at
its two endpoints, the vertical-first bend is tried. Ending on a wire mid-span
still taps that wire's net. If both bends would join another net, or a placed
symbol's pins cannot be resolved so the check cannot see them,
`connect_pins` and `add_schematic_connection` refuse with `plan_blocked` and
write nothing. `reasons` holds one entry per bend tried.
`batch_connect_pins` skips that pair, adds
`"<ref1>.<pin1> -> <ref2>.<pin2>: <reasons joined by '; '>"` to `errors`,
still writes the other pairs, and counts only routed pairs in
`connected_count`.

Because the corner can now be on either side, `connect_pins` and
`add_schematic_connection` add `path`: the route's points as `[[x, y], …]`,
corner included. A route that merely crosses another wire without a junction
is not a connection and is unchanged.

### pin-location tools report each placement's mirror (minor release)

`get_schematic_pin_locations` and `batch_get_schematic_pin_locations` now
return `mirror_x` and `mirror_y` beside `rotation`, at the top level (the
lowest unit, like `x`, `y` and `rotation` there) and on each `units[]` entry.
They are the names `get_schematic_component` already uses. The fields are
additive; pin positions are unchanged.

### `add_schematic_text` writes coordinates as KiCad writes them (patch release)

`add_schematic_text` wrote the caller's `x`, `y` and `rotation` into the file
as given, so a value carrying float noise, such as `54.60999999999999` from an
older response, was written that way. Each is now rounded to the six
decimals KiCad writes, moving the text by less than 1e-6 mm. The response still
echoes the caller's values. When the saved file does not hold the text at the
rounded position, the call returns `mutation_outcome_uncertain`. A value so
large that rounding makes it infinite, such as `1.8e303`, is refused as
`invalid_argument` before anything is written. Arguments are unchanged.

### library symbols take Footprint, Description, keywords, filters and custom fields (minor release)

`create_symbol` accepts five new optional arguments:

- `footprint`
- `description`
- `keywords`, a space-separated string
- `fp_filters`, an array of patterns
- `fields`, custom fields such as `MPN` or `LCSC` as name: value, the same
  shape `edit_schematic_component` takes

Before, `create_symbol` always wrote an empty Footprint and Description and
could write none of the others. Custom fields are written hidden, in name
order. An empty `keywords` or `fp_filters` writes no property, as KiCad does. A
custom field named after a mandatory field (in any case), or one with a `ki_`
prefix, is refused as `invalid_argument`. Footprint, Description, keywords and
filters have their own arguments, and `set_symbol_properties` does not change
Reference, Value or Datasheet. `create_symbol` now also escapes `"` and `\` in
field values. Before, a quote in `value` or `datasheet` produced a library that
did not parse.

The new tool `set_symbol_properties` (toolset `library`) changes the same
fields on an existing symbol, named by `library_path` and `symbol_name`.

- Only the fields passed change. An existing field keeps its position, size
  and visibility.
- A new field is written hidden, in KiCad's own field order.
- An empty `keywords` or `fp_filters` removes that property.
- On a KiCad 6/7 library, `description` replaces the `ki_description`
  property, which is where KiCad reads it from in that format.
- The response's `changes` gives `{"previous", "current"}` for each changed
  field, keyed by KiCad's property name, with `null` for an absent property.
- A call that changes nothing writes nothing.

Refusals:

- A file that changed after it was read is refused as `conflict`.
- A symbol name defined twice is refused as `ambiguous_target`.
- A file that is not a symbol library is a `handler_error`, like other paths
  that exist but cannot be used.
- When the file does not hold the edit on readback, the tool reports
  `mutation_outcome_uncertain`.

### `set_footprint_metadata` reports what it replaced (patch release)

`attributes` replaces the whole `(attr …)` block, so a caller who added
`exclude_from_bom` without repeating `smd` or `through_hole` silently left the
footprint with no type. KiCad then reads it as unspecified.

The response now adds `changes`, which maps each changed field to its
`previous` and `current` value: a string, or `null` when absent, for
`description`, and arrays for `tags` and `attributes`. It also adds `warnings`,
an array of strings that is empty when there is nothing to say. A warning is
given when an `attributes` replacement drops the footprint type, or drops an
attribute the `attributes` argument does not accept, such as
`allow_soldermask_bridges`
([#119](https://github.com/Copperpour/Copperpour/issues/119)). `current` reflects what
was written.
`success`, `footprint_path` and `changed_fields` are unchanged, and so is what
is written.

### footprint flips mirror inner copper layers (patch release)

A footprint that changes sides now moves its inner copper items the way KiCad's
`FlipLayer` does. On N copper layers, `In<k>.Cu` goes to `In<N-1-k>.Cu`, so
`In2.Cu` and `In5.Cu` swap on an 8-layer board. Both side changes are covered:
`flip_component` on a closed board, and `update_footprints_from_library` on a
back-side footprint. Both used to leave inner layers where they were. The
refresh now also mirrors text on inner copper, as KiCad does. Wildcard, user
and other non-copper layers are unchanged, and so are a pad's
`zone_layer_connections`, which KiCad's own flip also leaves alone.

When an inner layer the footprint uses is not on the board (`In5.Cu` on a
4-layer board), both refuse instead of following KiCad, which clamps it to
`In1.Cu`. `flip_component` returns `plan_blocked` with `operation:
"flip_component"` and leaves the file unchanged. The library refresh reports a
`footprint_update_conflict` diagnostic for that reference.

The file flip reads the stack from the board's `(layers …)` table, or assumes
KiCad's two-layer default when there is none. It returns `plan_blocked` for a
table whose copper layers are not `F.Cu`, `In1.Cu`..`In<N-2>.Cu` and `B.Cu`,
and refuses a board with two tables or a pad with a per-layer `(padstack …)`,
whose inner entries KiCad would also move. The refresh takes KiCad's
copper-layer count, and its `plan_revision` now includes that count, so a
revision from an earlier build needs a new dry run. The native IPC flip is
unchanged.

### a copper zone blocks pad-net changes only on its own net (patch release)

`update_pcb_from_schematic` refuses to move a pad between nets while copper
on the old or new net is routed (`routed_pad_net_change`). On a board with any
zone, it used to count every board net as routed, so no pad on such a board
could change net. A board-level copper zone now counts as copper on its own net
only, as KiCad reports it in `Zone.copper_settings.net`, and a rule area counts
as none. A plan that conflicted only because of a pour on another net is now
`ready`. A zone whose net KiCad does not report still blocks every net.
Response shapes are unchanged.

### board file fallbacks refuse a board that changed mid-edit (patch release)

`add_layer` always edits the saved board file. `set_board_size`,
`add_board_outline`, `delete_graphics`, `add_board_text`, `add_zone`,
`add_copper_pour` and `import_svg_logo` edit it when no live KiCad holds the
board. They used to read the file, splice in the edit and replace it
unconditionally, so a save that landed in between (KiCad's autosave, an editor,
another call) was overwritten with an edit of the older read, and the call
still reported success.

The write now goes through only while the file still holds the bytes the edit
was read from. Otherwise the call returns `conflict` with the board in `paths`
and leaves the newer file as it is; reload and retry. If the file no longer
holds the edit when read back after the write, the call returns
`mutation_outcome_uncertain`; reload and inspect the board before retrying.
Successful responses and the IPC path are unchanged.

### board text, logo and zone writers refuse an unknown layer (patch release)

`add_board_text`, `import_svg_logo`, `add_zone` and `add_copper_pour` now
refuse a `layer` KiCad has no board layer for, such as the typo `F.Silk`, as
`invalid_argument` with `field: "layer"`. Before, a live KiCad was sent the
item on `BL_UNDEFINED`, which KiCad 10 does not validate, and the file
fallback wrote the name into the board, which KiCad 10.0.6 then refuses to
load. The refusal comes before KiCad is asked anything or the board is read,
so neither changes. Every name these tools accepted and KiCad also accepts
still works, and the `F.SilkS` default is unchanged. Response shapes are
unchanged.

### `add_board_text` writes coordinates as KiCad writes them (patch release)

When no live KiCad holds the board, `add_board_text` wrote the caller's `x`,
`y` and `rotation` into the file as given, so a value carrying float noise,
such as `54.60999999999999` from an older response, was written that
way. Each is now rounded to the six decimals KiCad writes, moving the text by
less than 1e-6 mm. The response still echoes the caller's values. When the
saved file does not hold the text at the rounded position, the call returns
`mutation_outcome_uncertain`. A value so large that rounding makes it
infinite, such as `1.8e303`, is refused as `invalid_argument` before the file
is written. The live-editor (IPC) path is unchanged. Arguments are unchanged.
The prose `message` of every `mutation_outcome_uncertain` result now
says "file mutation" instead of "schematic mutation"; its fields are unchanged.

### `export_specctra_dsn` refuses per-layer padstacks (patch release)

A KiCad 10 pad in `front_inner_back` or `custom` padstack mode can have a
different shape or size on `B.Cu` and the inner layers. The exporter read only
the front geometry and wrote it on every copper layer, so Freerouting routed
against copper the board does not have. KiCad 10.0.6's own DSN exporter does
the same, so the native bridge is no remedy.

`export_specctra_dsn` now refuses such a pad, or a locked via with such a
padstack, under every `native_bridge_mode`, with a `handler_error` naming the
item and its mode. Nothing is written. A normal padstack, which KiCad saves
with no `(padstack ...)` block, exports as before. To route the board, set the
padstack back to normal in KiCad. Response shapes are unchanged.

### `export_specctra_dsn` turns rotated footprints' pins once (patch release)

A pad's angle in a `.kicad_pcb` already includes its footprint's rotation. The
Rust exporter wrote that angle as the pin's `(rotate ...)`, and the
footprint's `(place ...)` rotation turned the pin again, so Freerouting routed
around every rotated footprint's pads at the wrong orientation. A pin's
`(rotate ...)` is now the pad's angle within its footprint, normalized to
[0, 360), kept to six significant digits and omitted when 0, as KiCad's own
exporter writes it. A footprint at 0° whose pad angles have at most six
significant digits exports as before.

KiCad's native DSN of a board whose pins carry a `(rotate ...)` could not be
read, so `native_bridge_mode` `prefer` fell back to the Rust export and
`require` refused. Both now read it, and treat a native pin rotation that
differs from the Rust export's like any other mismatch. Arguments, response
fields and the manifest are unchanged.

### `export_specctra_dsn` exports rounded-rectangle pads (minor release)

`export_specctra_dsn` refused any board with a `roundrect` pad, which covers
most stock SMD footprints. It now exports them. Specctra has no rounded
rectangle, so the DSN carries each one as a polygon, as KiCad's own exporter
does. The polygon's edges are tangent to the corner arcs, so it encloses the
rounded rectangle and stands at most about 1 µm outside it. As for every pad
shape, the pad's size is first rounded to the micrometre.

What changes for a caller:

- The response's `capabilities.supported_profile` is now
  `two_layer_front_side_circle_rect_roundrect_no_existing_routing_or_zones`;
  it was `two_layer_front_side_circle_rect_no_existing_routing_or_zones`.
- In the reverse manifest, `supported_profile.pad_shapes` lists `roundrect`.
  A rounded-rectangle padstack has `"shape": "roundrect"` and a new
  `corner_radius_um`: KiCad's `min(width, height) * roundrect_rratio`, rounded
  down to the micrometre. Circle, rect and via padstacks keep their old
  fields. `plan_specctra_ses_import` and `apply_specctra_ses` accept both
  forms.
- A chamfered pad, which KiCad also writes as `roundrect`, is still refused,
  now with `pad <ref>-<n> has chamfered corners`.
- With `native_bridge_mode` `prefer` or `require`, KiCad's polygon for a
  rounded-rectangle pad is checked against the pad, not against the Rust
  polygon, because the two exporters approximate the corners differently. The
  polygon may sit inside the pad by KiCad's default 5 µm arc error and outside
  it by the corner growth KiCad's exporter adds. A project whose maximum arc
  error is set above 5 µm fails this check, so `require` refuses and `prefer`
  falls back to the Rust export. Circle and rect pads still have to match
  exactly. KiCad's native DSN of most stock footprints is still refused before
  this check, for reasons unrelated to pad shape
  ([#98](https://github.com/Copperpour/Copperpour/issues/98)).

### `export_pdf` and `export_svg` default to the front view (patch release)

Both tools documented an omitted or empty `layers` as "all visible layers", but
passed no layer list to `kicad-cli`, which refuses that with "At least one layer
must be specified". `kicad-cli` has no visible-layers option, so the
documented default never worked.

An omitted or empty `layers` now plots the board's front view on one page:
whichever of F.Cu, F.Mask, F.SilkS, and Edge.Cuts the board declares, drawn
in that order so the silkscreen sits on top. Inner
and back copper are left out, because every copper layer on one page cannot
be read. Pass `layers` for any other view. Both responses now include the
`layers` that were plotted, as `export_gerber`'s already does. A `layers` item
that is not a string is refused as `invalid_argument` instead of being dropped.

### `rename_project` refuses a file that changed mid-rename (patch release)

`rename_project` used to read each file it rewrites and write it back
unconditionally. If KiCad or another writer saved one of them in between, the
rename replaced that save with the older copy plus the new name, and reported
success.

It now reads every file before renaming any, and rewrites them in one journaled
transaction that replaces a file only if it still holds what was read. If one
changed, or KiCad opened one under its new name, nothing is rewritten, the
renames are undone, and the call returns `conflict` naming that file under its
old name. Retry the rename. As with other writes, a KiCad lock on a board
returns `unsafe_file_fallback` rather than `conflict`.

Three refusals now come before anything moves:

- KiCad holds one of the files under its old name (a `~NAME.kicad_sch.lck` or
  `~NAME.kicad_pcb.lck` beside it). Its next save would recreate the old name,
  outside the renamed project. Close the project in KiCad first.
- A file cannot be read.
- A `.konnect-transaction-*.json` journal left by an earlier interrupted call
  cannot be recovered. Use `konnect transaction status` to inspect it.

When the outcome cannot be proven, the call returns
`mutation_outcome_uncertain`. This happens when the transaction fails after its
journal was written (the `path` is that journal, and the files stay renamed), or
when undoing the renames fails. Arguments and the success response are unchanged.

### Windows errors name resolved paths without `\\?\` (patch release)

On Windows, errors printed a board or lock path that Copperpour had resolved in
its extended-length form, `\\?\C:\…`, beside the caller's own spelling of the
same directory. These now print the ordinary form: `C:\…` for a drive path and
`\\server\share\…` for a `\\?\UNC\…` network path. A path that the ordinary
form would name differently keeps its prefix: one of 260 characters or more, or
one with a reserved device name such as `NUL`, or a component that ends in a
dot or a space.

This covers every path in `wrong_document`, `ambiguous_target`, `stale_target`
and `ambiguous_open_board` (`requested`/`target`/`path`, `open_documents`,
`candidates`, `previously_bound`, and the reason text), and the sibling-lock
path in `unsafe_file_fallback` messages and in `source_evidence.detail`. A path
the caller typed prints as typed unless it began with `\\?\` itself. Board
matching still compares resolved paths. Field names and error kinds are
unchanged, and other platforms are unaffected.

### a listener that closes mid-negotiation is `handshake_failed` on Unix (patch release)

A dial to a listener that accepts and then closes before NNG's negotiation
could report `reason: "transport_error"` with "Socket is not connected", as
seen on macOS (os error 57), depending on which call saw the close first. On
every Unix target that `ENOTCONN` now reports `handshake_failed`, as `Closed`
and `ConnectionReset` already did and as NNG itself classifies `WSAENOTCONN`
on Windows. No other raw OS error changes, and response shapes are unchanged.
### batch_delete says where reference designators go (patch release)

`batch_delete` deletes components by `references` and other items by `uuids`.
A reference passed in `uuids` is still not deleted, but its error now names the
right argument: `UUID 'J3' not found; 'J3' is a component reference, pass it in
references`. Other unknown UUIDs, and a reference also passed in
`references`, keep `UUID '<id>' not found`. The tool description and the
`uuids` property description now name both arguments. Argument types and
response shapes are unchanged.
### `update_pcb_from_schematic` keeps parts excluded from the BOM on the board (minor release)

The sync dropped every symbol marked *Exclude from bill of materials*, so test
points, wire pads and mounting holes never reached the board, and a part with
both flags off was dropped without being listed. KiCad's own Update PCB
removes only a part marked *Exclude from board*; *Exclude from BOM* sets the
footprint's attribute.

The sync now does the same:

- A symbol with `(in_bom no)` and `(on_board yes)` is added or updated like any
  other, its footprint's `exclude_from_bill_of_materials` attribute set from the
  symbol, as `dnp` is. A footprint whose attribute differs from its symbol is
  planned as an update.
- Only `(on_board no)` keeps a part off the board, and such a part is always
  listed under `skipped_by_flag`, whatever its BOM flag.
- Each `add` and `update` change carries `exclude_from_bom` beside `dnp`.

A board synced before this change gains the footprints the old sync dropped on
its next sync. No argument was renamed or removed.

### omitted rectangular symbol pin coordinates are distributed (patch release)

`create_symbol` no longer places every coordinate-less rectangular-unit pin at
one point. On each angle-selected edge (left by default), omitted `y` values
for left/right pins or omitted `x` values for top/bottom pins are spaced at
2.54 mm pitch in input order. Supplied edge-axis coordinates are preserved and
automatic slots avoid them. Repeated physical pin numbers share an automatic
slot on the same edge, preserving intentional graphical stacks.

This shared rectangle behavior applies to `pins`, `units[].pins`, and a glyph
that falls back to a rectangle. Existing body sizing can still move the other
coordinate outward to meet the body; use the returned resolved pin coordinates
for wiring. Custom `graphics` still require explicit coordinates and glyphs
that fit retain their established layout. Tool schemas and response shapes are
unchanged; this does not infer electrical pin roles or redesign a supplied layout.

### `update_pcb_from_schematic` copies symbol fields onto footprints (minor release)

The sync carried no symbol field beyond Reference, Value and the footprint.
`LCSC`, `MPN`, Datasheet, Description and every custom field stayed off the
board, and a field changed in the schematic never reached it. DRC's schematic
parity reported each one, as `Missing symbol field` or as a field that differs.

The sync now copies the fields KiCad's Update PCB from Schematic copies, with
that dialog's defaults: "Update footprint fields from symbols" on, "Remove
footprint fields not found in symbols" off.
- **Which fields:** every symbol field but Reference, Value, Footprint and
  Component Class, an empty one included.
- **A field the footprint already has** keeps its layer, position, visibility
  and font, and takes the symbol's text. That includes a field the library gave
  it, so the symbol's value wins, as in KiCad.
- **A field the footprint lacks** is added hidden on F.Fab, or B.Fab for a
  footprint on the back, at the footprint's position and rotation. It uses
  KiCad's default fabrication text: 1.0 mm, with a 0.15 mm stroke. Datasheet and
  Description, which every KiCad footprint has, are made as KiCad's footprint
  constructor makes them when the library carried neither.
- **A footprint field the symbol lacks** is left in place.

This covers added footprints and existing ones. A footprint whose fields alone
differ from its symbol's is now planned as an update, whoever placed it. An
update sends the whole footprint back to KiCad, as every update already did, so
such a board shows an update for each footprint whose fields differ on its next
sync.

Each planned change gains `fields`, a list of `{name, value}`. An addition lists
every field it receives; an update lists only the fields it changes. The
post-apply readback compares each one's text, layer and visibility, as it does
the library's fields.

Not covered: the per-variant field values a KiCad 10 netlist can carry, and the
board's own text settings, which Copperpour does not read. The styles above are
KiCad's defaults. With Board Setup's "Apply board defaults to footprint fields"
on, which is off by default, KiCad restyles every field of a footprint it adds
from those settings, and the sync does not.

### `update_pcb_from_schematic` gives footprints their library's fields (patch release)

The previous release carried a footprint's library attributes, description,
tags and 3D models. Its fields still came from a fixed template:
- Value went on the silkscreen, hidden, and Reference and Value had no font
  thickness;
- the library's Datasheet, Description and custom properties, such as the
  `KiLib_Generator` on 12,018 stock footprints, were left off.

A footprint the sync adds now has the library's fields:
- **Reference and Value** with the library's layer, visibility, font,
  position and keep-upright setting, holding the schematic's text;
- **Datasheet and Description** where the library has them;
- **every custom property.**

The post-apply readback also checks each field that was sent: its text, layer,
visibility and whether it is kept upright. A difference is reported as
`board_readback_differs`, as other readback differences are.

A footprint whose properties cannot be read is still placed, with the default
fields as before. The plan then carries a non-blocking `library_fields_not_carried`
diagnostic naming the footprint, its parts and the reason. 15 of KiCad 10.0.5's
15,451 stock footprints repeat a property name and are placed this way.

The library property reader is shared with `update_footprints_from_library`.
Both now read `(unlocked yes)` on a property instead of refusing the footprint:
3,353 stock footprints carry it. The clause is KiCad's keep-upright setting,
not a lock: a field without it is kept upright, and one with it is not. Fields
used to be sent as not kept upright, so KiCad saved `(unlocked yes)` on every
field either tool wrote; they now keep the library's setting.
`update_footprints_from_library` still refuses footprints for any other child
it cannot represent, including a `(locked …)` clause on a property, which no
stock footprint carries.

### `copy_routing_pattern` copies routing from boards KiCad saved (patch release)

`copy_routing_pattern` matched `(segment` and `(via` as two-space-indented
text, which KiCad 10 never writes, so it copied nothing from a board KiCad had
saved and reported `copied: 0`. It now reads top-level `segment`, `arc` and
`via` items from the parsed board.

- **Selection:** an item is copied when every point that places it (a
  segment's `start`/`end`, an arc's `start`/`mid`/`end`, a via's `at`) is
  inside the source region, edges included. Vias used to be skipped even on
  the old layout, because the filter read a `(start …)` they do not have.
- **Crossing items:** an item with only some points inside is not copied. It
  is listed in the new `excluded_crossing` array as `{kind, uuid}`.
- **Copies** keep every attribute (layer, net, width, size, drill, layers,
  `locked`, …), get a fresh `uuid` (or `tstamp`, on boards from KiCad 7 and
  earlier), and have each coordinate rounded to the six decimals KiCad writes.
- **Refusals, with the board untouched:**
  - KiCad holds the board, or a KiCad lock file sits beside it.
  - `invalid_argument`: `src_x2 < src_x1` or `src_y2 < src_y1`; a destination
    equal to the source anchor (field `dest_x`), which would stack every copy
    on its original; a `net_map` value that is not a string, or names a net
    no item on the board carries (field `net_map.<name>`); `net_map` on a
    board that references nets by number, as KiCad 9 boards do (field
    `net_map`).
  - A routing item anywhere on the board without readable points or an
    identity, since whether it is in the region cannot be known.
  - `conflict`: the board changed after it was read. This is new: the file
    used to be replaced without that check.
- **Response:** `copied` is counted in the board text the write verified on
  disk. New keys are `copied_by_kind` (`segment`, `arc`, `via`), `uuids` (the
  copies) and `excluded_crossing`. A successful write adds the `warning` the
  other file-only board edits carry. `dx`/`dy` are rounded the same way.

### project-file writers refuse while KiCad holds the board (patch release)

`set_design_rules`, `create_netclass` and `assign_net_to_class` edit the
board's sibling `.kicad_pro`. When KiCad saves a board it holds, it rewrites
that file from its own copy. So an edit made while KiCad held the board was
reported as a success and then reverted on KiCad's next save, with no warning.
On KiCad 10.0.5, all three values went back as soon as `run_drc` with
`sync_live_board` saved the board.

All three tools now run the check `set_predefined_sizes` already runs. While
KiCad holds the board, they refuse and leave the project file untouched. The
check comes before the file is read as well as before it is written, so a call
that would change nothing is refused too: while KiCad holds the board, the file
can be older than what KiCad holds. Close the board in KiCad, or make the
change there, and retry. A KiCad that holds a different board, or none, does
not affect these tools. Response shapes are unchanged.

### `get_board_extents` names what KiCad will not list, and measures text boxes (minor release)

KiCad 10 will not list tables or generators through `GetItems`; it answers
`AS_BAD_REQUEST`. The live read used to skip both without a word, so an answer
read as complete bounds when it was not. It now asks for both on every read and
adds `unavailable_item_classes`, one entry per class it could not measure:

- `{"class": "tables", "reason": "refused", "kiapi_status": "AS_BAD_REQUEST",
  "message": "…"}` carries KiCad's own answer;
- `{"class": …, "reason": "undecodable", "listed_count": n}` is for a KiCad that
  does list a class the bundled protocol has no message for, so the items
  cannot be measured.

A class that Copperpour does measure, if KiCad refuses it the same way, is now
named there too, and the rest of the read still answers. It used to fail the
whole read. Any other failure still fails the read. A saved-file answer
carries `unavailable_item_classes: []`, since it lists every item and names
what it cannot measure in `unmeasured_item_counts`.

The saved file now measures text boxes, as KiCad does: their corners, or the
four `pts` KiCad writes for a turned box, plus half the stroke width whether or
not the border is drawn. Text overflowing the box does not count. Board text
boxes move from `unmeasured_item_counts` to `measured_item_counts`
(`text_boxes`). Footprint text boxes count toward their footprint's box, except
on `Cmts.User`, `Dwgs.User`, `Eco1.User`, `Eco2.User` or a private layer, and
`footprint_text_boxes` is gone from `unmeasured_item_counts`. A saved-file
extent can therefore grow where a board has text boxes.

A footprint point or a via layer whose `size` is present but unreadable is now
skipped and counted in `skipped_item_count`. The point used to take the 1 mm
default, and the via used to keep its base diameter.

### `update_pcb_from_schematic` places footprints with their library data (patch release)

Footprints that `update_pcb_from_schematic` added used to reach the board with
only their pads, drawings and Reference/Value fields. Everything else the library
footprint carries was left at its default:

- the mounting style (`smd`, `through_hole`) and exclusion flags from `(attr …)`;
- the description and keywords;
- every 3D model.

As a result, KiCad treated each synced part as unspecified. `export_3d` with its
default arguments left all of them out of the STEP, and KiCad's DRC flagged each
one as `lib_footprint_mismatch`.

A footprint the sync adds now carries all of these from its library. DNP still
comes from the schematic, overriding a library `dnp`, as in KiCad's own Update
PCB from Schematic.

The post-apply readback also checks each footprint's instance attributes and 3D
model files against what was sent. The attributes are the mounting style,
`board_only`, `exclude_from_pos_files`, `exclude_from_bom`,
`allow_missing_courtyard`, `allow_soldermask_bridges` and `dnp` (DNP as finally
sent, after the schematic's override). A difference is reported in `diagnostics`
as `board_readback_differs`, the same way a changed drawing count is reported.

`update_footprints_from_library` uses the same readers, so it now accepts a 3D
model hidden with KiCad 10's `(hide yes)`. 16 models in KiCad 10.0.5's own
library are written that way, and the refresh used to refuse those footprints.
Both tools now refuse a model whose `(opacity …)` is present but not a number,
where it used to be read as fully opaque. An absent opacity still defaults to
fully opaque.

Library properties (Datasheet, Description and custom fields) and each field's
layer and visibility are not part of this change.

### grid-snapped coordinates are written as KiCad writes them (patch release)

A point snapped to the 1.27 mm grid is now rounded to the six decimals KiCad
writes. `bulk_move_schematic_components` used to write a symbol at
132 × 1.27 as `(at … 167.64000000000001 …)` and report the same value as
`placements[].new_y`. It now writes and reports `167.64`, and `add_wire`'s
`added_wire` echo is rounded the same way. The values differ by less than
1e-12 mm; nothing else in the request or response changes.

### `open_schematic_viewer` reports a viewer that exits during startup (patch release)

`open_schematic_viewer` used to return `launched: true` as soon as the viewer
process spawned, even when it crashed straight away, for example on Linux with
no `DISPLAY` or `WAYLAND_DISPLAY`. It now watches the viewer for one second. If
the viewer exits in that time, the call is an error whose message gives the exit
status and the last 20 lines of the viewer's stderr, each cut to 500
characters. A viewer that is still running after that second gets the same
successful response as before. Every successful call now takes about one second
longer, and on the stdio transport no other request is answered during it.

The viewer no longer inherits the server's stdin and stdout, which carry the
stdio transport's JSON-RPC stream. Its stderr is read by the server and written
to the server log as `schematic_viewer` warnings, so that output now stops when
the server exits.

### `get_board_extents` reads the live board and measures every item (minor release)

`get_board_extents` used to ask KiCad for the box of an empty item list.
KiCad 10.0.5 answers that with no boxes on every board, so the IPC branch never
answered. The tool then discarded the failure and answered from the saved file,
using only top-level `gr_line` endpoints and footprint anchor points.

It now lists each class of board item and has KiCad measure every one in
`BBM_ITEM_ONLY` mode, which leaves footprint text out. It reads through the same
board-source contract as `get_layer_list`:

- **New argument:** an optional `board_source` (`auto`, `live`, `saved`). The
  default, `auto`, answers from KiCad when it holds the board.
- **When KiCad holds the board but cannot complete the read,** the call is
  refused rather than answered from a file that may be older than the editor.
- **The saved file is measured the way KiCad measures a live board:** pads,
  graphics with stroke width, tracks and arcs with width, vias and zone outlines.
  It agrees with KiCad item by item on its demo boards.
- **What the file cannot be measured for, it names:** board text, dimensions,
  text boxes, targets and the like are counted in `unmeasured_item_counts`.

Response changes:

- **New fields:**
  - `item_count`;
  - `measured_item_counts` and `unmeasured_item_counts`, objects keyed by item class;
  - `skipped_item_count` (unreadable items in the saved file);
  - `shared_kiid_count` (items KiCad listed under a KIID it had already listed);
  - `sources` (`{"bounds": "ipc"}` or `{"bounds": "saved_board"}`);
  - `source_evidence`.
- **`source`** still reads `ipc` or `file`.
- **A board with no items** now returns `null` for `x_min`, `y_min`, `x_max`,
  `y_max`, `width` and `height`, with `item_count: 0`. It used to return a zero
  box with `source: "empty"`.
- **Values change:** a saved-file answer now includes pads, tracks, vias, zones
  and stroke widths, so it is usually larger than before; a live answer is
  KiCad's own measurement.

`update_pcb_from_schematic` measures the live board the same way, and stages new
footprints 5 mm to the right of it. It used to stage them beside the page origin
(0, 0), because it read KiCad's empty answer as an empty board. Staged positions,
and therefore `plan_revision`, differ from plans computed before this change.
Apply already requires a fresh dry run.

`update_pcb_from_schematic` stages the footprints it adds beside the same live
measurement, and now says what that measurement covered. Its dry-run and apply
responses gain `staging`:

- `basis` is one of:
  - `complete_geometry`: every class was listed and measured;
  - `partial_geometry`: staged beside what KiCad measured, without the classes
    listed below (on KiCad 10.0.5, every board's tables and generators);
  - `empty_board`: every class was listed and none held an item;
  - `no_measured_geometry`: nothing was measured, but some classes could not
    be listed, so the board is not known to be empty. Staging starts at the
    origin.
- `unavailable_item_classes` uses the same shape as `get_board_extents`.

`staging` is `null` when the sync was refused before it read the board. It
never refuses a sync: staging is a starting position.

### `check_freerouting` reports where it searched (minor release)

The `jar_path` argument of `check_freerouting` and `route_specctra_dsn` was
described as "uses config default", but no Freerouting setting exists. Both
descriptions now list where discovery looks, in order: the directories named
by `KICAD10_3RD_PARTY`, `KICAD9_3RD_PARTY` and `KICAD8_3RD_PARTY`; the KiCad
10.0, 9.0 and 8.0 plugin folders `$HOME/Documents/KiCad/<version>/3rdparty/plugins`,
`$HOME/.local/share/kicad/<version>/3rdparty/plugins` and, on Windows,
`$USERPROFILE/Documents/KiCad/<version>/3rdparty/plugins`; `freerouting.jar` in
the server's working directory; `/usr/local/lib/freerouting` and
`/opt/freerouting`; then every directory on `PATH`. The search and both
descriptions are built from the same table of places, and the search itself is
unchanged.

When nothing is found, `check_freerouting` adds `searched_locations`: one
entry per location visited, with `kind`, `location_path`, `max_depth` and
`exists`, read from the server's own environment. `location_path` is always
absolute: a relative value from the environment is reported against the
server's working directory, where the search reads it. A location reached twice, such as the
`Documents` plugin folders when `HOME` and `USERPROFILE` are the same
directory, is searched once. When `jar_path` is passed and is not a file, it
reports `checked_path` and says so instead of giving download advice.
`route_specctra_dsn` now refuses such a `jar_path` with `file_not_found` naming
the path, where it used to answer "install Freerouting or pass jar_path".

### `suggest_jlcpcb_alternatives` matches KiCad footprints and ranks by library type (minor release)

`suggest_jlcpcb_alternatives` used the last `_` segment of the footprint ID as
the package, so every standard KiCad footprint (`C_0402_1005Metric` becomes
`1005Metric`) matched nothing and returned `[]`. It now maps the footprint to
the package names LCSC uses: two-terminal chip parts to their imperial size
(`0402`), named discrete packages through a measured alias table (`SOT-23`,
`SOT-223`, `SOD-123`, `SMA` and others), and SOIC, SOP, TSSOP, MSOP, SSOP,
quad flat and leadless ICs by pin count and body size. Packages are compared
exactly, so `0402` no longer also matches `0402x4` arrays. A value without a
library prefix is still taken as LCSC's own package name, so `footprint: "0402"`
keeps working. A library footprint with no known LCSC package is refused with
`invalid_argument` on `footprint`, where it used to return an empty list.

The value now matches as a whole value in the description or the
manufacturer part number: no digit or `.` may come directly before or after
it. `10k` used to match `110kΩ` and `510kΩ`, and `20pF` matched `220pF`. Unit
spellings are not converted; `100nF` does not find `0.1uF`. An empty value is
refused.

Results used to be ordered by price alone. Parts with fewer than `min_stock_count`
units in stock (new, default 100) are now excluded. The rest are ranked Basic,
then Preferred, then Extended when `prefer_basic` (new, default true) is on,
then known price before unknown, price ascending, stock descending and LCSC
number. A stored price of 0 is treated as unknown
([#63](https://github.com/Copperpour/Copperpour/issues/63)): it sorts after every
known price, and `max_price_usd` excludes it. The response adds
`package_match` (the rule and the LCSC names searched), `value_match`,
`ranking` (the criteria and the effective settings), `count`, `matched_count`
and `exclusions`, which counts the parts the stock floor and the price limit
removed.
