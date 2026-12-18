### Query saved schematic connectivity across sheets (minor release)

`get_pin_connections`, `get_pin_net_name`, `get_component_nets`, `get_net_connections`,
`get_net_components` and `find_single_pin_nets` now accept `scope: "project"`. Omit
`scope` or pass `"sheet"` to keep the existing behavior and response format.

For project scope, save and annotate the hierarchy and pass its single root as
`schematic`. Each call runs `kicad-cli sch export netlist` afresh. Results identify
`scope`, `schematic` and `source: "saved_kicad_netlist"`. Unsaved edits are invisible.
A missing sheet, unresolved instance, failed export or incomplete sheet or pin
coverage returns an error instead of a partial answer.

Avoid saving while a query runs. Copperpour compares the saved sheets again before
returning the export result. If the contents differ, retry after the save finishes.
This check is not an atomic snapshot. It cannot detect edits reverted before it runs.

Use the annotated `reference` and `pin_number`, or KiCad's exact `net` name. For a
stacked pin such as `[2,5,8]`, query an individual number such as `5`, as in the
export. `/Left/LOCAL` and `/Right/LOCAL` are separate nets. If no exact name
matches, a bare name must identify one net. `ambiguous_target` lists the matching
names. Conflicting records for one sheet path list the projects, references and
units. For duplicate references to the same unit, reannotate the listed placements.
An absent net, component or pin returns `stale_target`.

Pin and net queries return `net` and `pins`. Each pin gives `reference`, `pin` and
`sheet_path`, the UUID path from the root to the sheet instance, or `null` for a pin
shared across sheets. `get_component_nets` gives the `net` on each pin.
`get_net_components` groups pins by reference under `components`. Use sheet scope
for coordinates and drawn labels.

Project `find_single_pin_nets` returns `single_pin_net_count` and `nets` with `net`,
`pin_count` and `pins`. It counts component pins across instances, excluding lone
pins marked `no_connect` by KiCad. Unmarked open pins still count, even when KiCad
generates an `unconnected-…` name. Sheet ports and power symbols do not count as
component pins. Label-only stubs have no exported pins and need a sheet query.
