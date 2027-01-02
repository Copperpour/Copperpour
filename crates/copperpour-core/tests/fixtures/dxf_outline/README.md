# Board outlines exported to DXF by KiCad and OpenSCAD (issue #2058)

The drawings behind the `dxf` tests of `replace_board_outline`
(`crates/copperpour-tools-pcb/src/tools/pcb_board_outline.rs` and its `dxf/tests.rs`).
Each file is the program's own export, unedited.

| File | Program | `$INSUNITS` | Entities |
|---|---|---|---|
| `edge_stitching_mm.dxf` | KiCad 10.0.8 | 4, mm | On `Edge.Cuts` 12 `LINE`, 4 `ARC`, 1 `CIRCLE`; on `F.Fab` 1 `CIRCLE` |
| `edge_stitching_in.dxf` | KiCad 10.0.8 | 1, inches | The same |
| `plate_openscad.dxf` | OpenSCAD 2021.01 | none, the file has no `HEADER` | On `0` 12 `LINE` |

## KiCad's plots

Both are plots of `../edge_stitching_kicad10.kicad_pcb`: a 60 x 40 mm outline with rounded
corners and a notch, and a slot. The `CIRCLE` is the drill of J1's through-hole pad,
which KiCad plots on every layer. KiCad writes a board point (x, y) as (x, -y).

```bash
kicad-cli pcb export dxf --mode-single --layers Edge.Cuts,F.Fab --output-units mm \
  --output edge_stitching_mm.dxf ../edge_stitching_kicad10.kicad_pcb
kicad-cli pcb export dxf --mode-single --layers Edge.Cuts,F.Fab --output-units in \
  --output edge_stitching_in.dxf ../edge_stitching_kicad10.kicad_pcb
```

## OpenSCAD's plate

A 60 x 40 plate, its corners cut off by 5, around a 20 x 8 opening, exported with
`openscad -o plate_openscad.dxf plate.scad` from:

```openscad
difference() {
  polygon([[5, 0], [55, 0], [60, 5], [60, 35], [55, 40], [5, 40], [0, 35], [0, 5]]);
  translate([10, 10]) square([20, 8]);
}
```

## SHA-256 (first 16)

| File | SHA-256 |
|---|---|
| `edge_stitching_mm.dxf` | `2050d2585656a75c` |
| `edge_stitching_in.dxf` | `fced13dbe54ee312` |
| `plate_openscad.dxf` | `0f4a1e275a98e167` |
