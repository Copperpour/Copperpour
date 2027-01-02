### Schematic net tools can read the open schematic (minor release)

Issue #1883. `get_net_connections`, `get_pin_connections`, `get_pin_net_name`,
`get_component_nets`, and `get_net_components` accept optional `live_schematic` (default
`false`). It requires `scope: "project"` (otherwise `invalid_argument`), reads KiCad 11's
netlist of the open schematic (Schematic Editor or `kicad-cli api-server`) for the whole
project including unsaved changes, saves nothing, and needs no `kicad-cli`. Rows match
`scope: "project"` on the saved project: net names are plain (such as `/VPP/MCLR`), a pin
shared across units is listed once, and a non-null `pad` still means a KiCad 11 pin map
placed the pin on that pad. `source` is `ipc`, `sources` has `schematic` and `netlist` set
to `ipc`, and `source_evidence` is included. It never falls back to the saved file: KiCad
10 returns `unsupported_capability`, an unopened project returns `wrong_document`, a busy
or loading KiCad returns `plan_blocked`, and a listed sheet or pin gone before the sheets
are read returns `conflict` (retry). Other edits between the netlist and sheet reads are
not detected. `through_prefixes` with `live_schematic` returns `invalid_argument`;
`find_single_pin_nets` has no `live_schematic`. Observed on KiCad 11.0.0-rc1 on Linux, a
symbol pin gets `pad: null` when its footprint is in the project or global library table,
no pin map names it, and the footprint has pads but none with that pin number (KiCad's
export omits it); if the footprint is not found or cannot be read, `pad` is omitted like a
normal pin, so a missing `pad` key does not prove the pad exists. A net with no component
pin (such as a label alone) returns no pins instead of `stale_target`, and changes inside
another API client's open commit are omitted until it ends.

Without `live_schematic`, `source` stays `saved_kicad_netlist` and existing calls are
unchanged.
