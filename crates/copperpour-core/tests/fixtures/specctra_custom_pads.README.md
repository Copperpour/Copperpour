# Specctra fixture with custom-shape pads (#1465)

`specctra_custom_pads.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with two of
KiCad's stock footprints whose pads include `smd custom` ones. It was made and
saved by KiCad 10.0.8's `pcbnew` API with `specctra_custom_pads.generate.py`,
then re-saved with `kicad-cli pcb upgrade --force`:

| Reference | Footprint | Position | Rotation | Nets |
|---|---|---|---|---|
| `MIC1` | `Sensor_Audio:InvenSense_ICS-43434-6_3.5x2.65mm` | (95, 40) mm | 90° | pad 1 `VCC`, pad 3 `GND` |
| `MIC2` | the same, flipped to the back (pcbnew's `F` key) | (95, 60) mm | 0° | pad 1 `VCC`, pad 3 `GND` |
| `U1` | `Package_DFN_QFN:VQFN-20-1EP_3x3mm_P0.45mm_EP1.55x1.55mm` | (115, 40) mm | 0° | pad 1 `VCC`, pad 5 `GND` |

`MIC1`'s pad 3 is the ground ring around a bottom-port microphone's sound hole,
which is a non-plated hole: a 0.3 mm circle anchor and one unfilled `gr_circle`
primitive with a 0.3 mm stroke, turned 90° in the footprint. `U1`'s eight corner
pads are custom polygons with one anchor size and different shapes. The board
stores `MIC2`'s ring primitive mirrored (centre `(0 0.6625)` where `MIC1` has
`(0 -0.6625)`).

To regenerate on Linux (on macOS, set `KICAD_FOOTPRINT_DIR` and `KICAD_CLI` as
the script's docstring says):

```text
python3 specctra_custom_pads.generate.py
```

## Oracle

`specctra_custom_pads.native-kicad-10.dsn` was exported from the saved board by
KiCad 10.0.8's `pcbnew.ExportSpecctraDSN(board, path)`. Only the absolute output
path in the root `(pcb ...)` identifier was normalized to `board.dsn`.

KiCad writes each custom pad as one `polygon` on `F.Cu`, the outer outline of the
pad's merged copper, under a padstack named after that shape. `MIC1`'s ring is
written as the filled disc of its outer edge
(`Cust[T]Pad_300.000000x300.000000_1625.002000x1625.002000_35_um_...`). KiCad
exports a back footprint unflipped, so `MIC2`'s ring uses that same padstack.
The eight `U1` corner pads get eight padstacks, although their anchors are the
same.

## Session

`specctra_custom_pads.native-kicad-10.freerouting-2.6.0.ses` is Freerouting
2.6.0's unedited output for that DSN (release jar SHA-256
`a2929fe37767a71d119f52ac99a1615a9aa2b0538742fa514ddafd72a7785729`, Eclipse
Temurin 25.0.5):

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  -de specctra_custom_pads.native-kicad-10.dsn \
  -do specctra_custom_pads.native-kicad-10.freerouting-2.6.0.ses -mp 20
```

It routes four of six connections with 14 track segments and 2 vias, and no
clearance violation; its `VCC` and `GND` wires end on `U1`'s custom pads 1
and 5. The microphones' ground rings stay unrouted. The session's SHA-256 is
`a494fa98945fbfa9173408873d4b44360ba22f86da4329fce3d2a6aebab3003d`.
