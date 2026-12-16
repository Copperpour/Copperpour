# Specctra fixture with odd-micrometre rectangular pads (#1592)

`specctra_odd_rect_pads.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with
KiCad's stock `Sensor_Audio:Knowles_LGA-5_3.5x2.65mm` microphone as `MIC1` at
(95, 40) mm, pad 1 on `VCC` and pad 3 on `GND`. Its four rectangular pads are
0.725 x 0.522 mm, and pad 3 is a custom-shape ground ring. It was made and saved
by KiCad 10.0.8's `pcbnew` API with `specctra_odd_rect_pads.generate.py`, then
re-saved with `kicad-cli pcb upgrade --force`:

```text
python3 specctra_odd_rect_pads.generate.py
```

## Oracle

`specctra_odd_rect_pads.native-kicad-10.dsn` was exported from the saved board
by KiCad 10.0.8's `pcbnew.ExportSpecctraDSN(board, path)`. Only the absolute
output path in the root `(pcb ...)` identifier was normalized to `board.dsn`.

KiCad writes a rectangle's corners as half its size, so the odd 725 µm side
puts them on a half micrometre: `(rect F.Cu -362.5 -261 362.5 261)`.

| File | SHA-256 |
|---|---|
| `specctra_odd_rect_pads.kicad_pcb` | `275881f4fbbd9b4f2c3876496bb37c84286daa93be284797539302fbf3d58a21` |
| `specctra_odd_rect_pads.native-kicad-10.dsn` | `64971f255c668a117fffe1af1f3f72e7edf5fa826e55ce15f3cf07d24b880c57` |
