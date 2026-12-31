---
name: kicad-manufacture
description: |
  Manufacturing and fabrication workflow for KiCAD projects via MCP tools. Triggers on: "send to fab",
  "order boards", "gerbers", "JLCPCB", "manufacturing", "export for production", "pick and place",
  "assembly files", "generate fabrication outputs", "BOM for fab", "production files", "fab house".
argument-hint: "[fab house or export task]"
---

# KiCAD Manufacturing & Fabrication Workflow

Prepare manufacturing outputs through Copperpour MCP tools. Treat each tool result
as evidence with a named scope: a successful request is not by itself proof of a
complete, current, upload-ready package. A required check or artifact that cannot
be established makes the manufacturing verdict `INCOMPLETE`.

## Toolset loading

Load the required toolsets:

```
load_toolset('pcb_export')       # Gerber, drill, BOM, position, 3D
load_toolset('verification')     # direct DRC evidence
load_toolset('manufacturing')    # Package export, manufacturing preflight, and rough cost estimate
```

Load additional toolsets only for the branch that needs them:

```
load_toolset('sch_analysis')     # schematic inventory and footprint assignment
load_toolset('integration')      # local JLCPCB catalogue and alternatives
```

If your tool list has `load_toolset`, call `get_active_toolsets()` before
loading more. Otherwise skip loading and call tools by name; only if a tool is
missing, use `find_tools` and `call_tool`, and ask the user to have the operator
add any unavailable write tool to `startup_tools`.

### References by manufacturing branch

- Read [`references/gerber-layers.md`](references/gerber-layers.md) when
  selecting plot layers or accepting a generated artifact inventory.
- Read [`references/jlcpcb-rules.md`](references/jlcpcb-rules.md) only when
  JLCPCB is the selected fabricator or assembler. It defines how to capture the
  current order contract without caching volatile limits, prices, categories,
  or field names in this skill.

## 1. Capture the order contract

Before checking or exporting, record the selected fabricator, service tier,
stackup, copper weight, finish, assembly sides, stencil requirement, quantity,
and any controlled-impedance service. Record the source and retrieval date for
every vendor-controlled requirement. Project rules and output acceptance are
judged against that record.

Completion criterion: every applicable fabrication and assembly constraint has
one current authority, and no decision rests on an undated table in this skill.

### Stamp the release revision

Silkscreen, fab notes and drawing sheets that use `${REVISION}`,
`${ISSUE_DATE}`, `${TITLE}`, `${COMPANY}` or `${COMMENT1}`..`${COMMENT9}`
resolve them from the title block of the document they sit on. The board has
its own, and so does every schematic sheet file. Agree the release revision and
date with the user, then set the same values on both:

```
load_toolset('pcb_board')        # set_board_title_block
load_toolset('sch_hierarchy')    # set_schematic_title_block with scope 'hierarchy'
```

Pass only the fields to change, and check the title block each tool reads
back. A board result with `source: ipc` is unsaved until the board is saved in
KiCad. Then confirm the resolved text, not the variable, in a board and
schematic PDF or SVG export.

## 2. Establish direct design evidence

Run direct KiCad DRC against the saved target board and resolve every error or
record a deliberate, reviewable waiver. Then run:

```
validate_for_manufacturing(board, fab_house?)
```

The current handler checks only:

- presence of at least one `Edge.Cuts` item;
- presence of footprints;
- the minimum track width set in the project file beside the board against its
  built-in fab profile, with a warning when it cannot read one;
- the coarse case where several nets exist but no routed tracks exist; and
- direct `kicad-cli` DRC evidence, which must be available and complete for a
  `READY` verdict.

Read `verdict`, `issues`, and `drc` together. A null or incomplete `drc`, a
`NOT READY` verdict, or an unadjudicated issue blocks release.

This preflight does not prove outline closure, copper on every pad, drill-size
acceptance, silkscreen clearance, stackup compatibility, or assembly readiness.
Establish those separately with direct DRC, the selected fabricator's current
contract, Gerber/drill inspection, BOM/CPL review, and the order preview.

Completion criterion: direct DRC is complete, every reported issue is resolved
or waived, and every check outside the handler's stated scope has named evidence.

## 3. Export into a fresh destination

Prefer a new, empty output directory for each invocation. This makes stale files
structurally unable to impersonate output from the current invocation. In a
reused directory, one of `export_manufacturing_package`'s `warnings` names files
the run did not write. Leave them out of the upload.

For a package attempt:

```
export_manufacturing_package(board, output_dir, schematic, fab_house?, include_assembly?, jlcpcb_cpl_corrections_path?)
```

`include_assembly` defaults to true and needs `schematic`, the root `.kicad_sch`,
for the BOM. For a fabrication-only package, pass `include_assembly: false` and no
schematic. The tool attempts Gerber, drill, position, and BOM exports according to
the request; individual failures can still leave a partial directory. The error of
an incomplete package names the failed steps, and `warnings` says why each failed.

For JLCPCB assembly, open the exact target board with IPC enabled before export.
The package uses a stable live board snapshot and native pad-box midpoints;
the `geometry` of its placement evidence file records the observed source.
Saved project settings and schematic BOM remain separate inputs, disclosed in
`sources` and `source_evidence` (including `source_evidence.schematic`, which
reports any KiCad editor lock on the saved schematic even when the board came
from live IPC). CLI export and render tools (`export_gerber`, `export_pdf`,
`export_svg`, `export_3d`, `export_netlist`, `export_position_file`,
`get_board_2d_view`) always read saved files on disk and disclose their
snapshot boundary in `sources` and `source_evidence`. Review legacy position
offsets that compensated for anchors before retaining them. Read
`docs/JLCPCB_CPL_CORRECTIONS.md` for coordinates, refusals, and migration details.

For `fab_house="jlcpcb"`, use millimetres (the default) and provide the BOM
fields, labels, and grouping required by the current order contract. The tool
emits `BOM-<project>.csv` plus `CPL-<project>.csv`; the CPL uses JLCPCB's
`Designator,Mid X,Mid Y,Layer,Rotation` schema, and KiCad is instructed to
enumerate grouped BOM references instead of compressing them into ranges. DNP
parts are excluded from both native exports; any remaining population mismatch
caused by board/schematic exclusion flags makes the package incomplete. This
conversion applies Copperpour's independently verified built-in CPL correction
policy. Pass a checked-in project policy through
`jlcpcb_cpl_corrections_path` when an unmatched footprint or one exact
designator needs a correction. The precedence and JSON format are documented in
`docs/JLCPCB_CPL_CORRECTIONS.md`.

Inspect the applied corrections and the unmatched footprints in the placement
evidence file, the JSON beside the CPL that **placement_orientation.evidence_path**
names. The response counts each list and shows the first `limit`
**placement_orientation.applied_corrections**; the file holds them all, with
**unmatched_footprints**. **complete: true** proves the
package is structurally complete; it does **not** prove physical placement
orientation. Require **placement_orientation.status == "PREVIEW_REQUIRED"** to
be discharged by inspecting every component in JLCPCB Component Placements
before an order is approved. Never describe the CPL as physically validated
from the automated result alone.

### Artifact acceptance gate

1. Inspect `warnings` and `files_generated`. Any warning or missing requested
   artifact type keeps the result `INCOMPLETE`.
2. Reconcile the requested copper, mask, silkscreen, paste, and `Edge.Cuts`
   layers against the actual files in the fresh output directory.
3. Confirm every required artifact is a regular, non-empty file produced by the
   current invocation. A directory entry, reported path, or zero exit status is
   not enough.
4. Confirm the required plated and non-plated drill outputs for the actual board
   hole inventory. Absence is acceptable only when the design proves that output
   is inapplicable.
5. Open the Gerbers and drills in a viewer. Inspect layer registration, outline,
   apertures, holes/slots, mask, paste, and silkscreen.
6. For assembly, inspect BOM contents, DNP handling, designator coverage, CPL
   side/units/origin/rotation, and the fabricator's export preview. A part is
   DNP only through the symbol's native attribute (`dnp` on
   `edit_schematic_component`, read back by `get_schematic_component`). A
   custom field named DNP is not that attribute: a BOM export with DNP exclusion
   keeps the part, and the field can even fill the BOM's DNP column. A board
   footprint carries its own flag and follows the schematic only after the
   board is updated from it. `edit_component` sets the board's flags directly,
   but for a footprint linked to a symbol the next update sets `dnp`,
   `exclude_from_bom` and `exclude_from_pos_files` from the symbol again.

The `files` field is derived from regular, non-empty artifacts verified at the
export boundary; `files_generated` describes each successful export. That
evidence does not establish vendor acceptance, correct component rotations, or
that unrelated stale files elsewhere in a reused directory are safe to upload.
Preserve the viewer and order-preview checks.

Completion criterion: an accepted manifest accounts for every required output,
every accepted path is fresh and non-empty, and visual/order previews agree with
the saved design.

### JLCPCB order link

When the user asks to send the board to JLCPCB, rather than for files:

```
generate_jlcpcb_order_link(board, schematic?, include_assembly?, quantity?, thickness?, color?, surface_finish?, copper_weight?, jlcpcb_cpl_corrections_path?)
```

It writes the JLCPCB package as above, runs DRC on the exported board, and
uploads the Gerbers (and, with assembly, the BOM and CPL) to JLCPCB through
EasyEDA's order endpoint. That sends the design to a third party, so call it
only on the user's request. It orders and pays nothing. A DRC error refuses the
upload; pass `skip_drc` only when the user has reviewed and waived the errors.
The BOM sends each part's `LCSC`, `MPN` and `Manufacturer` fields, so fill them
first.

Give the user the link in **order_url**. It needs a JLCPCB login, then opens the quote page
with the board loaded and the BOM and CPL in the PCBA steps. The checks above
still apply there: the board viewer, and every part in Component Placements.
When a footprint has no pad numbered `1` (for example `A1`, `+`/`-`, or
`A`/`K` numbering), the uploaded Pad X/Y falls back to the component midpoint.
Its pin-1 marker may therefore be at the centre; check these parts explicitly
in the preview until that fallback has been verified live.

On failure, `uploaded: false` means nothing was sent. `uploaded: true` means
an HTTP response was received, even if it rejected the request or gave no link.
`uploaded: null` with `upload_outcome: "uncertain"` means the files may already
have reached EasyEDA: retain `order_id` and diagnostics and do not retry
automatically.

## 4. Use manual exports when control is required

Use the individual tools when a package needs explicit layer, BOM, side, unit,
or filename choices:

```
export_gerber(board, output_dir, layers?, drill_file?, subtract_soldermask?)
export_bom(schematic, output, format?, fields?, group_by?, labels?, exclude_dnp?)
export_position_file(board, output, format?, side?, units?)
```

Apply the same fresh-destination and artifact acceptance gate. A manual sequence
does not lower the evidence requirement.

## 5. Treat cost output as a heuristic

```
estimate_cost(board, quantity?, layers?, fab_house?)
```

`estimate_cost` is an indicative heuristic built from fixed assumptions. For
JLCPCB, parts with an `LCSC` field are priced from the local catalog, a snapshot
of the parts feed; other parts, and every PCBWay part, at a rough average. Use
it only for coarse comparisons. It is not a
vendor quote and does not know the selected finish, service, complete BOM,
shipping, taxes, coupons, or current pricing. Budget and purchasing decisions
require a current quote from the selected fabricator.

## 6. Record manufacturing acceptance

The final report must include:

- saved design revision or hash;
- direct DRC status and any explicit waivers;
- `validate_for_manufacturing` verdict, issues, and DRC coverage;
- selected fabricator/order contract with source and retrieval date;
- accepted artifact manifest with file type, path, and non-empty evidence;
- Gerber/drill viewer result;
- BOM/CPL and order-preview result when assembly is in scope;
- 3D/enclosure inspection status when mechanically relevant; and
- final `READY`, `NOT READY`, or `INCOMPLETE` verdict.

Only `READY` permits upload. Preserve the accepted manifest rather than telling
the user to upload every entry found in a reused directory.
