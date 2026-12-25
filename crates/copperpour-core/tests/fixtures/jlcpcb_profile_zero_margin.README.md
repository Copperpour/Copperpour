# Zero solder-mask margins, before and after KiCad 9's change

KiCad reads a pad's or footprint's own mask margin of 0 as "none, inherit" in
files up to version 20240201, and as 0 in later ones
(`pcb_io_kicad_sexpr_parser.cpp`: "In pre-9.0 files "0" meant inherit").

`jlcpcb_profile_zero_margin.generate.py` made all three boards, with kicad-cli
10.0.9:

```sh
python3 jlcpcb_profile_zero_margin.generate.py \
    /Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli
```

| File | What it is |
|---|---|
| `jlcpcb_profile_zero_margin.kicad_pcb` | the input, version 20240201, written by the script |
| `jlcpcb_profile_zero_margin_20240201_kicad10.kicad_pcb` | the input as `kicad-cli pcb upgrade` resaves it |
| `jlcpcb_profile_zero_margin_20240202_kicad10.kicad_pcb` | the same input marked version 20240202, resaved the same way |

The input is not a KiCad save because KiCad 5.1 to 8 leave a zero margin out of
the file (`if( aPad->GetLocalSolderMaskMargin() != 0 )`). Such zeros come from
other programs. What KiCad makes of them is in the resaves, which are the oracle.

The board's mask expansion is 0.05 mm. Each footprint has one pad:

| Footprint | Its margin | Its pad's margin | Expansion up to 20240201 | From 20240202 |
|---|---|---|---|---|
| `PAD_ZERO` | none | 0 | 0.05 | 0 |
| `FOOTPRINT_ZERO` | 0 | none | 0.05 | 0 |
| `PAD_ZERO_FOOTPRINT_SET` | 0.06 | 0 | 0.06 | 0 |
| `PAD_SET_FOOTPRINT_ZERO` | 0 | 0.06 | 0.06 | 0.06 |

KiCad writes the footprints in a different order on every run, with new UUIDs.
