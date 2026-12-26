# Elliptical outlines saved by KiCad 11

Boards with KiCad 11's `gr_ellipse`, `gr_ellipse_arc`, `fp_ellipse` and
`fp_ellipse_arc` (#1901), which KiCad 10 does not have.

## Provenance

`generate.py` writes the sources, with the header of
`copperpour-core/tests/fixtures/edge_stitching_two_lobes_kicad10.kicad_pcb`. KiCad
11.0.0-rc1 (`kicad/kicad:11.0.0-rc1` Docker image, Linux) then rewrote each one:

```bash
python3 generate.py ../../../../copperpour-core/tests/fixtures/edge_stitching_two_lobes_kicad10.kicad_pcb OUT
kicad-cli pcb upgrade --force OUT/<name>.kicad_pcb
```

The committed boards are KiCad's output, not edited by hand.

| File | sha256 (16) |
|---|---|
| `ellipse.kicad_pcb` | `61759837a5ea7635` |
| `ellipse_arcs.kicad_pcb` | `7daca5ad2f63e9cc` |
| `footprint_ellipses.kicad_pcb` | `b4515b39208f53d8` |

## Cases

| Board | What is on it |
|---|---|
| `ellipse` | An ellipse of radii 40 and 25 mm turned 30° as the outline, and an elliptical cut-out |
| `ellipse_arcs` | Two lines joined by half ellipses, one of them turned 90°; on `F.SilkS`, arcs from −50° to 80°, from 200° past 360° to 20°, and through a full turn |
| `footprint_ellipses` | MECH1, turned 30°, draws the outline as a line and half an ellipse; SLOT1's ellipse is a cut-out, as its pad lies outside it; U1's courtyard is an ellipse |

## Oracles

KiCad 11.0.0-rc1 answers for both.

- `<name>.tsv`: `GetBoundingBox` in `BBM_ITEM_ONLY` mode for every footprint, shape
  and via, over the IPC API of `kicad-cli api-server`. The columns are those of
  `../board_bounds/README.md`.
- `kicad-cli pcb export stats`, the outline without its stroke:

| Board | Width (mm) | Height (mm) |
|---|---|---|
| `ellipse` | 73.6543 | 58.9465 |
| `ellipse_arcs` | 80.0000 | 40.0000 |
| `footprint_ellipses` | 53.8196 | 37.9128 |

`kicad-cli pcb drc` reports no `invalid_outline` on any of them.

## IPC captures

`ellipse` and `ellipse_arcs` also have KiCad 11.0.0-rc1's answers over the IPC API
(#1900), taken with `kicad-cli api-server` holding a copy of the board. Copperpour's
KiCad 10 protocol does not know an ellipse's geometry.

- `<name>.items.ipc.bin`: a `GetItemsResponse` with the footprint, the via and the shapes,
  each item as KiCad sent it.
- `<name>.boxes.ipc.bin`: a `GetBoundingBoxResponse` with their boxes, the same as in
  `<name>.tsv`.

To write them again, with the copy open in KiCad 11:

```bash
KICAD_API_SOCKET=<socket> COPPERPOUR_LIVE_ELLIPSE_FIXTURE=<copy>/<name>.kicad_pcb \
COPPERPOUR_CAPTURE_IPC_FIXTURE=<this directory> cargo test -p copperpour-tools-pcb \
  --locked live_kicad_11_ellipses -- --ignored
```

| File | sha256 (16) |
|---|---|
| `ellipse.items.ipc.bin` | `c62ef2fbfc3e33aa` |
| `ellipse.boxes.ipc.bin` | `6c048bb94c2f7e3e` |
| `ellipse_arcs.items.ipc.bin` | `6935e270edc605b1` |
| `ellipse_arcs.boxes.ipc.bin` | `23c24eb8dab29589` |
