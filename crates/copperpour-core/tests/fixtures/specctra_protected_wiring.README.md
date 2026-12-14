# Specctra fixture with protected session wires (#1579)

`specctra_protected_wiring.kicad_pcb` is `specctra_two_resistors.kicad_pcb` with two
more copper layers (`In1.Cu`, `In2.Cu`), one of KiCad's stock BGA footprints and its
title-block date cleared. It was made and saved by KiCad 10.0.8's `pcbnew` API with
`specctra_protected_wiring.generate.py`, then re-saved with
`kicad-cli pcb upgrade --force`:

| Reference | Footprint | Position | Rotation | Nets |
|---|---|---|---|---|
| `U1` | `Package_BGA:BGA-24_8x8mm_Layout5x5_P1.0mm` | (95, 40) mm | 0° | `B5` `VCC`, `D5` `GND`, `E4` `VCC`, `E2` `GND` |

`U1` has 24 round 0.32 mm balls on a 1 mm pitch (a 5 x 5 grid without ball `A1`). The
four balls with a net are on its outer ring and none is a corner: `B5` and `D5` on the
east side, `E4` and `E2` on the south side. The other 20 balls have no net. The board
holds no track.

To regenerate on Linux (on macOS, set `KICAD_FOOTPRINT_DIR` and `KICAD_CLI` as the
script's docstring says):

```text
python3 -I specctra_protected_wiring.generate.py [FIXTURES_DIR [OUT_DIR]]
```

## Why Freerouting writes protected wires for it

The board is four-layer because on two signal layers Freerouting 2.6.0 turns the fanout
off for a ball grid of 16 or more round balls (`TwoLayerBga.java:45-59`,
`BallFields.java:18`; `router.fanout.two_layer_bga`, `no_fanout` by default,
`TwoLayerBga.java:81-97`, `DefaultSettings.java:252`), and its BGA escape runs inside
the fanout (`BatchFanout.java:194-208`). On four layers the fanout runs and `U1` is
detected as an area array (`BgaFootprintDetector.java:77-100, 223-248`: at least 9 SMD
pins, a pitch of at most 1.27 mm, 3 or more rows and columns; `:488-520`: 90 % of the
pins on one round or square padstack).
Each ball with a net on the outer ring gets a straight escape trace on `F.Cu`,
committed user-fixed (`BgaEscapeCommitter.java:209-259`; on by default,
`DefaultSettings.java:253`). Nothing in the router or the optimizer sets it back (a
user-fixed trace is not routable, `Trace.java:339-341`, so tail removal leaves it), and
the session writer marks a user-fixed wire `(type protect)` (`SesWriter.java:406-418`).
The balls without a net get no escape. Exit stubs place nothing here: the diagonal test
refuses round pads (`ExitStubs.java:1179`) and the resistors have fewer than 8 pins
(`ExitStubs.java:46`).

## Oracle

`specctra_protected_wiring.native-kicad-10.dsn` was exported from the saved board by
KiCad 10.0.8's `pcbnew.ExportSpecctraDSN(board, path)`. Only the absolute output path in
the root `(pcb ...)` identifier was normalized to `board.dsn`.

## Session

`specctra_protected_wiring.native-kicad-10.freerouting-2.6.0.ses` is Freerouting's
unedited output for that DSN. The Freerouting used is built from the source at tag
`v2.6.0` (`aa7d6c0a`) with its analytics, update check, MCP WebSocket endpoint and Google
Sheets API-key lookup left out, and nothing in its router, board or Specctra code changed;
the release jar was not run (jar SHA-256
`71491e71ab8b08d11f31bc5ec8358b038ee3a645f70c952658ee015abd230828`, OpenJDK
25.0.5.1, Ubuntu build 25.0.5.1+2-1-24.04.1-Ubuntu):

```text
java -Djava.awt.headless=true -jar freerouting-2.6.0.jar \
  -de specctra_protected_wiring.native-kicad-10.dsn \
  -do specctra_protected_wiring.native-kicad-10.freerouting-2.6.0.ses -mp 20
```

Its log has `BGA detector: identified component 'U1' (24 pins, pitch=1000.00 um,
lattice=ORTHOGONAL_GRID, rings=3)`, `BGA escape solver: generated 4/4 CPU escape
proposal(s) for U1.` and `BGA escape committer: committed 4/4 escapes (0 rejected by
DRC)`, and no routing fallback ran. The session holds 12 wires, 4 of them `(type
protect)`, and 3 vias; the protected wires are the escapes of `U1`'s four balls (`B5`
and `D5`, then `E4` and `E2`, each a 1.5 mm segment out of the ball grid). `E2`'s escape
ends unconnected: another wire joins `E2` to `D5`. It routes all 6 connections with no
clearance violation. The session is reproducible: two runs wrote the same session bytes
and the same DSN bytes (the board differs between runs only in the UUIDs KiCad
generates).

SHA-256 of the files kept here:

| File | SHA-256 |
|---|---|
| `specctra_protected_wiring.kicad_pcb` | `7a4e981342bc40ddb34af16ba0382a94f2cb0e11e7bdd0e46b0df2acc58f8320` |
| `specctra_protected_wiring.native-kicad-10.dsn` | `099fddd0e7b2e9afa96b7417749b652687b8711c7315a2f0fd1a0345371b1881` |
| `specctra_protected_wiring.native-kicad-10.freerouting-2.6.0.ses` | `d6262e5b55f39a9ad82d19b82093a1e7276b93f632f3d9c95fb8819e80e9543a` |
