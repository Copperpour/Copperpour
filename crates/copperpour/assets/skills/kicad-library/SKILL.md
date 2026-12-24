---
name: kicad-library
description: |
  Library management workflow for KiCAD — creating symbols, footprints, and managing libraries
  via MCP tools. Triggers on: "create a symbol", "make a footprint", "custom component",
  "register library", "find a part", "pin numbering", "new symbol", "new footprint",
  "add to library", "library path", "pad layout".
argument-hint: "[component or library task]"
---

# KiCAD Library Management Workflow

This skill guides Claude through creating and managing KiCAD symbols, footprints, and libraries
using Copperpour MCP tools. ALL modifications go through MCP tools — never edit
.kicad_sym or .kicad_mod files directly.

---

## Toolset Loading

```
load_toolset('library')             # search_symbols, search_footprints, get_symbol_info,
                                    # get_footprint_info, register_symbol_library,
                                    # register_footprint_library
load_toolset('symbol_editing')      # create_symbol, derive_symbol, copy_symbol, rename_symbol,
                                    # delete_symbol, set_symbol_properties, set_symbol_graphics,
                                    # edit_symbol_pin, edit_symbol_pins, add_symbol_pin,
                                    # delete_symbol_pin
load_toolset('footprint_editing')   # create_footprint, edit_footprint_pad, set_footprint_graphics,
                                    # set_footprint_metadata, set_footprint_models,
                                    # set_footprint_rule_areas, rename_footprint, delete_footprint
load_toolset('library_maintenance') # upgrade_library, unregister_symbol_library,
                                    # unregister_footprint_library
load_toolset('pcb_components')      # update_footprints_from_library for placed instances
```

If your tool list has `load_toolset`, call `get_active_toolsets()` first to see
what is already loaded. Otherwise skip loading and call tools by name; only if a
tool is missing, use `find_tools` and `call_tool`, and ask the user to have the
operator add any unavailable write tool to `startup_tools`.

---

## Refresh Placed Footprints

Editing a `.kicad_mod` library file does not change copies already embedded on a
board. After a library edit, call `update_footprints_from_library`; it is Copperpour's
MCP equivalent of KiCad **Tools → Update Footprints from Library**.

This operation is not `update_pcb_from_schematic`. Schematic sync updates
schematic-owned fields while preserving artwork. Library refresh replaces supported
library-owned pads, net-tie pad groups, graphics, attributes, metadata, and 3D
models while preserving the placed footprint's reference, value, position,
rotation, board side, locked state, KIID, symbol metadata, instance overrides
(unless `reset_clearance_overrides` is set), and pad nets by logical pad number.

Always dry-run first:

```text
update_footprints_from_library(
  board,
  references?,
  library_ids?,
  reset_text_sizes_and_styles?,
  reset_text_positions?,
  reset_text_content?,
  reset_fabrication_attributes?,
  reset_clearance_overrides?,
  dry_run,
  expected_plan_revision?
)
```

- Use `dry_run=true` and review `status`, `coverage`, `changes`,
  `diagnostics`, and `skipped_footprints`.
- Apply with `dry_run=false` and the exact returned `expected_plan_revision`.
- Keep the requested board open in live KiCad; there is no closed-board file
  fallback.
- One successful apply is one KiCad undo entry.
- Reference and Value keep their placed text unless you ask otherwise:
  `reset_text_sizes_and_styles` takes the library's size, thickness and style
  (for example to meet a fab's silkscreen minimum), `reset_text_positions` its
  position. Each planned change lists the fields it resets, before and after.
- As in KiCad's update dialog, Datasheet, Description and custom fields keep
  their placed text, and the footprint keeps its mounting type and BOM and
  position-file exclusions. `reset_text_content` and
  `reset_fabrication_attributes` take the library's instead. DNP and "not in
  schematic" are always kept.
- Pads take the library's solder mask and paste margins. The footprint keeps
  its own clearance, zone connection, margins and solder mask bridge setting;
  `reset_clearance_overrides` takes the library's, as KiCad's dialog does by
  default.
- A net tie takes the library's net-tie pad groups, as KiCad's update does; a
  changed group plans `net_ties`. KiCad 10.0.0's API cannot keep them, so there
  a net-tie footprint is skipped, and placement leaves the groups out and lists
  them in `not_carried`.
- Rule areas inside the footprint come from the library, as KiCad's update
  takes them; a changed or removed one plans a rule-area change. A copper
  zone in a footprint, or a rule area outline with arcs, is not carried.
- A footprint the refresh cannot build is skipped, and the rest is refreshed,
  as in KiCad's update dialog: a library entry that cannot be resolved or read,
  library content KiCad's API cannot carry, or a footprint that owns a group.
  Each is listed in `skipped_footprints` with its reason; tell the user which
  were left out. An apply that skipped any reports `outcome.status` `partial`
  (`failed` when it skipped all it would have refreshed).
- A stale plan, a removed connected pad, or other content the board cannot
  hold returns a non-mutating conflict for the whole selection.

---

## Search First Principle

**Always search existing libraries before creating custom components.**

```
search_symbols(query)       # Search all symbol libraries
search_footprints(query)    # Search all footprint libraries
```

KiCAD ships with extensive libraries. Common parts almost always exist:
- Standard passives (R, C, L) → `Device` library
- Connectors → `Connector_Generic`, `Connector_USB`, `Connector_HDMI`, etc.
- Common ICs (STM32, ATmega, LM7805, NE555) → manufacturer-specific libraries
- Transistors/MOSFETs → `Transistor_FET`, `Transistor_BJT`

Only create a custom symbol/footprint when:
- The part does not exist in any library
- The existing symbol has wrong pin count/arrangement
- You need a proprietary/unusual package

---

## Symbol Creation

### Pin Numbering — the datasheet decides, not a convention

**There is no safe universal pin-numbering rule for a real part.** Physical
lead numbers are defined by the exact manufacturer part number and package
suffix. BJT and MOSFET lead order varies between manufacturers, packages and
variants; bottom-view, mirrored, socketed and connector drawings reverse it.
A symbol can be syntactically valid and still be electrically wrong when its
pins and the footprint's pads describe different physical leads.

Even KiCad's own generic symbols do not follow one order — `Device:LED` is
**pin 1 = K (cathode), pin 2 = A (anode)**, the opposite of the "pin 1 =
anode" rule people expect. Check, do not assume.

Before creating or wiring a package-sensitive part:

1. `search_symbols` / `list_symbols_in_library` first — prefer an existing
   library symbol over authoring a new one.
2. Confirm the exact manufacturer part number **and** package suffix.
3. Note the drawing view of every datasheet figure (top, bottom, component,
   solder, mating). An unstated view is the most common source of mirrored
   parts.
4. Walk the physical leads from the documented key, in the documented
   direction.
5. Reconcile three counts: datasheet leads, symbol pins, footprint pads.
   Document any intentional duplicate or mechanical-only pad.
6. Read the result back with `get_symbol_info` and `get_footprint_info`
   rather than trusting what you just wrote. Both read a library file by path
   (`library_path` and `symbol_name`, or a `.kicad_mod` path), so the library
   need not be registered yet.
7. **Refuse to use the part in a real schematic** while any mirror,
   reversal, duplicate, missing lead or view ambiguity is unresolved.

### Physical pin-map acceptance contract

For every custom or package-sensitive part, complete this record before the
symbol and footprint are accepted. "Looks sequential" and a matching pin
count are not evidence.

Record the manufacturer, exact MPN and package suffix, datasheet document
number/revision, source URL, relevant page numbers, symbol library ID, and
footprint library ID. Then add one row for **every physical lead**:

| Datasheet lead | Function | Symbol pin / name / type | Footprint pad | X/Y (mm) | Drawing view / direction | Evidence |
|---|---|---|---|---|---|---|
| 1 | Example only | 1 / NAME / passive | 1 | 0.00 / 0.00 | bottom view, clockwise from key | datasheet p. N, figure M |

Apply these rules to the table:

- Walk from the datasheet's documented key, notch, dot, flat, bevel, or other
  datum in the stated direction. State top, bottom, component, solder, pin, or
  mating view in every row; never silently translate between views.
- Give repeated physical leads separate rows even when they share one
  electrical function. List exposed pads, shields, mounting tabs, and
  mechanical holes separately and state whether each is an electrical pad,
  a duplicated connection, or intentionally absent from the symbol.
- Reconcile and record the datasheet physical-lead count, symbol electrical-pin
  count, footprint electrical-pad count, duplicate-pad count, and
  mechanical-only feature count. Explain every difference.
- Treat a symbol pin number and footprint pad number as the same physical lead
  only when the evidence row proves it. Names such as A/K, G/D/S, B/C/E, COM,
  or VCC do not establish the physical number.

Acceptance procedure:

1. Create or select the exact symbol and footprint only after completing the
   source columns above.
2. Query the symbol back with `get_symbol_info` and the footprint with
   `get_footprint_info(include_pads=true)`. The returned pad coordinates and
   rotations are footprint-local. Compare every returned pin/pad number, name,
   type, coordinate, drill, size, and layer set to the table and datasheet.
3. Place a **disposable** symbol and footprint in a scratch project. Render the
   schematic and board, then inspect the pin-1/key marker, numbering direction,
   top/bottom orientation, pad geometry, drill/slot geometry, courtyard, fab,
   and silkscreen. For mating parts, inspect the mating view as well.
4. Read the disposable instances back; do not accept only the values requested
   during creation as proof they were written.
5. **Refuse acceptance** and keep the part out of a real schematic or PCB if
   any lead is missing, duplicated without explanation, mirrored, reversed,
   assigned to a different function, or ambiguous in view/direction. Record an
   unavailable datasheet figure, query, or render as `BLOCKED`, never as pass.

`get_symbol_info` lists every pin with its `unit` and `body_style`, the values
`edit_symbol_pin` takes to choose a pin. `pin_count` is KiCad's count: every
unit in body style 1, a stacked number such as `[2,3,6,7]` once per pin. A pin
drawn in two units under one number counts twice, as in KiCad's chooser.
`warnings` name the duplicate pins KiCad's symbol checker reports; fix a real
duplicate with `edit_symbol_pin`. `graphics` lists the drawing, item by item,
and `revision` is the library's, for `set_symbol_graphics`.

The rows below are *starting hypotheses for generic parts only*. Verify each
against the actual symbol with `get_symbol_info` before relying on it.

| Component Type     | Typical (verify before use)                          |
|--------------------|------------------------------------------------------|
| Passives (R, C, L) | Pin 1 and Pin 2, interchangeable when unpolarised    |
| Polarised caps     | Pin 1 = +, pin 2 = −, but confirm on the symbol      |
| Connectors         | Sequential from 1                                    |
| Crystal            | Pin 1, Pin 2 (+ case ground if 4-pin)                |
| ICs, diodes, BJTs, MOSFETs | **No default** — datasheet + symbol only     |

### Pin Types

| Type            | Use For                                              |
|-----------------|------------------------------------------------------|
| `input`         | Logic/analog inputs, gate inputs                     |
| `output`        | Logic/analog outputs, push-pull drivers              |
| `bidirectional` | Data bus lines, I2C SDA, GPIO                        |
| `tri_state`     | Outputs with high-impedance state                    |
| `passive`       | Resistor/capacitor/inductor pins, crystal pins       |
| `power_in`      | VCC, VDD, GND pins (power consumer)                 |
| `power_out`     | Regulator output, power source pins                  |
| `open_collector`| Open-drain/open-collector outputs                    |
| `open_emitter`  | Open-emitter outputs                                 |
| `unspecified`   | Pins with no clear electrical type                   |
| `no_connect`    | Pins that must not be connected                      |

### Required Symbol Properties

Every symbol must have these fields:

| Property    | Description                          | Example                      |
|-------------|--------------------------------------|------------------------------|
| Reference   | Designator prefix                    | U, R, C, J, D, Q, L         |
| Value       | Part name or value                   | STM32F103C8, 10k, 100nF     |
| Footprint   | Default footprint assignment         | Package_SO:SOIC-8_3.9x4.9mm |
| Datasheet   | URL to datasheet                     | https://...                  |

Optional but recommended:
- `LCSC` — LCSC/JLCPCB part number for assembly
- `MPN` — Manufacturer part number
- `Description` — Short text description

`create_symbol` writes all of these. Pass `footprint`, `description`,
`keywords`, `fp_filters` and custom fields such as `MPN` and `LCSC` in
`fields`. To fill them in on a symbol that already exists, call
`set_symbol_properties`:

```
set_symbol_properties(
  library_path="MyProject.kicad_sym", symbol_name="TPS7A02",
  footprint="Package_TO_SOT_SMD:SOT-23-5",
  description="200 mA LDO",
  keywords="ldo regulator",
  fp_filters=["SOT?23*"],
  fields={"MPN": "TPS7A0233PDBVR", "LCSC": "C2862740"}
)
```

It changes only the fields you pass. An empty `keywords` or `fp_filters`
removes that property.
`rename_fields={"MANUFACTURER": "Manufacturer"}` renames a custom field in place,
keeping its value and layout, `remove_fields=["LCSC"]` deletes one, `value`
sets the Value field, `datasheet` the Datasheet field, and `reference_prefix` the
Reference field.

`in_bom`, `on_board`, `in_pos_files` and `exclude_from_sim` set the checkboxes of
KiCad's Symbol Properties (false for the first three excludes the part; a logo
stays out of the BOM and the position files with `in_bom=false,
in_pos_files=false`). `create_symbol` takes them too. A placement copies them from
the library, and Update PCB carries `in_pos_files` to the footprint; for symbols
already placed, `edit_schematic_component` takes the same four. A derived symbol
takes them from its parent, so set them there.

`field_order=["Manufacturer", "Manufacturer Number"]` puts those custom fields
first, in that order; the others keep their order after them. Each field moves
whole. Mandatory fields stay first and `ki_*` fields last, so they cannot be
named; a field set or renamed in the same call can be.

`field_placements={"Reference": {"y": 6.35}, "Value": {"y": -6.35}}` moves a
field's text, for example when the body grew; each entry may also set
`rotation` (0 or 90, as KiCad's dialog offers) and `hide`. Coordinates are the
symbol's own, as `create_symbol` takes them: millimetres from its origin, y up.

### Change Several Pins at Once

`edit_symbol_pins` (toolset `symbol_editing`) changes several pins of one
symbol in one write: each entry of `pins` chooses a pin and sets its parts as
`edit_symbol_pin` does. Every entry is checked first, and one refused entry
writes nothing. Entries choose pins as the library reads before the call, so
`[{"pin_number": "1", "new_number": "2"}, {"pin_number": "2", "new_number": "1"}]`
swaps two numbers. A new `length` keeps the connection point unless the entry
says `keep: "body"`: then the connection point moves along the pin so its end
at the body stays where it is. To bring a symbol to a house pin length, give
every pin an entry with `length` and `keep: "body"`.

### Remove a Symbol Pin

`delete_symbol_pin` (toolset `symbol_editing`) removes one pin of a library symbol, such as the second of
two pins with one number that KiCad's symbol checker reports. It chooses the pin
as `edit_symbol_pin` does: `pin_number`, then `unit` or `body_style` where the
number is in several, then `pin_name` or `pin_x` and `pin_y` where pins share a
number in one unit and body style; an ambiguous choice is refused before
writing. A derived symbol is refused: remove the pin from its root. The answer
reports the removed pin, and `derived_symbols` names the symbols that extend
the symbol, which lose the pin too.

### Add a Symbol Pin

`add_symbol_pin` (toolset `symbol_editing`) adds one pin to a library symbol,
with the properties `create_symbol` takes for a pin: number, name, type, style,
x, y, angle, length and hide, into a unit and body style the symbol already
draws (unit 1, body style 1 unless given). A number another pin already has is
refused unless the two are in different body styles, as KiCad's symbol checker
rules; so are a unit the symbol does not draw and a derived symbol (add the pin
to its root). The pin is written as KiCad writes one, where KiCad's save puts
it, with the name and number size of the symbol's other pins.

### Edit a Symbol's Graphics

`set_symbol_graphics` (toolset `symbol_editing`) changes the drawing of an
existing symbol, for example a body rectangle that has to grow with its pins:

1. `get_symbol_info` lists each graphic with its `unit`, `body_style` and
   `index` within them, and its `item` in `create_symbol`'s vocabulary, and
   gives the library's `revision`.
2. `set_symbol_graphics(library_path, symbol_name, revision, unit, body_style,
   mode, ...)`: `mode: "append"` with `graphics` adds items; `"replace"` with
   `index` and one item in `graphics` replaces that item; `"delete"` with
   `index` removes it. Copy the listed `item` into `graphics` and change what
   you need. What the vocabulary cannot write (a colour or hatch fill, a
   dashed stroke, `private`) is listed beside the `item`; a replace drops it and
   its answer names it in `warnings`.

A revision that no longer matches the file is refused, so a stale index never
reaches another item; list again after every save, KiCad's included, since
KiCad may order a unit's items differently when it saves. The answer gives the
new `revision`. A derived symbol is refused: edit its root. Move the Reference
and Value with `set_symbol_properties`' `field_placements` after the body grows.

### Derive a Symbol From Another

A new part that looks exactly like one the library has (another MOSFET, another
Schottky diode) is a derived symbol: `derive_symbol(library_path, parent, name)`
(toolset `symbol_editing`) adds a symbol that extends `parent`, as KiCad's
New Symbol dialog does with "Derive from existing symbol". It has the parent's
drawing, units and pins, and its own fields: copies of the parent's mandatory
fields, the Footprint and Datasheet empty unless `keep_footprint` /
`keep_datasheet`, the parent's custom fields only with `transfer_user_fields`
(empty unless `keep_user_field_content`). Give the part's `value`, `footprint`,
`datasheet`, `description` and `fields` in the same call. The parent must be in
the same library; a name the library already has, and a parent whose chain of
`extends` loops, are refused. As in KiCad's dialog, a space in the name becomes `_`.
The answer is the new symbol as `get_symbol_info` reports it, with the root's pins.

### Copy a Symbol From Another Library

When the drawing a new part needs is in another library, most often a stock one
(`Device:D_Schottky`, `Transistor_FET:Q_NMOS_GSD`), `copy_symbol` (toolset
`symbol_editing`) copies it into your library under a new name, as KiCad's
symbol editor Save As does: `copy_symbol(lib_id: "Transistor_FET:Q_NMOS_GSD",
target_library_path, name: "BSS123", footprint, fields)`. The unit blocks take the new
name, and the Value too when it was the source's name. A derived source brings its
parent chain along under the parents' own names; a parent name the target already has
is refused, so derive from that one there with `derive_symbol` instead. With
`flatten: true` the copy is one root symbol without parents, as Save As with Flatten
writes it: the root's drawing with the fields the chain sets. Both libraries must have
the same format version (`upgrade_library` the older one). The answer is the copy as
`get_symbol_info` reports it, with the root's pins.

### Symbol Layout Guidelines

- Pin 1 indicator (dot or bar) on the symbol body
- Inputs on the left side, outputs on the right side
- Power pins on top (VCC) and bottom (GND)
- Pin spacing: 2.54mm (100mil) standard grid
- Symbol body: rectangle for ICs, standard shapes for passives/discretes

---

## Footprint Creation

### Pad Types

| Type            | Use For                                              |
|-----------------|------------------------------------------------------|
| `smd`           | Surface-mount pads (no drill hole)                   |
| `thru_hole`     | Through-hole pads (plated drill)                     |
| `np_thru_hole`  | Non-plated through hole (mounting holes, slots)      |

### Pad Side and Shape Details

`create_footprint` defaults SMD pads to the front-side layer set
`["F.Cu", "F.Paste", "F.Mask"]`. For bottom-side SMD pads, set
`layers=["B.Cu", "B.Paste", "B.Mask"]` explicitly. Through-hole pads default to
`["*.Cu", "*.Mask"]`.

Each pad may also set:

- `rotation` in degrees; omit it for `0`.
- `roundrect_rratio` from `0` through `0.5` when `shape="roundrect"`.
- `chamfer_ratio` from `0` through `0.5` with `chamfered_corners` to chamfer
  a `rect` or `roundrect` pad, such as pin 1 of a QFN or an inductor's marked
  pad. Pick distinct corner names from the tool schema. KiCad stores the pad
  as a roundrect. Omit `roundrect_rratio` on a `rect`; it gets no rounding.
- `layers` using only canonical pad layers: `F.Cu`, `B.Cu`, `F.Paste`, `B.Paste`,
  `F.Mask`, `B.Mask`, `*.Cu`, and `*.Mask`.

```text
create_footprint(
  ...,
  pads=[{
    number: "1",
    type: "smd",
    shape: "roundrect",
    x: -8.075,
    y: 4.7,
    width: 2.5,
    height: 2.55,
    layers: ["B.Cu", "B.Paste", "B.Mask"],
    rotation: 180,
    roundrect_rratio: 0.2
  }]
)
```

### Standard Pad Sizes Reference

| Package   | Pad Size (mm)   | Pitch (mm) | Notes                        |
|-----------|-----------------|------------|------------------------------|
| 0402      | 0.5 x 0.5      | —          | 2 pads, 0.5mm gap           |
| 0603      | 0.8 x 0.8      | —          | 2 pads, 0.8mm gap           |
| 0805      | 1.0 x 1.0      | —          | 2 pads, 1.0mm gap           |
| 1206      | 1.5 x 1.2      | —          | 2 pads, 1.6mm gap           |
| SOT-23    | 0.9 x 0.7      | 0.95       | 3 pads                       |
| SOT-23-5  | 0.9 x 0.7      | 0.95       | 5 pads                       |
| SOIC-8    | 1.5 x 0.6      | 1.27       | 8 pads, 5.4mm row spacing   |
| SOIC-16   | 1.5 x 0.6      | 1.27       | 16 pads, 5.4mm row spacing  |
| TSSOP-16  | 1.4 x 0.4      | 0.65       | 16 pads, 4.4mm row spacing  |
| QFP-32    | 1.5 x 0.3      | 0.8        | 32 pads, quad-flat           |
| QFP-48    | 1.5 x 0.3      | 0.5        | 48 pads, quad-flat           |
| QFN-32    | 0.7 x 0.25     | 0.5        | 32 pads + exposed pad       |
| QFN-48    | 0.7 x 0.25     | 0.5        | 48 pads + exposed pad       |

### Courtyard

- Extend courtyard **0.25mm** beyond the outermost pad edges on all sides
- This ensures minimum spacing between components during assembly
- Use `F.CrtYd` layer, 0.05mm line width
- Give `create_footprint` the body as `body_width` (X) and `body_height` (Y,
  the size seen from above, not the 3D height). It then draws the courtyard
  around the pads and the body, and the silk 0.11 mm outside the body, broken
  where it would come within 0.2 mm of a pad; without a body, both follow the
  pads. It writes the KiCad 10 format KiCad's own footprint editor writes.
- For back-only copper pads, `create_footprint` draws on `B.CrtYd`, `B.SilkS`,
  and `B.Fab` and mirrors Reference on `B.SilkS` and Value on `B.Fab`.
- For parts without polarity (resistors, capacitors), pass `pin1_mark=false`:
  the fab outline is then a plain rectangle and the silk has no pin-1 dot.

### Footprint Layers

| Layer      | Purpose                                               |
|------------|-------------------------------------------------------|
| F.Cu       | Front copper (pads)                                   |
| B.Cu       | Back copper (pads for bottom-side components)         |
| F.Mask     | Front solder mask opening (auto-generated from pads)  |
| B.Mask     | Back solder mask opening                              |
| F.Paste    | Front solder paste (stencil openings)                 |
| B.Paste    | Back solder paste (stencil openings)                  |
| F.SilkS    | Front silkscreen (component outline, pin 1 marker)    |
| F.CrtYd    | Front courtyard (assembly spacing)                    |
| F.Fab      | Front fabrication (true component dimensions)         |

### Footprint Layout Guidelines

- Pin 1 marker on silkscreen (dot, bar, or chamfered corner)
- Component outline on F.Fab layer with true dimensions
- Silkscreen outline 0.1mm outside F.Fab outline
- Reference (`%R`) on F.SilkS, readable at 1.0mm text height
- Value on F.Fab layer

### Existing Footprint Graphics

Use `set_footprint_graphics` to add or change `line`, `arc`, `rect`, `circle`, `poly`
or `text` items in an existing `.kicad_mod`. Never patch the file directly. `rect`, `circle`
and `poly` require `fill`: `none` for courtyard, fab and silk outlines.

```text
set_footprint_graphics(
  footprint path,
  selector={layer: "B.CrtYd"},   # or {item_id: "..."} for replace/delete of one graphic
  mode="replace",
  graphics=[...]
)
```

- `selector.layer` targets the shapes on that layer, never a text (`append`, `replace`,
  `delete`).
- Selecting by item ID (`{item_id: "..."}` from `get_footprint_info`) targets one shape
  or user text on its existing layer (`replace` or `delete` only; `append` is refused).
- Each item gives `type` and the fields the tool description lists for that type, in
  millimetres with points as `{x, y}`. Every shape needs its stroke width. An item has no
  `layer`: it goes on `selector.layer`, or on the replaced item's layer.
- `append` preserves existing supported graphics on the selected layer.
- `replace` replaces the selected graphic(s) in one atomic write.
- `delete` removes the selected graphic(s).
- Texts, pads, properties, models, groups, and graphics on other layers are preserved by
  a layer selector.
- A `text` item (`type: "text"` with `text`, `at` and optionally rotation, font size and
  thickness, as the schema names them) is a user text. Add it with `append`; move or
  change one by replacing it with one `text` (built from the listed keys, without `layer`
  and `item_id`), or delete it. Select it by `item_id`, or by `{text: "${REFERENCE}"}`
  when it has none (KiCad's own library footprints). The text keeps its layer, ID,
  visibility, justification and font style, and any rotation, size or thickness the item
  leaves out. The old render cache is dropped so KiCad can rebuild it. Replacing a text
  with bare legacy keywords is refused. Run `upgrade_library` on the containing
  `.pretty` directory with `dry_run: false`, then inspect the footprint again.
  A layer `replace` refuses a `text` item.
- Move the Reference and Value fields with `set_footprint_metadata`'s `field_placements`
  (run `upgrade_library` first on a footprint that still has them in KiCad 7's older
  form).
- Replacement/deletion stops with a conflict if a selected graphic belongs to a group;
  do not work around this by editing the file.
- Polygons close automatically. Supply at least three distinct points; repeating the
  first point at the end is optional.
- Use `get_footprint_info` with graphics inclusion enabled and a layer filter to verify
  the resulting type, geometry, stroke width, fill, and item ID.

### Existing Footprint Metadata

Use `set_footprint_metadata` to replace a footprint description, search tags,
KiCad footprint attributes, net-tie pad groups, or its Value text without changing pads,
graphics, properties, groups, or 3D models.

```text
set_footprint_metadata(
  footprint_path=".../Part.kicad_mod",
  description="Optional replacement",
  tags=["keyboard", "hot_swap"],
  attributes=["smd", "exclude_from_pos_files"]
)
```

- Supply at least one metadata field.
- Only supplied fields change.
- Empty `tags` or `attributes` removes the corresponding block.
- `attributes` replaces the whole list. Repeat the footprint type (`smd` or `through_hole`)
  to keep it, and read `changes` (previous and current values) and `warnings`
  in the response.
- `exclude_from_pos_files` omits the footprint from pick-and-place output without
  implicitly adding `exclude_from_bom`.
- `net_tie_pad_groups` makes the footprint a net tie, so its copper graphics may join
  the pads of each group: `["1, 2"]` for two feed pads, one string per group with the
  pad numbers separated by commas. It replaces every explicit group; an empty array
  removes them. Add the pads first: a group naming a pad the footprint lacks, or a pad in
  two groups, is refused. `get_footprint_info` lists the groups as `net_tie_pad_groups`.
  An older footprint that is a net tie only by its "net tie" tags ties every pad until
  upgraded: run `upgrade_library` on its `.pretty` directory with `dry_run: false` first.
- `value` replaces only the Value field's text, for example after the footprint
  was renamed outside `rename_footprint` and kept its old Value. Its position,
  layer and effects stay; a footprint without a Value is refused.
- `field_placements` changes where a field sits and how it looks, keyed by field
  name as `get_footprint_info` lists the fields: x, y (footprint frame, y down),
  rotation and hide, as for symbols, and layer, size (one number, or width and
  height), thickness, bold, italic, knockout, mirrored and the horizontal and
  vertical alignment.
  A logo or marking footprint hides its Reference with
  `field_placements={"Reference": {"hide": true, "layer": "F.Fab"}}`,
  as KiCad's own logos do. Moving a field to a back layer does not mirror it;
  add `"mirror": "auto"` (or mirrored) so it reads from the back, and set
  horizontal_alignment or vertical_alignment to change which side it anchors.
  Turning bold on or off also sets KiCad's matching stroke thickness unless
  thickness is given.
- Use `edit_footprint_pad` with `new_number` and optional `match_all=true` to
  renumber one or every matching direct-child pad atomically.
- Use `edit_footprint_pad` with `layers` to change a pad's layers in place, for
  example `["F.Cu", "F.Mask", "F.Paste"]` to give an SMD pad back its stencil
  opening. It takes the names `create_footprint` takes and writes them as KiCad
  does (`*.Cu` / `*.Mask` for both sides); the pad keeps its UUID, and
  `match_all=true` changes every pad with that number.
- Use `edit_footprint_pad` with `zone_connect` (`solid`, `thermal`, `none`) to
  override how zones connect to one pad, or `inherited` to remove the override.
- Use `edit_footprint_pad` with `clearance` (mm) for a pad's own copper
  clearance, and with `thermal_bridge_width`, `thermal_gap` (mm) and
  `thermal_bridge_angle` (degrees) for its thermal relief. `inherited` removes
  any of them but the angle, which is never inherited: pass KiCad's default
  instead, 45 for a circle pad or a custom pad with a circle anchor, 90 for any
  other. In a file of format 20211014 (KiCad 6) or older, it is 90 for every
  custom pad. The thermal settings show only where a zone joins the pad through
  thermal reliefs.
- Use `edit_footprint_pad` with `solder_mask_margin` and `solder_paste_margin`
  (mm) or `solder_paste_margin_ratio` (a fraction, `-0.1` for -10 %) for a
  pad's own mask and stencil openings, such as a mask-defined pad or a reduced
  paste opening on an exposed pad. `set_footprint_metadata` takes the same three
  for the whole footprint. `0` is an override like any other value;
  `inherited` removes it. A file older than KiCad's format 20240202 reads 0 as
  inherited, so 0 is refused there.
- Use `edit_footprint_pad` with `roundrect_rratio` (`0` through `0.5`) to change
  a roundrect pad's corner radius, as a fraction of its smaller side: a
  datasheet's R0.05 corner on a 0.3 mm wide pad is `0.05 / 0.3`. It is refused
  on a pad of another shape unless the same call sets `shape="roundrect"`.
- Use `edit_footprint_pad` with `chamfer_ratio` (`0` through `0.5`) and
  `chamfered_corners` to chamfer a rect or roundrect pad. Omit one field to
  keep its valid saved value; an empty saved corner list cannot be reused.
  The answer reports the saved shape (`roundrect`) and the previous and
  current chamfer values. Setting `shape` alone removes the base chamfer.
  Read the pad's `chamfer_ratio` and `chamfered_corners` with
  `get_footprint_info(include_pads=true)`. The chamfer fields describe the
  pad's base shape, not per-layer padstack overrides.
- Use `edit_footprint_pad` with `shape="custom"` and `custom_shape` to draw a
  vendor land pattern that no standard shape gives, such as a cross-shaped or
  L-shaped exposed pad: `anchor` (`rect` or `circle`, sized by the pad's
  `width` and `height`), optional `clearance` (`outline`, KiCad's default, or
  `convexhull`), and `primitives` in `set_footprint_graphics`' items, in the
  pad's own coordinates (relative to its position, unrotated). `custom_shape`
  alone redraws a pad that is already custom; it always replaces the whole
  primitive list. Read the current shape with
  `get_footprint_info(include_pads=true)`. KiCad's DRC reports a shape whose
  anchor and primitives do not merge into one polygon; this tool does not
  check that. `create_footprint` pads take `shape="custom"` with
  `custom_shape` too.
- Use `edit_footprint_pad` with `fabrication_property` to set KiCad's pad
  fabrication property, such as `castellated`, `heatsink` or `testpoint` (the
  schema lists all of KiCad's values), or `none` to remove it.
  `create_footprint` pads take the same field. KiCad's DRC skips the
  copper-to-edge check for a castellated pad. A property that does not suit
  the pad type (castellated on an SMD pad) is written, and KiCad's padstack
  warning comes back in `warnings`. The property lives in the footprint: get
  it onto a board with KiCad's Update Footprints from Library, since KiCad 10's
  IPC pad message cannot carry it.

### Existing Footprint 3D Models

Use `set_footprint_models` to append, replace, or delete top-level 3D model
associations without changing any non-model footprint content.

```text
set_footprint_models(
  footprint_path=".../Part.kicad_mod",
  mode="replace",
  models=[{
    path: "../models/Part.step",
    offset: {x: 0, y: 0, z: 0},
    scale: {x: 1, y: 1, z: 1},
    rotate: {x: 0, y: 0, z: 90}
  }]
)
```

- `append` and `replace` require at least one model.
- `delete` requires models to be omitted or empty and removes every top-level model.
- Omitted transforms default to offset `0/0/0`, scale `1/1/1`, and rotation `0/0/0`.
- Multiple model blocks are written in payload order in one atomic operation.
- `visible` (default true) and `opacity` (0 to 1, default 1) hide a model or make it
  transparent in the 3D viewer. `replace` keeps a replaced model's `visible` and
  `opacity` when the new model has the same path and omits them, and warns when a
  hidden or transparent model is dropped. Read the current models, with their
  transforms, visibility and opacity, from `get_footprint_info`'s `models` first.

### Existing Footprint Rule Areas (Keepouts)

Use `set_footprint_rule_areas` (in `footprint_editing`) to append, replace, or delete
rule areas (keepout zones) in a `.kicad_mod` footprint without modifying pads, graphics,
copper zones, groups, or 3D models. Un-targeted `replace`/`delete` operates on all rule
areas returned by `get_footprint_info`; newly written rule areas use KiCad 10's keepout
layout (`placement (enabled no)`).

```text
set_footprint_rule_areas(
  footprint_path=".../Module.kicad_mod",
  mode="append",
  rule_areas=[{
    name: "antenna",
    layers: ["*.Cu"],
    rect: {x1: -24.0, y1: -6.75, x2: 24.0, y2: -27.75},
    keepout_tracks: true,
    keepout_vias: true,
    keepout_pads: true,
    keepout_copper_pours: true,
    keepout_footprints: true,
    hatch: "full"
  }]
)
```

- Coordinates are footprint-local millimetres (`points` or `rect`, not both).
- `layers` accepts canonical KiCad layer names or copper wildcards (`*.Cu`, `*In.Cu`,
  `F&B.Cu`), expanded and ordered as KiCad 10 writes them.
- Border hatch pitch accepts `0.1`–`2.0` mm (default `0.5`); zone priority accepts
  `0`–`2147483647` (default `0`).
- Pass `item_id` (from `get_footprint_info`'s `rule_areas`) in `replace` or `delete`
  mode to target one rule area while leaving others intact; a 1-for-1 replace keeps that
  ID.
- On `replace` or `delete`, rule areas referenced by a footprint `group` are refused.
- Refresh placed footprints on a live board with `update_footprints_from_library` after
  editing the `.kicad_mod` file.

---

## Library Registration

### Register a Symbol Library

```
register_symbol_library(nickname, library_path, scope?, project?, replace_existing?)
```

### Register a Footprint Library

```
register_footprint_library(nickname, library_path, scope?, project?, replace_existing?)
```

- Registration is idempotent by default: an existing nickname is left unchanged.
- Set `replace_existing=true` to update a stale URI for that nickname in place.
- Project-local and same-repository sibling libraries are written as portable
  `${KIPRJMOD}` URIs; existing options, descriptions, and unrelated entries are preserved.

### Scope

| Scope       | Location                        | Visible To           |
|-------------|----------------------------------|----------------------|
| `global`    | User-level sym-lib-table         | All projects         |
| `project`   | Project-level sym-lib-table      | This project only    |

**Recommendation**: Use `project` scope for project-specific custom parts.
Use `global` scope only for reusable personal libraries used across multiple projects.

### Library File Locations

- Symbol libraries: `*.kicad_sym` files
- Footprint libraries: directories containing `*.kicad_mod` files
- Project-level tables: `sym-lib-table` and `fp-lib-table` in project directory

### Upgrade a Library's File Format

`upgrade_library(library_path)`, in the `library_maintenance` toolset, checks whether
a `.kicad_sym` or `.pretty` library is older than the running KiCad's format, upgrades
a copy with `kicad-cli`, and reports whether each file's content was kept. Review the
dry run, then call it with `dry_run=false` to replace the older files, all in one
transaction. It refuses (`plan_blocked`) when any file's content differs; fix what
`differences` names first. `notes` are not blockers, but worth fixing, such as a
footprint whose name inside the file is not its file name. Older KiCad versions cannot
open an upgraded file, so upgrade a shared library only when everyone uses the newer
KiCad.

### Rename a Library Footprint

`rename_footprint(library_path, footprint_name, new_name)`, in the
`footprint_editing` toolset, renames a footprint in its `.pretty` library as KiCad's
footprint editor does: the file and the name inside it change, and the Value too when
it equals the old name. It refuses a name already in the library, including one that
differs only in case. Symbols whose Footprint field names the old footprint keep it, as
in KiCad: update them with `set_symbol_properties(footprint=…)`. Footprints placed on
boards keep the old library id until they are changed from the library.

### Delete a Library Footprint

`delete_footprint(library_path, footprint_name)`, in the `footprint_editing` toolset,
removes a footprint's `.kicad_mod` file from its `.pretty` library, as KiCad's footprint
editor does. The name must match exactly, case included. Like KiCad, it does not look for
users: symbols whose Footprint field names the footprint, and footprints placed on boards,
keep that library id, which then no longer resolves. Point those symbols at the
replacement with `set_symbol_properties(footprint=…)` first.

### Rename a Library Symbol

`rename_symbol(library_path, symbol_name, new_name)`, in the `symbol_editing`
toolset, renames a symbol in its `.kicad_sym` library as KiCad's symbol editor does:
its unit blocks follow, symbols derived from it extend the new name, and its Value
changes when it equals the old name. KiCad stores `\ < > : "` escaped (`{colon}` for
`:`), so use the `name` the answer gives in a library id. It refuses a name already in
the library. Symbols placed in schematics keep the old library id, as in KiCad.

---

## IPC Naming Conventions (Brief Reference)

Standard footprint naming follows IPC-7351:

```
[Type]_[Dimensions]_[Pitch]_[Suffix]
```

Examples:
- `R_0402_1005Metric` — 0402 resistor (1.0x0.5mm metric)
- `C_0805_2012Metric` — 0805 capacitor (2.0x1.2mm metric)
- `SOIC-8_3.9x4.9mm_P1.27mm` — SOIC-8 with 1.27mm pitch
- `QFN-32-1EP_5x5mm_P0.5mm` — QFN-32 with exposed pad, 5x5mm body
- `SOT-23` — SOT-23 3-pin
- `TSSOP-16_4.4x5mm_P0.65mm` — TSSOP-16 with 0.65mm pitch

Dimension format: `LxW` in mm (body dimensions, not pad-to-pad).

---

## Common Workflows

### Create a New IC Symbol + Footprint

1. `search_symbols(query)`: pass the part name. No match does not prove a symbol does not
   exist: libraries marked hidden are left out (`list_symbol_libraries` shows `hidden`),
   and unreadable database libraries are listed in `warnings`. SQLite database-library
   symbols (`.kicad_dbl`) can be looked up with `get_symbol_info` and placed on schematics
   (`copy_symbol` and `add_power_symbol` do not support them yet).
2. `search_footprints(query)` — pass the package name; check if the footprint
   exists (often it does)
3. Create symbol with correct pin count, names, numbers, and types
4. Assign existing footprint OR create custom footprint from datasheet
5. Register library if new
6. Set Footprint property on symbol to link them

### Add LCSC Number to Existing Components

1. Load `sch_analysis` toolset
2. Find components missing LCSC field
3. Search JLCPCB parts for matching part numbers
4. Update component fields with LCSC numbers

### Create Project-Specific Library

1. Create new `.kicad_sym` file for symbols
2. Create new directory for footprints
3. Register both with `project` scope
4. Add custom components as needed

---

## Rules

1. **Always search before creating** — most parts already exist in KiCAD libraries
2. **Never edit .kicad_sym or .kicad_mod directly** — use MCP tools only
3. **Derive pin numbering from the datasheet and verify it against the symbol** — there is no universal convention; read the part back with `get_symbol_info`
4. **Set pin types correctly** — ERC depends on accurate pin types
5. **Include all required properties** — Reference, Value, Footprint, Datasheet
6. **Use 0.25mm courtyard margin** — standard clearance for assembly
7. **Mark pin 1 clearly** — both on symbol and footprint silkscreen
8. **Use project scope by default** — avoid polluting global libraries
9. **Name footprints per IPC** — consistent naming helps future reuse
10. **Load toolsets first** — if your tool list has `load_toolset`, check
    `get_active_toolsets()`, then load `library` to search and `symbol_editing` or
    `footprint_editing` to author
11. **Use layer-scoped graphic edits deliberately** — `replace` and `delete` affect every
    supported primitive on the selected layer
