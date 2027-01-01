---
name: kicad-schematic
description: |
  Workflow skill for KiCAD schematic design via MCP tools. Triggers on: "design a circuit",
  "add a component", "wire up", "connect pins", "build schematic", "place resistor",
  "place cap", "place IC", "schematic", "add symbol", "net label", "power rail".
argument-hint: "[circuit description or task]"
---

# KiCAD Schematic Design Workflow

This skill guides Claude to design schematics using Copperpour MCP tools.
ALL modifications go through MCP tools — never edit .kicad_sch files directly.

---

## Toolset Loading

Before any schematic work, load the required toolsets:

```
load_toolset('sch_components')   # place, move, rotate, delete symbols
load_toolset('sch_wiring')       # wires, net labels, power symbols, connections
load_toolset('sch_analysis')     # connection validation, short and orphan checks
load_toolset('sch_readability')  # overlap, placement and page checks, field autoplacement
load_toolset('sch_export')       # direct ERC and rendered schematic evidence
load_toolset('project')          # open_schematic_viewer
```

Load additional toolsets as needed:

```
load_toolset('library')          # search_symbols, get_symbol_info, list_symbol_libraries
load_toolset('sch_batch')        # batch operations for 3+ items; free text items; graphic shapes
load_toolset('sch_tables')       # tables, such as a test-point table with cross-references
```

If your tool list has `load_toolset`, call `get_active_toolsets()` first to see
what is already loaded. Otherwise skip loading and call tools by name; only if a
tool is missing, use `find_tools` and `call_tool`, and ask the user to have the
operator add any unavailable write tool to `startup_tools`.

---

## Live Schematic Viewer

When beginning schematic creation or editing, start or reuse the live browser
viewer once a saved root `.kicad_sch` exists:

```
open_schematic_viewer(schematic, board?, open_browser?)
```

- Pass `open_browser: false` so Copperpour returns the viewer URL without
  automatically launching a browser, letting the user choose when to open it.
- For an **existing design**, call `open_schematic_viewer` before substantive edits.
  For a **new design**, call it as soon as the initial root schematic has been
  saved (for example immediately after `create_project` or the first saved root
  sheet).
- Always pass the **root schematic** path for hierarchical designs, never a
  child sheet. The server reuses the existing viewer session for the same
  canonical root and `board` (`reused: true`).
- The project's saved board is on the viewer's PCB tab. Pass `board` only for a board
  that is not beside the root schematic with its name.
- Present the actual `url` returned by the tool as a clickable
  `[Open schematic viewer](<url>)` link in an early progress update, and
  briefly explain that the viewer refreshes as changes are saved. Avoid
  repeating the link in every update.
- If the viewer cannot start, report that briefly and continue the schematic task —
  viewer failure does not block schematic work.
- Keep the authenticated URL within the user's conversation and never copy it into
  public issues, logs, or repository files.

---

## Component Placement

Read [`references/common-lib-ids.md`](references/common-lib-ids.md) when choosing
a common generic KiCad symbol. It is a quick-start index, not an allowlist;
search the active libraries when the required part is absent or package-specific.

### Workflow

1. Search the library first: use `search_symbols` to find the correct `lib_id`. No match
   does not prove a symbol does not exist: hidden libraries are left out
   (`list_symbol_libraries` shows `hidden`), and unreadable database libraries appear in
   `warnings`. SQLite database-library (`.kicad_dbl`) symbols can be looked up and placed
   (except with `add_power_symbol`).
2. Get pin info: use `get_symbol_info` to see pin names, numbers, and positions
   (its y points up; see [Pin positions](#pin-positions-library-and-sheet))
3. Place on the 1.27mm grid (KiCAD default schematic grid)
4. Verify placement with `list_schematic_components`

### Package-sensitive and custom parts

Before placing or wiring a custom symbol, a manufacturer-specific discrete,
or any package whose view can be mirrored, require the `kicad-library` skill's
**accepted physical pin map** for the exact MPN and package suffix. The map must
join each datasheet lead to the symbol pin and footprint pad, identify the
drawing view/direction, reconcile duplicate and mechanical pads, and include
query-back plus disposable rendered inspection. `get_symbol_info` proves the
library data that exists; it does not prove that data matches the package.

If the accepted physical pin map is missing, incomplete, based on a different
suffix, or ambiguous about top/bottom/mating view, stop before real schematic
placement. Do not infer physical numbering from a generic symbol name or from
the order pins appear on screen.

### Manufacturing & Sourcing Metadata

Manufacturing metadata maps placed symbols to real orderable parts for BOM generation and automated PCBA assembly.

- **Standard vs. Vendor-Specific Fields:**
  - **Universal metadata:** `MPN`, `Manufacturer`, `Datasheet`, and `Footprint` identify the physical part across any distributor (DigiKey, Mouser, LCSC) or fab house (JLCPCB, PCBWay, Aisler).
  - **Vendor catalog IDs:** Distributor-specific properties like `LCSC` allow 1-click cart matching and automated part matching for specific assemblers (e.g. JLCPCB).
- **When to attach metadata:**
  - **Targeted turnkey PCBA / JLCPCB:** When the user prompt requests a turnkey manufactured board, specifies an assembler (e.g. JLCPCB), or works in an existing schematic populated with catalog parts:
    - Attach universal fields (`MPN`, `Manufacturer`, `Footprint`, `Datasheet`).
    - Attach the assembler's catalog ID (e.g. `LCSC` for JLCPCB) so the BOM resolves automatically without manual part matching.
  - **Generic / Prototyping workflows:** When designing a general circuit, breadboard prototype, or when the fabricator is unspecified, keep generic passives (`Device:R`, `Device:C`, `Device:L`, `Device:D`) minimal with standard `Reference` and `Value` (plus `Footprint` when preparing for PCB layout). Do not inject vendor-specific IDs (`LCSC`) unprompted. When turnkey assembly intent is ambiguous, finish the generic placement cleanly and ask if the user wants JLCPCB/LCSC part numbers assigned.
- **How to attach metadata:**
  - *During placement:* Pass `fields` (e.g. `{"MPN": "...", "Manufacturer": "...", "LCSC": "..."}`), `footprint`, and `lcsc_id` in `add_schematic_component` or `batch_place_components`. `lcsc_id` fills `LCSC`, `MPN`, `Manufacturer`, and `Datasheet` from the local JLCPCB catalog in the same write. To set a datasheet on its own, use `edit_schematic_component` with `datasheet`.
  - *Post-placement enrichment:* Query catalog tools (`search_jlcpcb_parts`, `get_jlcpcb_part`), enrich datasheets (`enrich_datasheets`), or edit fields in bulk (`batch_edit_schematic_components` with `create_missing: true`).

### Common Library IDs

| Component       | lib_id                         |
|-----------------|--------------------------------|
| Resistor        | `Device:R`                     |
| Capacitor       | `Device:C`                     |
| Capacitor Polar | `Device:C_Polarized`           |
| Inductor        | `Device:L`                     |
| LED             | `Device:LED`                   |
| Diode           | `Device:D`                     |
| Zener           | `Device:D_Zener`               |
| NPN Transistor  | `Transistor_BJT:Q_NPN_BEC`     |
| PNP Transistor  | `Transistor_BJT:Q_PNP_BEC`     |
| N-MOSFET        | `Transistor_FET:Q_NMOS_GDS`    |
| P-MOSFET        | `Transistor_FET:Q_PMOS_GDS`    |
| 2-pin Connector | `Connector_Generic:Conn_01x02` |
| 4-pin Connector | `Connector_Generic:Conn_01x04` |
| Ground          | `power:GND`                    |
| +3.3V           | `power:+3V3`                   |
| +5V             | `power:+5V`                    |
| VCC             | `power:VCC`                    |
| VDD             | `power:VDD`                    |

### Rotation Conventions

`rotation` turns the symbol counter-clockwise on the sheet. Rotation 0 is however
the library drew the symbol, and the common two-pin parts differ:

| Symbol | 0 | 90 | 180 | 270 |
|--------|---|----|-----|-----|
| `Device:R`, `C`, `C_Polarized`, `L`, `Fuse`, `FerriteBead` | vertical, pin 1 top | horizontal, pin 1 left | vertical, pin 1 bottom | horizontal, pin 1 right |
| `Device:LED`, `D`, `D_Zener`, `D_Schottky` | horizontal, cathode left | vertical, anode top | horizontal, anode left | vertical, cathode top |

- A pull-up, divider or decoupling capacitor stands upright at 0. A series
  resistor in a left-to-right signal needs 90.
- An LED from a supply above to ground below needs 90. After a series resistor
  in a left-to-right signal it needs 180, so its anode faces the resistor.
- 180 is a half turn, not a flip. To reflect a symbol, use `mirror`.
- For any other symbol, read its pins with `get_symbol_info` before choosing.

Power symbols: at 0, GND points down and VCC/VDD/+3V3/+5V point up.

### Pin positions: library and sheet

`get_symbol_info` gives pin positions in the library's frame, where y points up.
On a sheet y points down, so at rotation 0 without `mirror` a pin lands at the
symbol's x plus the pin's x, and the symbol's y **minus** the pin's y. The GND pin
of `Regulator_Linear:AMS1117-3.3` has library y -7.62 and sits 7.62 mm below the
symbol on the sheet. Once a part is placed, use `get_schematic_pin_locations`: it
returns sheet coordinates with rotation and mirroring applied.

### Spacing Guidelines

- Between ICs: 30-50mm horizontal, 20-30mm vertical
- Between passive components: 10-15mm
- Between a decoupling cap and its IC: 5-10mm
- Leave room for wiring: minimum 5mm between component pins and other elements

---

## Wiring

Read [`references/wiring-patterns.md`](references/wiring-patterns.md) when
choosing between direct wires and labels or when building one of its common
subcircuits. Verify every named pin against the placed symbol before applying a
pattern.

### Connection Methods — Decision Table

| Scenario                                | Method                  | Why                                      |
|-----------------------------------------|-------------------------|------------------------------------------|
| Two pins physically close (<30mm)       | `connect_pins`          | Direct wire, auto-routed                 |
| Named signal (SDA, MOSI, EN, etc.)      | `connect_to_net`        | Stub wire + net label, cleaner           |
| Power rail (VCC, GND, +3V3)             | `add_power_symbol`      | Proper power symbol, global net          |
| Rail on several nearby pins            | `batch_add_power_symbol` | One bar and one symbol per row of pins  |
| Bus signals (D0-D7)                     | `connect_to_net`        | Net labels with bus naming               |
| Cross-sheet signal                      | Global label            | Connects across schematic sheets         |
| Multiple pins to same net (3+)          | `batch_connect_to_net`  | Efficient bulk operation                 |
| A sheet's hierarchical labels           | `batch_add_schematic_net_label` | One write for every signal       |

### connect_pins

Use for direct pin-to-pin connections. The tool chooses a straight wire or the
clearest safe route, stopping at a wire already drawn to either pin. Read `path` rather
than assuming horizontal-first or that it begins and ends at the pins.

```
connect_pins(schematic, ref1, pin1, ref2, pin2)
```

- Specify pins by pin number (from get_schematic_pin_locations)
- Works best when pins are nearby and facing each other
- If the straight wire or both elbows would join another net, the call is refused.
  Pass `detour: true` to also rank three-leg routes close to the pins alongside the
  elbows, or use a label
- `wires` gives the UUID of each new wire
- `symbols_crossed` names any symbols the drawn wire runs through. Before drawing more
  routes on the net, delete the new wire UUIDs from `wires` with `batch_delete` and
  retry the pair with `detour: true`, or move the part. If later routes already have a
  `path` beginning or ending on those deleted wires, check those pairs after the retry
  and reconnect any that came apart

### batch_add_no_connect

Flag unused pins once the wiring is done.

```
batch_add_no_connect(schematic, pins: [{reference: "U1"}, {reference: "J2", pin_number: "4"}])
```

- An entry without `pin_number` flags every unconnected pin of the part. Check
  `skipped`: unwired power pins are left alone, since a flag would hide a missing supply

### connect_to_net

Use for named nets. Creates a short stub wire and attaches a net label.

```
connect_to_net(schematic, reference, pin_number, net)
```

- Preferred for signals that connect to 3+ pins
- Preferred for named buses and control signals
- Keeps schematic clean and readable
- Net name must be consistent across all connections
- Name the pin rather than passing `pin_x`/`pin_y`: the stub then points away
  from the symbol body on its own, instead of the label text running back
  across the pin names. Override with `direction` only to fix a layout clash.
- `batch_connect_to_net` does the same for many pins in one read/write. By
  default it places its labels directly on the pin endpoints without stubs;
  pass `stub_length`, `direction` and `label_type` for `connect_to_net`'s
  layout on every pin in the call.
- Placing a label by hand with `add_schematic_net_label` instead? Take its
  rotation from `orientation_degrees` in `get_schematic_pin_locations`, or the
  text reads back across the symbol's pin names.
- These labels are sheet-local. In a sheet placed more than once, each instance
  gets its own independent copy of the net — right for per-instance signals,
  wrong for a rail every instance must share. A shared rail takes
  `add_power_symbol` or `add_schematic_net_label` with
  `label_type: global_label`; both are one net across all sheets and instances.

### add_power_symbol

Use for every rail. For a name no power library symbol has, see
[Custom global power rails](#custom-global-power-rails).

```
add_power_symbol(schematic, power_net, lib_id?, reference, pin_number, rotation?)
add_power_symbol(schematic, power_net, lib_id?, x, y, rotation?)
```

- Name the pin with `reference` + `pin_number`. The tool draws a straight stub out
  of the pin (`stub_length`, default 2.54 mm) and puts the symbol at its end.
  Without `rotation`, the symbol keeps its library direction (GND down, supplies
  up) where that is clear, and otherwise faces away from the part. A blocked stub
  is refused with `plan_blocked`; `stub_length: 0` puts the symbol on the pin
  itself, facing away from the part, with no wire. A missing pin, or a reference
  two placed symbols share, is refused. A refusal writes nothing.
- Or give `x` + `y`, never both forms. Coordinates snap to the 1.27mm grid,
  like every other placer, and `rotation` defaults to 0. The response reports
  where the symbol landed.
- `power_net` is written as the symbol's Value, which names the rail. The
  symbol is `lib_id` when given, such as `MyPower:GND` from the project's own
  power library; a `lib_id` that is not a power symbol is refused. Without
  `lib_id`, the tool reuses a power symbol already on the sheet with the same
  Value and pin role: a power output for `PWR_FLAG`, or a power input for a
  rail name. Otherwise it uses `power:<power_net>`, which must name a symbol
  in KiCad's power library. The response says which in `lib_id_source`.
- A power pin landing mid-segment on a wire gets its junction dot
  automatically, in either order: symbol onto an existing wire, or a wire
  routed across an already-placed symbol.
- Power symbols are global: every `+5V` symbol on every sheet, and in every
  instance of a sheet, joins one `+5V` net. A rail that must stay separate per
  instance of a repeated sheet (each node's own 5V, say) takes a local net
  label via `connect_to_net` instead — `power:+5V` there shorts all the
  instances' rails together.
- A pin already on `power_net` gets no second symbol. The response is
  `already_connected: true` with `existing_reference`, and nothing is written.
  This holds whether the existing symbol sits on the pin or is reached through
  a wire, and it covers stacked pins such as an MCU's VSS pins.

### Custom global power rails

Give `add_power_symbol` a stock global power symbol as `lib_id` and the rail
name as `power_net`. The placed symbol's Value names the global net across all
sheets and instances. For example, place `power:VCC` on the rail's pin:

```json
{
  "schematic": "/path/to/design.kicad_sch",
  "lib_id": "power:VCC",
  "power_net": "+24V_ISO",
  "reference": "U1",
  "pin_number": "8"
}
```

Check the saved connection with `get_net_connections` for `+24V_ISO`.

### batch_add_power_symbol

Use when several pins go to one rail: the supply or ground pins along one edge
of an IC, or the pins of a row of decoupling caps. Make one call per rail. It is
in the `sch_batch` toolset.

```
batch_add_power_symbol(schematic, power_net, lib_id?, pins: [{reference, pin_number}], max_gap?, stub_length?)
```

- Pins that face the same way, end on one row and sit within `max_gap`
  (default 10.16 mm) of a neighbour are joined by a stub each (`stub_length`,
  default 2.54 mm) and a bar, with one power symbol on the bar. Other pins get
  their own stub and symbol, as `add_power_symbol` draws them.
- A group whose wires would touch another pin, wire, label or junction is not
  joined. Each of its pins gets its own symbol, and `not_joined_reason` says
  what was in the way. Move parts apart and retry if the bar matters.
- Pins already on the rail are listed under `already_connected` and skipped.
- A pin that cannot be resolved refuses the whole call before anything is
  written.

---

## Batch Operations

Load `sch_batch` toolset when placing 3 or more components or making bulk connections.

### batch_place_components

Place multiple components in one call. Provide `schematic` and a `components` array of `{lib_id, x, y, rotation?, reference?, value?, unit?}` objects. Pass `reference` explicitly for each component -- it is not auto-assigned.

To line pins up, give each entry an `anchor_pin`: its x/y then place that pin's tip
instead of the symbol origin, so entries with the same y form a row. For equal parts
at a fixed pitch, use one entry with `repeat: {count, dx, dy}`; a numbered reference
counts up. For example, four pull-ups with pin 1 on one rail:
`{"lib_id": "Device:R", "reference": "R1", "anchor_pin": "1", "x": 101.6, "y": 50.8, "repeat": {"count": 4, "dx": 10.16}}`.

The batch commits all symbols once, then reconciles every new pin endpoint in
that same atomic write. Check the "junctions_added_count" and
"junctions_pruned_count" response fields; a pin placed mid-segment on an
existing wire is not electrically connected in KiCad unless the required
junction was added. A placed part's "joined_pins" lists the pins that landed on
existing wiring or another part's pin, each with the net it is now on; if you
did not mean that connection, move the part. `add_schematic_component` reports
the same.

### batch_connect_to_net

Connect multiple pins to the same net in one call. Ideal for:
- Connecting all VCC pins on an IC
- Connecting all GND pins
- Bus signals across multiple ICs

### batch_edit_schematic_components

Bulk-modify component properties (values, footprints, fields) across multiple components.
The default remains update-only. Set `create_missing: true` to create a missing
custom field on every placed unit of each named component. `Reference`, `Value`,
`Footprint` and `Datasheet` are never created through this option; use the
dedicated arguments or workflows for built-in fields. Inspect each result's
“updated_units” and “created_units” counts, because a partially populated
multi-unit component can report both.

To mark parts do-not-populate, give an edit `dnp: true` (or `false` to fit it
again). That sets KiCad's native attribute on every placed unit, which is what
KiCad's plot marks and what a BOM export with DNP exclusion reads. Never write
a field named `DNP`: KiCad does not treat it as DNP (it can even fill the
BOM's DNP column for a fitted part), and the tools refuse the whole request.
Confirm the result from the reported `dnp`, or from `get_schematic_component`
/ `list_schematic_components`, which read it back from the file.

### When to Use Batch vs Individual

- 1-2 components: individual calls
- 3+ components: batch operations
- Mixed operations (place + wire): do placement batch first, then wiring batch

---

## Common Patterns

### Decoupling Capacitor
Place 100nF cap (Device:C) within 5mm of IC power pin. Connect one pin to VCC via power symbol, other pin to GND via power symbol. One cap per VCC/VDD pin.

### Pull-up Resistor
Place resistor (Device:R) vertically (rotation 0). Connect one pin to the signal net via `connect_to_net`, other pin to VCC via `add_power_symbol`. Typical values: 4.7k for I2C, 10k for general.

### Voltage Divider
Two resistors in series, vertically aligned (rotation 0). Top to input net, middle junction to output net, bottom to GND. Use `connect_to_net` for input/output, `add_power_symbol` for GND.

### LED with Current-Limiting Resistor
Resistor in series with LED. Connect resistor to signal/power, resistor to LED anode, LED cathode to GND. R = (Vsupply - Vf) / If. Typical: 330R for 3.3V, 470R for 5V.

### Bypass/Decoupling Filter
For analog circuits: 100nF ceramic + 10uF electrolytic in parallel, close to power pins. Place ceramic closest to IC.

### Crystal Oscillator
Crystal (Device:Crystal) between XI and XO pins. Two load capacitors from each crystal pin to GND. Typical load caps: 12-22pF. Optional 1M feedback resistor across crystal.

---

## Post-Placement Verification

After placing components and wiring, always run these checks:

### annotate_schematic
Numbers `?` designators the way eeschema's Tools → Annotate does (ascending X, first free number in the project, numbers reserved across every sheet instance in the file) and writes both places a designator lives. The units of one multi-unit part get one shared designator. Duplicated designators are **reported, not fixed**: read `unresolved` and the `outcome` — `partial` means the schematic still has a conflict — and pass `resolve_duplicates: true` to renumber all but the first of each group of separate parts; a shared designator that could be the units of one package is never renumbered, so fix those by hand. It annotates one project's instance records (the schematic's owner, or `project`) and never edits another project's; called on one sheet it reserves the numbers the project's other sheets use (the response lists the sheets it consulted). For a hierarchical design, call it once on the project's root with `schematic_scope: "hierarchy"`: every sheet instance is numbered in eeschema's page order and duplicates across sheets are found. Run after all placement is complete; `dry_run: true` shows the plan first.

### validate_wire_connections
Checks that all wires connect properly to pins. Reports:
- Dangling wire ends
- Wires that miss pins
- Overlapping wires

### validate_component_connections
Verifies that components have the expected connections. Reports:
- Unconnected pins that should be connected
- Missing power connections

### find_orphan_items
Finds floating wires, labels, and symbols that are not connected to anything.

### Readability checks

The `sch_readability` toolset measures the saved drawing, so it finds collisions
that are easy to miss in a render:

- `check_schematic_overlaps`: overlapping symbols and text, and wires drawn through
  a symbol body or text, including pin names and numbers.
- `check_placement`: pins off the 1.27 mm grid, and pin pairs you name that should
  share a row or column. It lists overlaps too, but `check_schematic_overlaps` is the
  full overlap check.
- `check_schematic_page_fit`: items outside the frame or in the title block. A null
  `fits` means the page or some items could not be measured, not that the sheet
  passes.
- `autoplace_schematic_fields`: proposes clear positions for Reference and Value
  text. Run it after wiring. It writes nothing until you call it again with the
  preview's `revision` and the `approvals` you accept. Offers with
  `evidence: "hand_placed"` move text someone placed by hand, so ask before
  approving them.
- `autoplace_fields: true` on `add_schematic_component` and `batch_place_components`
  has no preview: it writes clear Reference and Value positions with the new part.
- `compare_schematic_layout`: scores a sheet by crossings, wire length, collisions
  and more. For a layout-only change, save a copy first and pass it as `baseline`
  to check that no connection changed.

Read the lists of unresolved or unmeasured items too: they name what a check could
not measure.

### Verification Workflow

1. Place and wire complete functional blocks.
2. Run `annotate_schematic` (on a hierarchical design, on its root with
   `schematic_scope: "hierarchy"`).
3. Run `validate_wire_connections` and `validate_component_connections`.
4. Run `find_shorted_nets`; reconcile each finding against the intended nets.
5. Run `find_orphan_items` as a heuristic and corroborate its findings.
6. Run direct KiCad ERC with `run_erc` and classify every violation.
7. Run `check_schematic_overlaps`, `check_placement` and `check_schematic_page_fit`.
   For colliding Reference or Value text, preview `autoplace_schematic_fields` and
   approve the moves you want.
8. Run `render_schematic_png` with inline output and inspect the actual image.
9. Fix findings and repeat every check invalidated by the edits.
10. If targeting turnkey assembly / PCBA, run `check_bom_health` (or verify that assembled parts carry `MPN` and `LCSC` fields).

---

## Visual feedback loop

The agent can see its own schematic. After meaningful edits:

1. `render_schematic_png` — rasterize the sheet (pass `inline` true to get
   the image back as base64 and actually look at it).
2. `set_visual_baseline` — capture the known-good render before a batch of
   edits (stored under the project's own state directory with the source
   hash and renderer identity).
3. `compare_visual_baseline` — after edits: PASS/DRIFT against a 2% content
   threshold with the changed region's bounding box. "No baseline stored" is
   a normal state, and a baseline from an older renderer is flagged rather
   than silently trusted.

Use the loop to catch what connectivity checks cannot. Completion requires
coherent functional grouping, label-inclusive overlap inspection, clear signal
flow, and page-boundary acceptance for every symbol, label, and note. Inspect
the image itself; a successful render command is not visual acceptance.

## Evidence and completion gate

Apply this order when evidence disagrees:

1. Exact requirements and manufacturer datasheets.
2. Direct KiCad ERC and saved/exported connectivity.
3. Direct net, short, pin, and component evidence from Copperpour.
4. Aggregate review results.
5. Heuristic orphan, single-pin, decoupling, and best-practice findings.

A weaker heuristic may raise a question but does not override stronger direct
evidence. If any required check did not run, failed structurally, returned
impossible coverage, or contradicts stronger evidence without resolution, the
result is `INCOMPLETE`. Report the blocked evidence and stop short of a clean or
production-ready claim.

## Rules

1. **Never edit .kicad_sch files directly** — all changes go through MCP tools
2. **Never guess pin numbers** — always use `get_schematic_pin_locations` or `get_symbol_info` to look up pin numbers before connecting
3. **Always verify after changes** — run validation tools after placing and wiring
4. **Use the grid** — all placements on 1.27mm grid
5. **Search before placing** — use `search_symbols` to confirm lib_id exists
6. **Power rails** — use `add_power_symbol`; for a custom global rail name, pass
   a stock power symbol as `lib_id` and the rail name as `power_net`.
   Use a local label for a rail that stays separate per instance of a repeated sheet.
7. **Net labels for named signals** — keeps schematics readable
8. **No separate save step** — schematic tools write the `.kicad_sch` file directly;
   `save_project` saves only the PCB open in KiCad, never a schematic
9. **Load toolsets first** — if your tool list has `load_toolset`, check
   `get_active_toolsets()` and load what you need before starting
10. **Batch for bulk** — use batch toolset for 3+ repetitive operations
11. **BOM & assembly metadata on request** — attach vendor and assembly fields (`MPN`, `Manufacturer`, `LCSC`) to passives when the user requests turnkey PCBA, JLCPCB assembly, or BOM-readiness; keep generic passives vendor-neutral by default for general schematic design
