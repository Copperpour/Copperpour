# A net KiCad's Update PCB removes ([#1249](https://github.com/Copperpour/Copperpour/issues/1249))

A three-resistor project before and after KiCad 10.0.8's Update PCB from
Schematic (10.0.8-10.0.8~ubuntu24.04.1, Linux), where one pad's old net leaves
the schematic.

## Files

- `t1224b.kicad_sch`: the changed schematic. Pin 1 of R1 is on `/B5`, and pin 1
  of R2 and R3 is on `/B6`. Each resistor is `Device:R` with
  `Resistor_SMD:R_0805_2012Metric`.
- `t1224b.kicad_pcb`: the board before the update. Pad 1 of R1 is on `/A5`, and
  pad 1 of R2 and R3 is on `/A6`. It has this copper:
  - a B.Cu track (`5570c215-cfab-4402-8c4f-c9532dd342d1`) on `/A5` from the
    centre of R1's pad 1, which is an F.Cu-only SMD pad, to a dangling end.
    KiCad does not connect the track to the pad, because the pad has no B.Cu
    copper.
  - three F.Cu tracks on `/A6` from R2's pad 1 to R3's pad 1.
- `t1224b.updated.kicad_pcb`: the same board after KiCad's Update PCB from
  Schematic (F8, then Update PCB) in the PCB editor, saved with Ctrl+S.
  KiCad's report reads "Reconnected R1 pin 1 from /A5 to /B5", "Reconnected
  R2 pin 1 from /A6 to /B6", "Reconnected R3 pin 1 from /A6 to /B6",
  "Removed unused net /A5." and "Removed unused net /A6.". The three R2–R3
  tracks are on `/B6`, and the B.Cu track is on no net (`(net "")`).

## How they were made

1. Copperpour's `create_project` and `add_schematic_component` made the
   schematic, and `connect_to_net` put pin 1 of R1 on `A5` and pin 1 of R2 and
   R3 on `A6`. KiCad's Update PCB placed the footprints on an empty board, and
   Ctrl+S saved it.
2. KiCad's `pcbnew` Python API (`LoadBoard`, `PCB_TRACK`, `SaveBoard`) placed
   R1–R3 at x = 100, 110 and 120 mm, y = 100 mm, and added the tracks.
3. Copperpour's `delete_schematic_net_label` and `add_schematic_net_label`
   moved the labels to `B5` and `B6` at the same points. Then
   `kicad-cli sch upgrade --force t1224b.kicad_sch` resaved the schematic.
   This is `t1224b.kicad_sch` and `t1224b.kicad_pcb`.
4. A copy of the project was opened in the KiCad 10.0.8 project manager, and
   its PCB editor ran Update PCB from Schematic and saved the board. That
   board is `t1224b.updated.kicad_pcb`.

No `.kicad_sch` or `.kicad_pcb` text was written by hand. The two boards
differ only in the nets of the four tracks and of the three changed pads, and
in the order KiCad saved the tracks.
