# Label-named bypass

Seed: `../../authoring_label_clearance_kicad10/amp_stage.kicad_sch` (SHA-256
`17f31bcbba8676226029cffdf3a518b5e93f092bb2f56148782f341155e21dc0`).
This was the smallest saved sheet on main with a capacitor and a stock IC with
supply, return, and signal pins on the same unit. Create `labelled_bypass.kicad_pro`
by copying `../../region_cleanup_kicad10/sparse/sparse.kicad_pro` and using
`rename_project` on that copy; only `meta.filename` changes.

In a disposable copy, use Copperpour's `batch_delete` to keep only MCP6001 U1 and
capacitor C2, and remove all original wires, junctions, and labels. Leave both
symbols at their original poses. Then use `batch_add_wire` and
`batch_add_schematic_net_label` for these local label branches:

| Pin | Pin tip (mm) | Label tip (mm) | Label | Rotation |
| --- | --- | --- | --- | --- |
| U1.5 (V+) | 124.46, 81.28 | 124.46, 30.48 | `+3V3` | 0 |
| U1.2 (V−) | 124.46, 96.52 | 124.46, 101.6 | `MB_GND` | 0 |
| U1.3 (signal input) | 119.38, 86.36 | 116.84, 86.36 | `+3V3` | 180 |
| C2.1 | 114.3, 64.77 | 114.3, 59.69 | `+3V3` | 180 |
| C2.2 | 114.3, 72.39 | 114.3, 74.93 | `MB_GND` | 180 |

Remove the four unplaced definitions from `lib_symbols`:
`Connector_Generic:Conn_01x04`, `Device:R`, `power:+3V3`, and `power:GND`.
Keep `Amplifier_Operational:MCP6001-OT` and `Device:C`. Rename the scratch sheet
and sidecar to `labelled_bypass`, then run:

```text
kicad-cli sch upgrade --force labelled_bypass.kicad_sch
```

KiCad 10.0.6 and 10.0.8 both produced SHA-256
`a6f90bdda00d09a9ddcfc554de17ba99ed108359110ee37270d5b47e854d5fa6`.
The fixture has only two placed symbols and their definitions. `U1.3` shares
`+3V3` so the signal-pin control tests the pin type independently of the net.
