### Project-scope connectivity names symbol pins under KiCad 11 pin maps (minor release)

KiCad 11's netlist names the footprint pad, not the symbol pin, when a symbol has a
pin-to-pad map. `get_pin_connections`, `get_pin_net_name`, `get_component_nets`,
`get_net_connections`, `get_net_components` and `find_single_pin_nets` with
`scope: "project"` used to report that pad as `pin`, or refuse with `plan_blocked`
when the pads were not the symbol's pin numbers. Sheet scope and KiCad 10 projects are
unchanged.

- `pin` is now always the symbol pin, so `pin_number` queries take the same numbers as
  sheet scope. A row whose pad differs adds `pad`, the footprint pad from KiCad's
  netlist.
- Copperpour resolves each placed symbol's `pin_map_override` (named map, identity, the
  library map for its Footprint, delegation to unit 1, per-pin edits) as eeschema does
  for the default variant. The pads must still match the export exactly, otherwise the
  call returns `plan_blocked` saying the netlist pad coverage differs.
- An unknown pin map mode or a malformed edit or entry returns `malformed_file`. A
  Footprint field with a text variable on a symbol whose library maps pins per footprint
  returns `plan_blocked`, because its map cannot be known without KiCad.
- Several symbol pins mapped to one pad each get a row on that pad's net. If those pins
  are on different nets, the pad is shorted and every project-scope query on the
  schematic returns `plan_blocked` naming the repeated pad.
- `find_single_pin_nets` still counts exported pads, and its `pin_count` counts rows, so
  a net whose only pad serves two symbol pins is listed with `pin_count` 2.
