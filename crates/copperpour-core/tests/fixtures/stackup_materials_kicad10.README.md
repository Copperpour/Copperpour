# Mask and silkscreen materials on both sides

KiCad 10.0.8 on Linux saved `stackup_materials_kicad10.kicad_pcb`. To reproduce:

1. Copy `netclass_diff_pair_kicad10.kicad_pcb` to `stackup_materials_kicad10.kicad_pcb`.
2. Call `set_board_stackup` on the closed copy with these arguments:

   ```json
   {
     "board": "stackup_materials_kicad10.kicad_pcb",
     "copper_layers": [{"thickness_mm": 0.035}, {"thickness_mm": 0.035}],
     "dielectrics": [{"type": "core", "thickness_mm": 1.51}],
     "solder_mask": {"material": "Dry Film"},
     "silkscreen": {"material": "Direct Printing"}
   }
   ```

3. Run `kicad-cli pcb upgrade --force stackup_materials_kicad10.kicad_pcb`.

The resave kept the file byte for byte. Both masks have εr 3.3 and loss tangent
0. Both silkscreens have the requested material and neither electrical property.

SHA-256: `54b973cb641f22aaa42cc901fe7852b283ab35602b9ac2088c1d9aa9ea98f4ea`
