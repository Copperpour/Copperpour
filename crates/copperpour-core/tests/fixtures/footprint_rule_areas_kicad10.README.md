# Footprint rule-area fixtures

Three variants of `Capacitor_SMD.pretty/C_0603_1608Metric` written by KiCad 10.0.8's
own footprint writer (`pcbnew.PCB_IO_KICAD_SEXPR`), used to verify that
`set_footprint_rule_areas` produces KiCad 10's exact S-expression layout and clauses and
that `get_footprint_info` reads them back (#105).

## Provenance

All three were written on Linux (Ubuntu 24.04) with KiCad 10.0.8's `pcbnew` Python API:
`PCB_IO_KICAD_SEXPR().FootprintLoad` from `/usr/share/kicad/footprints/`
`Capacitor_SMD.pretty`, adding zero, one, or two `pcbnew.ZONE` rule areas, then
`FootprintSave`. Nothing was edited by hand.

| Fixture | Change made in KiCad | SHA-256 (first 16) |
|---|---|---|
| `footprint_rule_areas_source_kicad10.kicad_mod` | none (load and save) | `e42874fccfb0038c` |
| `footprint_rule_areas_antenna_kicad10.kicad_mod` | `*.Cu` rect `(-5,-2)..(5,-12)`, all 5 keepouts disallowed, `hatch full 0.5` | `3a8cd19016ad1c42` |
| `footprint_rule_areas_multi_kicad10.kicad_mod` | antenna zone plus `shield_keepout` on `F.Cu`+`F.SilkS`, `priority 2`, `hatch edge 0.5`, tracks+pours disallowed | `3335397cfd3ea9a0` |

## Oracle expectations

| Fixture | `rule_areas` count | Expected entries |
|---|---|---|
| `footprint_rule_areas_source_kicad10.kicad_mod` | 0 | none |
| `footprint_rule_areas_antenna_kicad10.kicad_mod` | 1 | 32 copper layers, empty `name`, `priority: 0`, `hatch: "full"`, `hatch_pitch_mm: 0.5`, all 5 keepouts `true`, 4 points |
| `footprint_rule_areas_multi_kicad10.kicad_mod` | 2 | antenna zone plus `name: "shield_keepout"`, `layers: ["F.Cu", "F.SilkS"]`, `priority: 2`, `hatch: "edge"`, `keepout_tracks: true`, `keepout_copper_pours: true`, others `false`, 5 points |

Notice that KiCad writes fresh random UUIDs on each `FootprintLoad`/`FootprintSave`; tests
compare files with UUIDs masked.

## Regenerating

```python
import os, sys, pcbnew

stock, out = sys.argv[1:3]
NAME = "C_0603_1608Metric"

def add_antenna(fp):
    z = pcbnew.ZONE(fp)
    z.SetIsRuleArea(True)
    z.SetLayerSet(pcbnew.LSET.AllCuMask())
    z.SetBorderDisplayStyle(pcbnew.ZONE_BORDER_DISPLAY_STYLE_DIAGONAL_FULL, pcbnew.FromMM(0.5), False)
    z.SetDoNotAllowTracks(True)
    z.SetDoNotAllowVias(True)
    z.SetDoNotAllowPads(True)
    z.SetDoNotAllowZoneFills(True)
    z.SetDoNotAllowFootprints(True)
    outline = z.Outline()
    idx = outline.NewOutline()
    for x, y in [(-5, -2), (5, -2), (5, -12), (-5, -12)]:
        outline.Append(pcbnew.FromMM(x), pcbnew.FromMM(y), idx)
    fp.Add(z)

def add_multi(fp):
    add_antenna(fp)
    z = pcbnew.ZONE(fp)
    z.SetIsRuleArea(True)
    z.SetZoneName("shield_keepout")
    z.SetAssignedPriority(2)
    lset = pcbnew.LSET()
    lset.AddLayer(pcbnew.F_Cu)
    lset.AddLayer(pcbnew.F_SilkS)
    z.SetLayerSet(lset)
    z.SetBorderDisplayStyle(pcbnew.ZONE_BORDER_DISPLAY_STYLE_DIAGONAL_EDGE, pcbnew.FromMM(0.5), False)
    z.SetDoNotAllowTracks(True)
    z.SetDoNotAllowVias(False)
    z.SetDoNotAllowPads(False)
    z.SetDoNotAllowZoneFills(True)
    z.SetDoNotAllowFootprints(False)
    outline = z.Outline()
    idx = outline.NewOutline()
    for x, y in [(-2, -1), (2, -1), (3, 0), (2, 1), (-2, 1)]:
        outline.Append(pcbnew.FromMM(x), pcbnew.FromMM(y), idx)
    fp.Add(z)

io = pcbnew.PCB_IO_KICAD_SEXPR()
for variant, fn in [("source", lambda fp: None), ("antenna", add_antenna), ("multi", add_multi)]:
    lib = os.path.join(out, f"{variant}.pretty")
    os.makedirs(lib, exist_ok=True)
    fp = io.FootprintLoad(stock, NAME, True)
    fn(fp)
    io.FootprintSave(lib, fp)
```
