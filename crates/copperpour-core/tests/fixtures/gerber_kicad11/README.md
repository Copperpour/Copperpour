# KiCad 11 Gerber inspection, comparison, and rendering fixtures

These fixtures pair KiCad-plotted Gerber and Excellon files with oracle outputs captured
from `kicad-cli` in KiCad `11.0.0-rc1` (`kicad/kicad:11.0.0-rc1` on Linux, reporting
version `11.0.0`).

## Provenance

The plotted files were generated with host `kicad-cli` `10.0.9` from committed fixtures:

- `board1-F_Cu.gtl` and `board1.drl`: plotted from
  `../specctra_padstack_drills.kicad_pcb`.
- `board2-F_Cu.gtl`: plotted from a temporary copy of
  `../specctra_padstack_drills.kicad_pcb` with one added `F.Cu` segment from `(10, 10)` to
  `(15, 10)` (width `0.5` mm, net `0`, UUID `11111111-1111-4111-8111-111111111111`),
  shifting the bounding box origin so `--no-align` and default alignment diverge.
- `empty-B_Cu.gbl`: plotted from `../specctra_two_resistors.kicad_pcb` (`B.Cu` has no
  draw items).

Commands used to plot the source files:

```text
kicad-cli pcb export gerbers --layers F.Cu --output g1/ board1.kicad_pcb
kicad-cli pcb export drill --output g1/ board1.kicad_pcb
kicad-cli pcb export gerbers --layers F.Cu --output g2/ board2.kicad_pcb
kicad-cli pcb export gerbers --layers B.Cu --output ge/ empty.kicad_pcb
```

Commands used to capture the KiCad `11.0.0-rc1` oracles (mounted read-only at `/work`):

```text
kicad-cli gerber info --format json --area --strict --units mm /work/board1-F_Cu.gtl
kicad-cli gerber info --format json --area --strict --units inch /work/board1-F_Cu.gtl
kicad-cli gerber info --format json --area --strict --units mm /work/board1.drl
kicad-cli gerber info --format json --area --strict --units mm /work/empty-B_Cu.gbl
kicad-cli gerber diff --format json --strict --no-align \
    /work/board1-F_Cu.gtl /work/board2-F_Cu.gtl
kicad-cli gerber diff --format json --strict \
    /work/board1-F_Cu.gtl /work/board2-F_Cu.gtl
kicad-cli gerber diff --format json --strict --no-align \
    /work/board1-F_Cu.gtl /work/board1-F_Cu.gtl
kicad-cli gerber diff --format json --strict --no-align \
    /work/empty-B_Cu.gbl /work/board1-F_Cu.gtl
kicad-cli gerber convert png --strict --width 160 \
    --output /out/render_f_cu.png /work/board1-F_Cu.gtl
kicad-cli gerber diff --format png --strict --no-align --dpi 72 \
    --output /out/diff_no_align.png /work/board1-F_Cu.gtl /work/board2-F_Cu.gtl
```

`gerber info` reports Y downward and `convert png --origin-y` takes the file's own Y,
upward. Cropping to the bounding box in `info_f_cu_mm.json` therefore needs
`--origin-y -50.25`, which is `-(39.14999 + 11.10001)`, and reproduces `render_f_cu.png`
byte for byte:

```text
kicad-cli gerber convert png --strict --width 160 --units mm \
    --origin-x 99.2 --origin-y -50.25 --window-width 26.65001 --window-height 11.10001 \
    --output /out/viewport.png /work/board1-F_Cu.gtl
```

With `--origin-y 39.14999` the image is blank.

`gerber diff --strict` on a text file that is not Gerber exits 3 with only lines like
`Unexpected char 0x6E (n)`, in either argument position, and never names the file.
`gerber info --strict` exits 3 on that file alone. A PNG that cannot be written exits 2
with `Failed to write PNG: <output path>`.

## SHA-256 hashes

| File | SHA-256 |
|---|---|
| `board1.drl` | `348ad2c72f1f4fabbf70836ed498ebf06ee1beab376c7b469559cb6cacdde09d` |
| `board1-F_Cu.gtl` | `2a8d8771b3800ecb1c696b4848a4b3a7a291802859c408cabf7bfa389ed9614c` |
| `board2-F_Cu.gtl` | `ed2b7f062bfceb8d3c77937b1204a07a26b5ff7c76fa255ce08c24a313f5db8b` |
| `empty-B_Cu.gbl` | `b9a86bb991f2061f68d07adf950dd7e23a22c7d08972ab001bbb89da37771e25` |
| `info_f_cu_mm.json` | `b486e7082be2d1dc90546b001859da1e70241e0a306d6dd3032bad4fc8a28631` |
| `info_f_cu_inch.json` | `b634ddb3befc6a9fb0a91693eda905e3eb6da06744e1e3ed609811857123e442` |
| `info_drl_mm.json` | `e6545c049e2d4516c6b084e82557138e497f243de8b5cc0e4297ce9a694e5511` |
| `info_empty_mm.json` | `c62deb033d9b8a597eb9fedee2f9f3d30cfdabb695f5d5a7b493c9947205f1ff` |
| `diff_no_align.json` | `b3d6d67bf84cb7870f1ff862490e809d907348a6ac9652cf107c0d6dee2158d4` |
| `diff_aligned.json` | `2cd6ae2c788e3fbe9e7c65c7d6023a21696039eb916302a65d09c3277c291a11` |
| `diff_identical.json` | `f121c9e385be6d72d8b2a649d66718919efe7993157cf04e68e358e09b2d844a` |
| `diff_empty_vs_nonempty.json` | `74c68b85a8091266bcf961f894a512b5f3c471cbdffe4d096c5155867d93d542` |
| `render_f_cu.png` | `5c5d175445888e5e39a5c4f04b46c213f07f26d3229211bc60659045f9dbafec` |
| `diff_no_align.png` | `7f59acb347b806661c4c98569140bfe504b2f2d9718d3b9431599710feaf6beb` |

## Oracle cases

| Oracle | Notable observed behavior |
|---|---|
| `info_f_cu_mm.json` | `type: "Gerber"`, 8 items, 3 apertures, `11.490486561200001` mm² |
| `info_f_cu_inch.json` | `--units inch` emits `"units": "in"`, `0.017810289790439582` in² |
| `info_drl_mm.json` | `type: "Excellon Drill"`, 4 items, 2 apertures, `2.546769228` mm² |
| `info_empty_mm.json` | 0 items, 0 apertures, `copper_area: 0.0` |
| `diff_no_align.json` | `overlap: 11.490486561200001`, `additions: 2.6804175838`, `removals: 0.0` |
| `diff_aligned.json` | Default alignment reports `overlap: 0.0`, `removals: 11.490486561200001` |
| `diff_identical.json` | `additions: 0.0`, `removals: 0.0`, `within_threshold: true` |
| `diff_empty_vs_nonempty.json` | `additions: 11.490486561200001`, `total_diff_percent: 0.0`, `within_threshold: true` |
| `render_f_cu.png` | PNG `160 x 66`, 8-bit RGB, 755 bytes |
| `diff_no_align.png` | PNG `330 x 115`, 8-bit RGB, 859 bytes |
