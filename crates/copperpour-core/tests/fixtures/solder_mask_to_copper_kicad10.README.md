# Solder mask to copper clearance fixture

`solder_mask_to_copper_kicad10.kicad_pcb` and `.kicad_pro` were saved by KiCad 10.0.8's
`pcbnew` Python API, by `solder_mask_to_copper_kicad10.generate.py`:

```sh
python3 solder_mask_to_copper_kicad10.generate.py <output directory>
```

One `R_0402_1005Metric` resistor from KiCad's library with both pads on net A, and a
0.2 mm track on net B, 0.1 mm from them. The mask expansion is 0, and the project's
`board.design_settings.rules.solder_mask_to_copper_clearance` is 0.2 mm. KiCad 10.0.8's
DRC reports `solder_mask_bridge` for both pads; with the value at 0 it reports none.
UUIDs differ on every run.
