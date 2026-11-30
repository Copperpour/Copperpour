# Replace component field update fixture

A project for `replace_component`'s `update_fields` (#994), checked against KiCad 10.0.8.

## Provenance

1. `Parts.kicad_sym`: KiCad 10.0.8's stock `Device:R` block, unchanged, and a copy of it
   named `RC0603_10K` (unit blocks renamed) with Value `10k`, Footprint
   `Resistor_SMD:R_0603_1608Metric`, Datasheet `https://example.com/rc0603.pdf`,
   Description `Thick film resistor 10k 1% 0603`, and a custom field `MPN`
   `RC0603FR-0710KL`, visible, at `(at 2.54 -3.81 0)` (a copy of the Description block).
   Resaved with `kicad-cli sym upgrade --force` until stable, LF.
2. `sym-lib-table`: registers `Parts` as `${KIPRJMOD}/Parts.kicad_sym`.
3. `fields.kicad_sch`: a new sheet from Copperpour's `create_schematic`, then
   `add_schematic_component` of `Parts:R` as R1 at (127, 101.6), 0°; R2 at (152.4, 101.6),
   90°; R3 at (177.8, 101.6), 90°; and R4 at (203.2, 101.6), 90° with `mirror: "x"`; and
   `edit_schematic_component` setting R2's `MPN` to `OLD-MPN`; resaved with
   `kicad-cli sch upgrade --force` until stable, LF. R1, R3 and R4 lack `MPN`, so they
   gain it: R3 shows the field offset through a rotation, R4 through a rotation and a
   mirror.
4. `fields.updated.kicad_sch`: `fields.kicad_sch` after `replace_component` of R1, R2,
   R3, then R4, with `new_lib_id: "Parts:RC0603_10K"` and
   `update_fields: ["Value", "Footprint", "Datasheet", "Description", "MPN"]`, LF.
   `kicad-cli sch upgrade --force` of it changed nothing.
5. `fields.change_symbols.kicad_sch`: `fields.kicad_sch` changed by KiCad 10.0.8's own
   dialog (Linux, the KiCad PPA build, 2026-11-30): in a project with a `fields.kicad_pro`,
   **Edit > Change Symbols…**, matching library identifier `Parts:R`, new library identifier
   `Parts:RC0603_10K`, Update Fields ticked: Value, Footprint, Datasheet, Description and
   MPN (Reference unticked); Update Options: only **Update field text**; **Change**, then
   **File > Save**. The test strips what the GUI save adds to any sheet (the project name
   `fields` in the instances, the root `sheet_instances` and `(embedded_fonts no)`); the
   rest equals `fields.updated.kicad_sch`.

SHA-256:

- `Parts.kicad_sym` `7ec1a2cfbf225b61cf3edf64e56ed6511ed9adcbb2aac27abd644800f87e9ccc`
- `fields.kicad_sch` `8eccd62ff1e5b6e469782f1cc557195497699bb1f44cfeee6bfe05185c484f5a`
- `fields.change_symbols.kicad_sch` `6ac649413cd25f143e09d2d44f3e85f17aca0ed2354b1ff9959fc6c1546b18b0`
- `fields.updated.kicad_sch` `2ed6c6909f9b508394d3efd861f9f7c6c29b91f20fb4aff35d4ee43e641b20f3`
- `sym-lib-table` `5e7b22f53f32b92b2b76b10363a3c86e5eff40619aaf962bfe7c272a29d6d52a`
