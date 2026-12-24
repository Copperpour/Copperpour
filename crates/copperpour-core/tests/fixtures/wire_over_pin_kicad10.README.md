# Wire over pin fixture

`wire_over_pin_kicad10.kicad_sch` has wires that touch a pin's drawn lead and wires that
meet a pin at its tip, to test `wire_pin_overlap` in `check_schematic_overlaps`. It also
has one wire close to a body and one crossing without a junction, to test location
reporting in `compare_schematic_layout`.

## Provenance

Built through Copperpour's served tools from KiCad 10.0.9's stock libraries, then
force-resaved by KiCad 10.0.8:

1. `create_project` for a new sheet.
2. `batch_place_components`: `Device:C` as C1-C5 at y = 50.8 and x = 38.1, 63.5, 88.9,
   114.3 and 139.7; `Device:R` as R1 at (165.1, 50.8); and
   `Sensor_Temperature:BD1020HFV` as U1 at (63.5, 101.6). Its pin 1 is hidden.
3. `add_wire` for each wire below, which also adds the junctions on the tips of C3's and
   C4's pin 2.
4. `add_schematic_net_label` for W1-W6, one on the free end of each wire at a pin.
5. `kicad-cli sch upgrade --force`, then line endings normalised to LF.

SHA-256 of the fixture: `96c960a9c436cf22eb470cc1238d2cd5b67c847fb4afdd58fa41c4953be8f83c`.

## Wires

| UUID | From | To | Label | Case |
|---|---|---|---|---|
| `6f6dbaf4-cfd5-4dbb-920a-1170b6f06cc4` | (30.48, 53.34) | (45.72, 53.34) | W1 | Across the lead of C1's pin 2. |
| `cb0ff481-8f71-44fe-90af-cf9727e9e073` | (55.88, 53.34) | (63.5, 53.34) | W2 | Ends on the lead of C2's pin 2. |
| `09aadab3-d798-4cde-9a8a-da87f585a07a` | (88.9, 52.07) | (88.9, 60.96) | W3 | Along the lead of C3's pin 2 and out through its tip. |
| `4ef15ebf-d10e-475d-94e8-c52a294a8036` | (106.68, 54.61) | (121.92, 54.61) | W4 | Across the tip of C4's pin 2. |
| `fb07a8fa-304c-450b-891e-056b291f7e2f` | (139.7, 54.61) | (139.7, 60.96) | W5 | From the tip of C5's pin 2 outward. |
| `a8c46b2d-b6a1-4be7-ad07-07ba51452650` | (57.15, 100.33) | (57.15, 109.22) | W6 | Across the lead of U1's hidden pin 1. |
| `d46eebef-c10f-4d55-b539-f29745379220` | (166.37, 43.18) | (166.37, 58.42) | - | 0.254 mm beside R1's body. |
| `62162394-ae42-4b7d-b1dd-3bf0be290567` | (101.6, 81.28) | (121.92, 81.28) | - | Horizontal half of a crossing without a junction. |
| `e7360f63-9473-4fe9-859a-86e43225a2ab` | (111.76, 71.12) | (111.76, 91.44) | - | Vertical half of that crossing. |

## Checked against KiCad's netlist

```text
kicad-cli sch export netlist -o wire_over_pin.net wire_over_pin_kicad10.kicad_sch
```

KiCad 10.0.9 puts pin 2 of C3, C4 and C5 on nets W3, W4 and W5. It leaves pin 2 of C1 and
C2, and pin 1 of U1, unconnected: W1, W2 and W6 touch a lead without reaching its tip.
