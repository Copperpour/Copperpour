---
name: kicad-pcb
description: |
  Workflow skill for KiCAD PCB layout and routing via MCP tools. Triggers on: "layout the board",
  "route traces", "PCB", "place footprints", "copper pour", "board outline", "differential pair",
  "board setup", "track width", "via", "zone", "design rules", "stackup", "silkscreen".
argument-hint: "[layout task]"
---

# KiCAD PCB Layout Workflow

This skill guides Claude to perform PCB layout using Copperpour MCP tools.
ALL modifications go through MCP tools — never edit .kicad_pcb files directly.

---

## Prerequisites

Most PCB layout operations require KiCAD to be running with the board file open. The IPC
connection communicates with the running KiCAD instance in real-time.

Before starting live PCB work when the requested `.kicad_pcb` is not yet open (or when
IPC reports no PCB editor or a different open board), load `editor_navigation` and call
`open_board(board, display?, timeout_seconds?)` with the absolute `.kicad_pcb` path
instead of asking the user to open KiCAD manually. `open_board` reuses an existing IPC
endpoint already holding that exact board without launching a duplicate window, or starts
KiCAD's PCB editor (`pcbnew`) and binds subsequent PCB calls to the endpoint reporting
that board.

Some board-construction and component tools have guarded closed-board paths. IPC-first
tools fall back to the file only when the transport is unreachable and the target board
has not been observed live during this server session. These paths use revision-aware
atomic writes: placement preserves pads, graphics, attributes, and models; moves
preserve the existing angle; rotations update the footprint and its child angles; the
closed-board flip fallback mirrors supported geometry, swaps front/back layers and
mirrors inner copper through the board's stack (In2.Cu ↔ In5.Cu on 8 layers),
refusing any 3D model whose offset/rotation it cannot transform, a per-layer padstack,
and an inner layer the board lacks (**plan_blocked**). On KiCad 10.0.6+,
`flip_component` prefers KiCad's own native FlipItems IPC command instead, which
handles that 3D-model transform correctly — the file fallback only applies when no
live KiCad holds the board. A reachable KiCad that predates 10.0.6 returns
the structured error **unsupported_capability**; every reachable rejection stays closed instead of racing
the editor with a file edit.

`unsafe_file_fallback` is a stop condition. It means Copperpour reached this board live
earlier in the current server session but IPC is now unreachable, so the saved file may
be older than lost editor state. Pause mutation work, tell the user that Copperpour left
the file unchanged, and ask them to reopen/recover, reconcile, and save the board in
KiCad. A read-only tool taking `board_source` can return the same kind, where nothing
was going to be written: reporting the saved file as current would be the unsafe act.
There, `board_source: "saved"` inspects that snapshot deliberately and says what it
excludes — offer it instead of retrying the default. Continue through live IPC afterward. Preserve the guard: do not retry-loop,
restart Copperpour automatically, or edit `.kicad_pcb` directly. If the user confirms a
clean close and an authoritative saved file, they may restart Copperpour to deliberately
begin a new closed-board session.

If connection fails or the requested board is not open:
- Call `open_board` (from `editor_navigation`) with the target `.kicad_pcb` path first so Copperpour opens the PCB editor and binds its IPC endpoint.
- If `open_board` returns `requested_open: false` or an error (for example, no display available, IPC API disabled, or a conflicting Project Manager socket), follow its returned note and `recovery.next_steps`, and ask the user to open the exact `.kicad_pcb` in KiCAD's PCB editor with KiCAD's IPC API enabled (Preferences → Plugins → Enable KiCad API).

---

## Toolset Loading

Before any PCB work, load the required toolsets:

```
load_toolset('pcb_board')        # board outline, layers, setup, stackup
load_toolset('pcb_components')   # place, refresh, move, rotate, align footprints
load_toolset('pcb_routing')      # traces, vias, differential pairs
load_toolset('pcb_copper')       # apply_copper: a planned batch of tracks, arcs and vias; teardrops
load_toolset('pcb_zones')        # add_zone, list_zones, refill_zones, stitching plans
load_toolset('sch_export')       # update PCB from the saved schematic hierarchy
```

Component/net queries (`pcb_components`: find_component, get_component_list; `pcb_board`: get_board_info), and bulk placement (`pcb_components`: place_component_array, align_components, duplicate_component) are already covered by the toolsets loaded above.

Load additional toolsets as needed:

```
load_toolset('config')           # design rule storage: add_design_rule, list_design_rules
load_toolset('editor_navigation') # open_board, check_kicad_ui
load_toolset('pcb_rules')        # design rules, custom rules, predefined sizes, netclasses
load_toolset('autorouting')      # export_specctra_dsn, route_specctra_dsn, SES import, plan_routed_board_import
load_toolset('verification')     # run_drc, check_clearance (explicit anchor/courtyard mode)
```

If your tool list has `load_toolset`, call `get_active_toolsets()` first to see
what is already loaded. Otherwise skip loading and call tools by name; only if a
tool is missing, use `find_tools` and `call_tool`, and ask the user to have the
operator add any unavailable write tool to `startup_tools`.

### References by decision

- Read [`references/layer-reference.md`](references/layer-reference.md) when
  selecting a copper, fabrication, user, or mechanical layer or deciding which
  side owns an item.
- Read [`references/trace-width-table.md`](references/trace-width-table.md) when
  sizing a current-carrying trace, via, or controlled-impedance route. It defines
  the required calculation inputs and acceptance record; it is not a lookup table.
- Read [`references/design-rules.md`](references/design-rules.md) when creating
  netclasses, configuring project constraints, or adjudicating DRC results.

---

## Layout Order

Follow this sequence for a clean PCB workflow:

1. **Board outline** — `set_board_size` or draw Edge.Cuts geometry. `set_board_size`
   replaces every Edge.Cuts line segment, line-drawn cut-outs included, and refuses
   when Edge.Cuts holds other shapes.
   `add_board_outline` appends, so clear the old outline with
   `delete_graphics(layer='Edge.Cuts')` first — a second call without it leaves two
   overlapping outlines and a DRC failure. An outline of lines
   and arcs, cut-outs included, is `replace_board_outline`: a dry run, then
   `dry_run: false` with the revision it returned as `expected_plan_revision`; it
   deletes the old Edge.Cuts shapes itself. Take its dimensions from a drawing or the
   user, never from memory.
2. **Update from schematic** — call `update_pcb_from_schematic` first with
   `dry_run: true`. Review `status`, `coverage`, `diagnostics`, `skipped_footprints`,
   and staged positions. Apply only with `dry_run: false` and the exact returned
   `expected_plan_revision` value. The saved schematic hierarchy must be closed in the
   schematic editor, and the target board must be open in KiCad. A conflict is
   non-mutating; resolve it and rerun the dry run. A part the sync cannot build is
   skipped, and every other part is still synced: a `ready` plan lists those parts
   under `skipped_footprints` (counted in `coverage.skipped_footprint`), and so does
   the apply. Tell the user which parts were skipped and why, before applying and
   after. A skipped part stays as it is on the board until its cause is fixed and the
   sync runs again: when its footprint cannot be placed (for example a custom pad
   with `(clearance convexhull)`, which KiCad's pad message cannot carry), assign
   the part another footprint or fix the pad; when the schematic connects
   a pad the footprint does not have, fix the symbol or the footprint choice. A
   footprint whose symbol left the schematic stays on the board and is listed under
   `footprints_without_symbols` (`reason: "symbol_removed"`), and so does the footprint
   of a symbol marked Exclude from board (`reason: "excluded_from_board"`). To delete
   those, as KiCad's **Delete footprints with
   no symbols** does, ask the user first, then run the dry run and the apply with
   `delete_footprints_without_symbols: true`: each one is a `delete` change in the
   plan, a board-only footprint (a logo, a mounting hole) is never deleted, and a
   locked one is kept with a note. A
   successful apply is one KiCad undo entry, so Ctrl-Z reverses the whole update.
3. **Refresh changed libraries** — when a linked footprint library changed, use
   `update_footprints_from_library`, the MCP equivalent of KiCad **Tools → Update
   Footprints from Library**. This is distinct from `update_pcb_from_schematic`:
   it refreshes supported library-owned pads, net-tie pad groups, graphics,
   attributes, metadata, and 3D models without changing references, placement,
   side, rotation, KIID, symbol metadata, instance overrides (unless
   `reset_clearance_overrides` is set), or pad nets. Always call it first with
   `dry_run: true`; apply only with `dry_run: false` and the exact returned
   `expected_plan_revision`. The requested board must be open in live KiCad, and
   one apply is one undo entry. A footprint it cannot build (library entry
   missing or unreadable, content KiCad's API cannot carry, or an owned group) is
   skipped and listed in `skipped_footprints`, and the rest is refreshed: tell the
   user which were left out. Stale or conflicting content returns a non-mutating
   conflict instead of silently dropping it.
4. **Place components** — position all footprints
5. **Route traces** — connect all nets
6. **Copper pour** — add ground/power zones last
7. **DRC** — run design rule check
8. **Save** — `save_project`

Do NOT add copper pours before routing is complete — they interfere with interactive routing.

---

## Placement

### Strategy

- Group components by functional block (power, digital, analog, connectors)
- Place ICs first, then their associated passives
- Decoupling caps: within 2mm of their IC power pins, on same layer
- Cable/EMI filter caps: on the connector's own pins, and judged against that
  connector rather than the nearest IC
- Connectors: at board edges, accessible for cables
- High-frequency components: minimize trace lengths between them
- Thermal considerations: power components away from sensitive analog

### Placement Tools

| Tool                      | Use Case                                    |
|---------------------------|---------------------------------------------|
| `place_component`         | Position one footprint via IPC or safe file fallback |
| `update_footprints_from_library` | Refresh placed definitions from linked libraries |
| `move_component`          | Relocate a footprint via IPC or safe file fallback |
| `rotate_component`        | Rotate a footprint via IPC or safe file fallback |
| `flip_component`          | Set F.Cu/B.Cu via native IPC (KiCad 10.0.6+) or safe file fallback |
| `set_placed_footprint_models` | Inspect or edit exact indexed 3D-model entries on a live placed footprint |
| `align_components`        | Align multiple components (top/bottom/left/right/center) |
| `place_component_array`   | Grid placement for repeated elements        |

### Bounded AI-directed placement loop

Load `load_toolset('sch_analysis')`, `load_toolset('placement')`, and
`load_toolset('verification')`. Complete placement through this ordered loop; a
proposed coordinate or a successful tool call is not evidence that the requested
board now has the intended placement:

1. **Recover intent and name the scope.** Read the schematic, connectivity, and
   current board. Identify the functional reason for each move and list the exact
   footprint references that may move. Do not infer a capacitor-to-IC relationship
   from GND alone; use **score_placement.decoupling_associations** as supporting
   evidence and treat **unproven_decoupling_caps** as unresolved intent.
2. **Build the held set.** Include every caller-identified intentional
   placement. A diagnostic `auto_place_from_schematic` dry-run reports saved-board
   lock records in its **held** list; accept those only when that saved file is
   known current. `get_component_list` does not expose lock state, so if neither
   current saved evidence nor the caller establishes the KiCad-locked references,
   report `BLOCKED` and ask the caller to confirm them. Never send a held
   reference to `move_component` or `rotate_component`.
3. **Plan a small explicit batch.** Prefer one functional group and the fewest
   references needed to test the improvement. `auto_place_from_schematic` is a
   deprecated diagnostic planner only: its plan is always blocked from apply.
   `refine_placement_force_directed` is also deprecated; do not weaken its gates
   or apply a score tie. Make a justified score-neutral change with explicit
   moves instead.
4. **Apply only the named moves.** Use `move_component` and
   `rotate_component`; do not turn a diagnostic whole-board plan into an
   autonomous bulk mutation.
5. **Read back the exact requested live board.** After every batch, call
   `get_component_list` for that board and verify each requested reference's
   observed position, rotation, and layer. Call `get_board_info` and require
   `source: "ipc"` (and `source_evidence.board_state: "ipc"`) before treating
   this as live-board proof; `score_placement`, `get_placement_overview`,
   `check_clearance`, `get_component_pads`, and `get_pad_position` share the
   same `board_source` (`"auto"` | `"live"` | `"saved"`) selector and
   `sources`/`source_evidence` provenance contract. A saved-file or CLI
   observation may support a separate check, but report it as saved/CLI evidence
   and do not present it as live IPC readback.
6. **Validate the observed result.** Re-run `score_placement` and KiCad DRC.
   Check the score's hard failures, outline status, deductions, associations,
   and evidence source—not only its numeric score. Continue with another small
   batch only when the observed result justifies it.
7. **Finish with evidence or `BLOCKED`.** Report the exact moved and held
   references, observed live positions, source for each check, score/DRC result,
   and remaining findings. Report `BLOCKED` when live source authority,
   functional intent, containment, or another required fact cannot be proved;
   never fill an evidence gap with a guessed coordinate or a request value.

Completion requires live readback of every applied move plus placement and DRC
results from the resulting board. A diagnostic plan, a saved-file snapshot, or
an unproved outline is not completion evidence.

### Placement diagnostics and planners

- `score_placement` reports a 0-100 score with named deductions. Hard failures
  (courtyard overlaps, parts outside a proven outline) decide the verdict
  regardless of the number, and a board with no outline can never pass.
  Automatic decoupling checks require a shared non-ground net with at most
  eight references. If you know which supply pin a capacitor serves, pass
  `decoupling_associations` to measure pad-to-pad distance even on a larger
  rail. The result names the pin for each scored explicit pair. Treat
  **unproven_decoupling_caps** as unresolved. `interface_filter_caps` lists caps
  within their family limit of a connector carrying every one of their nets;
  do not drag those cable-filtering parts toward an IC.
- Outside-outline and connector-edge evidence applies only to a provably
  axis-aligned rectangular outline (`outline_shape: "rectangular"`). Treat
  `outline_unproven` like `outline_missing`, not like `pass`; validate a
  non-rectangular board's real fit with KiCad DRC and report `BLOCKED` for the
  unavailable containment proof.
- `unscored` means no footprint was scored (`footprints_scored: 0`), so nothing
  was checked. It is never a pass; read `footprints_skipped` for why.
- `auto_place_from_schematic` returns a deterministic net-clustered starting
  plan for diagnosis. It never writes: `dry_run: false` returns structured
  **plan_blocked**.
- `refine_placement_force_directed` is deprecated. Its global-net spring model
  can pull a part toward every footprint sharing a board-wide rail. Dry-run may
  explain its plan, but blocked, non-improving, and score-tied plans do not
  apply; use bounded explicit moves instead.
- `place_decoupling_caps` plans a row beside an IC from exact caller-given
  `capacitor_references` (never net-inferred). It refuses an out-of-bounds,
  non-improving, or containment-unproven plan.
- `plan_bga_fanout` detects pitch from the pad grid; apply executes as one
  KiCad undo commit over live IPC.

### Placement Tips

- Use mm coordinates (KiCAD default for PCB)
- Standard grid: 0.5mm for placement, 0.25mm for fine adjustment
- Check component courtyard overlaps after placement
- Reference designator text: F.SilkS layer, 1mm height default

---

## Routing

Before choosing trace approach points, call `get_component_pads` for the
participating footprints. Use its returned board-space position, effective
rotation, shape, size, drill, and per-copper-layer geometry; do not estimate
copper extent from package family or a different pad in the footprint. A null
geometry field is unavailable evidence, not a zero-size pad.

### Routing Tools

| Tool                      | Use Case                                    |
|---------------------------|---------------------------------------------|
| `route_pad_to_pad`        | Direct connection, auto L-bend routing      |
| `route_trace`             | Manual segment-by-segment routing           |
| `route_differential_pair` | Matched-length USB/LVDS/Ethernet pairs      |
| `add_via`                 | Layer transition                            |
| `apply_copper` (`pcb_copper`) | Planned batch of tracks, arcs and vias, one undo |
| `plan_routed_board_import` (`autorouting`) | Grade the new copper of a `.kicad_pcb` routed elsewhere; apply the revision it returns with `apply_copper` (`expected_plan_revision`, `dry_run: false`, no `tracks`, `arcs`, `vias` or `remove`) |
| `set_teardrop_settings` (`pcb_copper`) | Native pad and via teardrops, one undo |
| `create_netclass`         | Define width/clearance rules for net groups |

### route_pad_to_pad

The primary routing tool. Looks up both pad positions on the board and lays an
L-shaped trace between them.

```
route_pad_to_pad(board, net_name, ref1, pad1, ref2, pad2, layer?, width?)
```

- Emits one segment when the pads already share an X or Y, two otherwise
- Both pads must be on `net_name`; a pad on another net or with no net is
  refused with `plan_blocked` before anything is written
- Tests the track against the board's copper first: if the L drawn horizontal
  first would touch a pad, via, track or arc of another net, or a pad with no
  net, it draws the L vertical first; if both would, it writes nothing and
  refuses with `plan_blocked`, naming each conflict of the L drawn horizontal
  first. `path` says which was drawn. Only contact is checked: `run_drc`
  checks clearance after a save
- Specify the width in mm from the accepted project netclass or sizing record.
- Routes entirely on `layer` (default `F.Cu`) — it does not add a via. To
  change layer mid-route, place the via yourself with `add_via` and route each
  side separately

### route_trace

One straight segment between two explicit points, for when you want to control
the path yourself.

```
route_trace(board, net_name, layer, x1, y1, x2, y2, width?)
```

- Use when auto-routing creates suboptimal paths
- There is no waypoint list: call it once per segment to build a polyline
- Coordinates are board-space mm

### apply_copper

In the `pcb_copper` toolset. A planned batch of straight tracks, arc tracks and through
vias, created, and old ones removed, in one KiCad commit.

```
apply_copper(board, tracks?: [{start, end, width, layer, net}], arcs?: [{start, mid, end, width, layer, net}], vias?: [{position, drill, size, net}], remove?: [uuid | {net, layer, start, end} | {net, position}], file?, limit?, dry_run?, expected_plan_revision?, allow_copper_conflicts?, drc?, skip_creepage?)
```

- Dry run first (the default), then apply with `dry_run: false` and the revision
  it returned as `expected_plan_revision`. The apply can omit `tracks`, `arcs`,
  `vias`, `remove` and `file`: the server keeps its last 8 dry-run plans. If it does not
  hold the plan, the apply is refused before anything is sent to KiCad; send the arrays,
  or `file`, again, or for a plan of `plan_routed_board_import` run that tool again
- A large plan can go in a JSON file: `file` names one object with `tracks`, `arcs`,
  `vias` and `remove`, in the board's directory or below, at most 8 MiB, and none of
  those beside it. The apply reads it again: a fault in a file it names is refused as
  in a dry run, and any other change since the dry run is `stale_target`
- The dry run and the apply count every item and list at most `limit` (default 50) of
  each of `tracks`, `arcs`, `vias` and `removed`; the plan and the commit take them all
- `remove` takes unlocked tracks, arcs and vias off, in the same commit as the new
  copper, which may lie where they lay. A plan may only remove. Name each by UUID, or
  by its place: `{net, layer, start, end}` for a track or arc (either end first),
  `{net, position}` for a via. A place must fit exactly one item within 0.001 mm; when
  several fit, the refusal lists their UUIDs to pass instead
- The dry run lists each item that would touch a pad, via, track or arc of another
  net, and the apply refuses those with `plan_blocked` unless
  `allow_copper_conflicts: true`. Only contact is checked: `drc: true` on the dry
  run checks the plan with KiCad's DRC on a copy of the board, and `drc.findings`
  lists each finding that names a planned item
- `drc.open_nets` lists the plan's nets, those of the items in `remove` included, that
  would still be missing connections. An empty list means they are finished only when
  `drc.open_nets_complete` is true
- `drc.nets_opened` lists the other nets that would miss more connections than the board
  does now, as when new copper cuts a pour, with both counts; it is whole only when
  `drc.nets_opened_complete` is true
- One undo step, and the board is not saved: `save_project` saves it
- One commit plus a read-back, not an atomic transaction: KiCad can store an item
  on the net of the copper it touches. Such a batch is removed again, what it removed
  is put back, and it is refused with `plan_blocked`, naming each item; on
  `mutation_outcome_uncertain`, inspect the listed UUIDs first. An item not put back
  as it was (KiCad before 10.0.7 loses a track's solder mask and a via's free flag
  and teardrops) comes back by undoing this call's steps in KiCad
- Copper already on the board is not skipped, so applying a plan twice adds it twice

### get_teardrop_settings / set_teardrop_settings

In the `pcb_copper` toolset. KiCad's own pad and via teardrops on the board open in KiCad 10.0.7 or newer.

```
get_teardrop_settings(board, references?, nets?, kinds?, limit?)
set_teardrop_settings(board, targets: {pads?: [{reference, pad_number} | {uuid}], vias?, references?, nets?, all_pads?, all_vias?}, settings: {enabled?, curved_edges?, allow_multiple_track_segments?, prefer_zone_connection?, max_length_mm?, max_width_mm?, best_length_ratio?, best_width_ratio?, max_track_width_ratio?}, refill_zones?, dry_run?)
```

- Read first: `get_teardrop_settings` gives each pad's `uuid`. A pad number can match several pads, so use `{uuid}` to change exactly one
- `targets` entries add up (a union): `references` selects those footprints' pads, `nets` selects pads and vias. A selector that matches nothing refuses the whole call
- Settings left out keep their value; the two length limits take `null` for no limit
- KiCad builds the edited items' teardrops in the same undo step. Use `refill_zones: true` only to request a board-wide refill. The copper read after the request does not prove the queued refill finished
- The board is not saved: `save_project` saves it
- `unsupported_capability` means KiCad is older than 10.0.7: change teardrops in KiCad itself. `plan_blocked` names a legacy-teardrop board or a footprint that owns groups; nothing was written
- `stale_target` means the board changed since it was read (a target moved, vanished or got other settings); nothing was written, so read again and retry
- An error saying KiCad refused the settings and nothing was written means a fresh read proved the board unchanged; it is safe to correct and retry
- `verified_changes` lists every field the read-back differs from before in; all are teardrop fields
- On `mutation_outcome_uncertain`, read the board with `get_teardrop_settings` before anything else

### route_differential_pair

For differential signals (USB, HDMI, Ethernet, LVDS).

```
route_differential_pair(board, net_pos, net_neg, x1, y1, x2, y2, gap?, layer?, width?)
```

- Lays two straight traces parallel to the given line, offset `(gap + width)/2`
  either side, so spacing is constant along the segment
- Not a length-matching router: it adds no serpentine tuning, and equal length
  only follows from the two traces being parallel segments. Skew introduced
  before or after this call is yours to correct
- Common pairs: USB_D+/USB_D-, LVDS_P/LVDS_N

### Netclasses

Define routing rules for groups of nets:

```
create_netclass(board, name, trace_width?, clearance?, via_drill?, via_diameter?, diff_pair_width?, diff_pair_gap?, diff_pair_via_gap?)
```

The class is written to the project's `.kicad_pro` file, which is where KiCad
has kept netclasses since v7 — the board file is not modified.

Before creating or updating a class, read `get_netclasses` and the applicable
design-rule/trace-sizing references. Derive width, clearance, gap, drill, and
diameter from the selected fabrication contract, stackup, and electrical
calculation. Read the classes back after the write and confirm every special net
resolves through the intended class. Missing inputs make the rule `INCOMPLETE`.

### Pre-defined sizes

Netclass width is the default. The Track/Via dropdowns are a separate palette
in the sibling `.kicad_pro`. Fill them with `set_predefined_sizes` so `W` /
`Shift+W` can step through extra widths without changing netclasses:

The values below show call syntax only; they are not engineering recommendations.
Replace every value with one from the accepted project sizing record, derived
from the current fabrication contract, stackup, and electrical requirements. If
that evidence is unavailable, report the sizing task as `INCOMPLETE` instead of
reusing these illustrative values.

```
set_predefined_sizes(board, track_widths=[0.2, 0.5, 0.8],
    via_dimensions=[{diameter:0.6, drill:0.3}, {diameter:0.8, drill:0.4}])
```

A leading 0 mm / 0,0 via is always kept as “use netclass values”. These sizes
are not DRC limits. KiCad reads the list on next project open.

---

## Copper Pour

Zone tools live in the `pcb_zones` toolset.

### add_zone

Creates a copper pour area (polygon fill).

```
add_zone(board, net_name, layer, points, clearance?, min_width?,
         name?, priority?, pad_connection?, thermal_gap?,
         thermal_spoke_width?, island_removal?, min_island_area_mm2?)
```

- Almost always GND net on both F.Cu and B.Cu
- `points` is the outline polygon; define it slightly inside the board edge
  (0.5mm inset)
- `priority` defaults to 0; the higher priority wins where two pours overlap
- `pad_connection` is `solid` | `thermal` | `thermal_pth` | `none`, defaulting
  to `thermal` as KiCad does
- `island_removal` is `always` | `never` | `area`, defaulting to `always`;
  `list_zones` gives each copper zone's settings under these names
- With KiCad running on this board the zone is created over IPC and refilled
  for you, so it appears at once and is in KiCad's undo stack. If KiCad is
  busy when asked to refill, the zone is still created: the result has
  `zones_refilled: false` and a `warning`. Run `refill_zones` once KiCad is
  free; do not add the zone again. Without a live
  KiCad it goes into the file instead, and the result says so (`source: file`)
  and carries a `warning` describing the process-local evidence and cold-start
  limitation. A board observed live earlier in this server session fails with
  `unsafe_file_fallback` instead of writing the file.

### add_rule_area

Creates a KiCad rule area (keep-out zone) on one or more enabled copper layers of a live board open in KiCad (in the `pcb_rule_areas` toolset).

```
add_rule_area(board, layers, points? | rect?, name?,
              keepout_tracks?, keepout_vias?, keepout_pads?,
              keepout_copper_pours?, keepout_footprints?)
```

- `layers` takes enabled copper layer names (`["F.Cu", "B.Cu"]`) or `["*.Cu"]` for all enabled copper layers on the board. Disabled or non-copper layers are refused before writing.
- Pass either `points` (`[{x, y}, ...]`) or `rect` (`{x1, y1, x2, y2}`), never both.
- Defaults match KiCad: `keepout_tracks`, `keepout_vias`, and `keepout_pads` default to `true`; `keepout_copper_pours` and `keepout_footprints` default to `false` (for an antenna keepout, set `keepout_copper_pours: true`).
- Live only: requires the board open in KiCad's PCB Editor; refills copper zones afterward and verifies readback.
- **Freerouting profile:** `export_specctra_dsn` supports netless tracks/vias keep-outs on copper layers, with straight edges and whole-micrometre vertices (for example, `113.001` mm is supported; `113.0006` mm is refused). Pour/pad/footprint-only areas (tracks and vias allowed) are recorded in the manifest as `fill_only` and listed in `rule_areas_not_exported`, but not written to the DSN: refill and DRC enforce them after apply. Enabled placement, cutouts, arc edges and footprint-contained zones remain unsupported. The export validates this profile before either the Rust or native writer runs.

### refill_zones

**Must call `refill_zones` after any change that affects copper pour:**
- After adding/moving components
- After routing new traces
- After modifying zone outlines
- After changing design rules

Zones do not auto-update — stale fills cause DRC errors.

### Zone Tips

- GND pour on both layers is standard practice
- Leave spoke thermal reliefs for through-hole pads (easier soldering)
- Use keepout zones to prevent copper in sensitive areas
- Zone clearance typically 0.3-0.5mm from traces

---

## Layer Reference

| Layer    | Name     | Purpose                              |
|----------|----------|--------------------------------------|
| F.Cu     | Front Copper   | Top copper traces and pads     |
| B.Cu     | Back Copper    | Bottom copper traces and pads  |
| F.SilkS  | Front Silk     | Top silkscreen (text, outlines)|
| B.SilkS  | Back Silk      | Bottom silkscreen              |
| F.Mask   | Front Mask     | Top solder mask openings       |
| B.Mask   | Back Mask      | Bottom solder mask openings    |
| Edge.Cuts| Board Outline  | Physical board boundary        |
| F.Fab    | Front Fab      | Top fabrication drawing        |
| B.Fab    | Back Fab       | Bottom fabrication drawing     |
| F.CrtYd  | Front Courtyard| Top component clearance area   |
| B.CrtYd  | Back Courtyard | Bottom component clearance area|
| In1.Cu   | Inner 1        | Internal copper layer 1        |
| In2.Cu   | Inner 2        | Internal copper layer 2        |

### Layer Usage Guidelines

- Route signals on F.Cu and B.Cu (2-layer) or add inner layers for complex boards
- For multilayer boards: `expand_copper_layers` on the open board, save, close the board
  in KiCad, `set_board_stackup`, reopen, add planes and keep-outs, route, `refill_zones`,
  save, and `run_drc`. See [Multilayer Boards](https://github.com/Copperpour/Copperpour/blob/main/docs/KICAD_INTEGRATION.md#multilayer-boards)
  for details and unsupported cases.
- Board outline MUST be on Edge.Cuts (closed polygon or rectangle)
- Silkscreen for reference designators and polarity marks
- Courtyard defines minimum spacing between components
- Use F.Fab/B.Fab for assembly drawings and component outlines

---

## Design Rule Check

After completing layout:

```
run_drc()
```

Common DRC errors and fixes:
- **Clearance violation**: move trace or component further apart
- **Unconnected net**: route missing connection
- **Track too close to edge**: move inward from board outline
- **Courtyard overlap**: increase spacing between components
- **Zone fill error**: run `refill_zones`

### Read `owner` before deciding on a board-edge violation

Every violation item carries `owner` and `ownership_status`. Read them before
choosing a fix — `"Circle of J1 on Edge.Cuts"` reads identically whether that
geometry is the board outline or a cutout the footprint carries itself.

- `owner.kind: "board"` — the item is the board's own geometry. Move the
  offending copper inward, or change the outline.
- `owner.kind: "footprint"` — the geometry belongs to that footprint
  (`owner.reference` names it), typically a connector's locking-peg cutout. It
  is still real fabrication geometry and the violation is still real, but the
  pad and the cutout move together, so **repositioning the component cannot fix
  it**. Review the footprint definition or the rule instead.
- `ownership_status` other than `"resolved"` (`"uuid_missing"`,
  `"not_found"`) — ownership is unknown, and `owner` is `null`. Do not assume
  the board owns it; check with `list_board_footprint_graphics` before advising
  a move.

---

## Rules

1. **Never edit .kicad_pcb directly** — all changes go through MCP tools
2. **Always verify placement after moves** — components may snap to unexpected positions
3. **Board outline first** — define the physical boundary before placing anything
4. **Refill zones after changes** — stale zone fills cause phantom DRC errors
5. **Check DRC before finishing** — run `run_drc()` and resolve all errors
6. **Use netclasses for consistency** — define track widths per net type, not per trace
7. **KiCAD normally must be running** — call `open_board` (in `editor_navigation`) before live
   PCB work when the requested board is not yet open; use guarded closed-board paths only
   when a tool explicitly offers them. Treat `unsafe_file_fallback` as a human recovery
   boundary; other PCB edits still require the live IPC connection.
8. **Save frequently** — call `save_project` after major operations
9. **Load toolsets first** — if your tool list has `load_toolset`, check
   `get_active_toolsets()` and load what you need
10. **Copper pour last** — add zones only after routing is substantially complete
