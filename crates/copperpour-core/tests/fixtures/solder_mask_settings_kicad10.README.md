# Solder mask settings fixtures

`solder_mask_settings_kicad10.kicad_pcb` and
`solder_mask_settings_zero_kicad10.kicad_pcb` were saved by KiCad 10.0.8's
`pcbnew` Python API, by `solder_mask_settings_kicad10.generate.py`:

```sh
/Applications/KiCad/KiCad.app/Contents/Frameworks/Python.framework/Versions/Current/bin/python3 \
    solder_mask_settings_kicad10.generate.py <output directory>
```

Both are the same 2 x 1 cm, 2-layer board with one `R_0402_1005Metric`
resistor (R1) from KiCad's library. Only the Board Setup > Solder Mask/Paste
values differ, set through `BOARD_DESIGN_SETTINGS` before `BOARD::Save`. UUIDs
differ on every run.

| File | `m_SolderMaskExpansion` | `m_SolderMaskMinWidth` | `m_AllowSoldermaskBridgesInFPs` |
|---|---|---|---|
| `solder_mask_settings_kicad10.kicad_pcb` | 0.05 mm | 0.1 mm | true |
| `solder_mask_settings_zero_kicad10.kicad_pcb` | 0 | 0 | false |

They show how KiCad 10 writes the three values in `(setup …)`: in this order,
right after the stackup if there is one, with `(solder_mask_min_width …)` left
out when it is zero:

```text
	(setup
		(pad_to_mask_clearance 0.05)
		(solder_mask_min_width 0.1)
		(allow_soldermask_bridges_in_footprints yes)
```

```text
	(setup
		(pad_to_mask_clearance 0)
		(allow_soldermask_bridges_in_footprints no)
```
