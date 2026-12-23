# Fractional symbol angle fixture

`symbol_fractional_angle_kicad10.kicad_sch` holds two resistors saved at fractional
angles that KiCad truncates on load. It backs `batch_add_no_connect` with `pins` placing
flags where KiCad reads each pin.

## Provenance

SHA-256: `6063d24bd5b47dbc28977346fc4ed2376deaeef2092d2e5341002385ea69d0ce`

Drawn with Copperpour's `create_schematic` (A4) and `batch_place_components` against
KiCad's stock `Device` library: two `Device:R` parts (`10k`), `R1` at `(50.8, 50.8)`
rotation `0` and `R2` at `(76.2, 50.8)` rotation `90`. Resaved with
`kicad-cli sch upgrade --force` (KiCad 10.0.8).

Two hand edits were then made, the only ones: `R1`'s saved angle `0` -> `0.5` and `R2`'s
`90` -> `90.9`. KiCad cannot write fractional angles — resaving the sheet with `R1` at
`0.5` in KiCad 10.0.8 writes `R1` back at `0` — so the two edits are required to
reproduce sheets saved by earlier Copperpour releases (before #931 / #836) or other
tools.

A sheet with `R1` at `45` cannot be saved or loaded by KiCad (`kicad-cli` 10.0.8, 10.0.9,
and 11.0.0-rc1 all return `Failed to load schematic`), so the refusal cases (`45` degrees
and a repeated position record) remain in-test edits of this fixture.

## Cases and KiCad ERC points

| Part | Saved `(at ...)` | KiCad loaded angle | Pin 1 (ERC) | Pin 2 (ERC) |
|---|---|---|---|---|
| `R1` | `(50.8, 50.8, 0.5)` | `0` | `(50.8, 46.99)` | `(50.8, 54.61)` |
| `R2` | `(76.2, 50.8, 90.9)` | `90` | `(72.39, 50.8)` | `(80.01, 50.8)` |

## ERC before and after flagging

Checked with `kicad-cli sch erc --severity-all --format json` on KiCad 10.0.9 and
11.0.0-rc1 (same result on both):

- Fixture as saved: four `pin_not_connected` violations at the four pin coordinates above,
  and nothing else.
- After `batch_add_no_connect` with `pins` for `R1` and `R2` (with this fix): 0
  violations. Both saved angles stay `0.5` and `90.9`.
- Without this fix: flags land off-pin (for example `(50.7668, 46.9901)` and
  `(72.3905, 50.8598)`), and ERC keeps all four `pin_not_connected` violations while
  adding four `no_connect_dangling` violations.
