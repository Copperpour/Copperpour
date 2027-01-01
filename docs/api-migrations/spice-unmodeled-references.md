### `generate_netlist` and `export_netlist` add `unmodeled_references` (minor release)

For `format: "spice"` and `format: "spicemodel"` (in any letter case),
`generate_netlist` and `export_netlist` now include `unmodeled_references` in the JSON
reply. It lists the references KiCad wrote without a simulation model, in the order KiCad
wrote them, or an empty list when every part has a model. The export still succeeds and
the netlist file is unchanged.

When `unmodeled_references` is non-empty, give each listed part a simulation model or
exclude it from simulation. Other formats, including `ipc`, keep their existing reply
unchanged.

If `kicad-cli` exits 0 but the written SPICE netlist cannot be read, both tools now fail
with `handler_error` instead of reporting success.

Two unannotated parts that share a reference such as `U?` appear only once, because KiCad
numbers the second model name (`U? __U?#1`) and warns that the schematic needs annotation.
