### Pads without a hole written over IPC get KiCad's drill layers (patch release)

`place_component`, `place_component_array`, `duplicate_component`,
`update_pcb_from_schematic`, `update_footprints_from_library` and
`repair_corrupted_footprints` write a library footprint over live KiCad IPC.
They sent a pad without a hole, such as an SMD or connector pad, with no drill,
so KiCad set the pad's layer from an undefined drill start layer (#1129).
`get_component_pads` read such a pad back with `drill.start_layer` and
`drill.end_layer` as `Unknown`, and KiCad's GUI DRC could crash on it. They now
send a zero-size drill from F.Cu to B.Cu, as KiCad holds it, and
`get_component_pads` reads F.Cu to B.Cu back, or B.Cu to F.Cu on a footprint
placed on the back.

If a board in an open PCB Editor already holds pads an earlier version wrote this
way, save it and reload it before running GUI DRC. KiCad rebuilds the pads'
layers from the file.
