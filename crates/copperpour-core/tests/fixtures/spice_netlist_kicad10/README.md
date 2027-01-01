# SPICE netlist fixtures (KiCad 10.0.9)

These files are SPICE netlists exported by `kicad-cli` 10.0.9 on Linux and committed
unchanged. Each file was generated with:

```text
kicad-cli sch export netlist --format spice --output <name>.spice <schematic>
```

`hierarchy.spicemodel` used `--format spicemodel` instead.

Paths in the Schematic column are relative to `crates/copperpour-core/tests/fixtures/`.

| File | Schematic | Case | SHA-256 |
|---|---|---|---|
| `worked_example.spice` | `worked_example_kicad10/after/worked_example.kicad_sch` | SW1, MK1, U1 have no model; six parts have one | `91236403cda3994f1e7e04369f124205a9fdab7649c6a7b9014b45a6e8c51692` |
| `flattened.spice` | `copy_symbol_flatten_kicad10.flattened.kicad_sch` | U5 to U8 have no model; diodes U1 to U4 have one that KiCad names `__U1` to `__U4` | `379f68428a03341375accf333ee9b6e351f6e9782ca7c754eda4199f300e7ba0` |
| `sparse.spice` | `layout_properties_kicad10/base-sim/sparse.kicad_sch` | R1 is excluded from simulation and is not written; R2 has a model | `658606cf5fb204a7fca81410c82b62dc4ae92f3705bb6a101112eec7155fbbf5` |
| `hierarchy.spicemodel` | `power_driver_priority_kicad10/hierarchy/ERC_same_name_local_global_power_port.kicad_sch` | U1 has no model; the `.subckt` has a port line for each `AAA_PORT` hierarchical label on the root and child sheets | `5224ef8ade85bd058623dc5e2825d65d99934be62bfc7e7bdd10922ef7c36cc5` |

## Tests using these fixtures

- `a_spice_netlist_lists_the_parts_without_a_model` in
  `crates/copperpour-tools-schematic/src/tools/sch_export.rs` reads all four files
  through a fake `kicad-cli` to check `generate_netlist`.
- `a_spice_export_lists_the_parts_without_a_model` in
  `crates/copperpour-tools-pcb/src/tools/pcb_export.rs` (via `netlist_export_tests`) uses
  `worked_example.spice` to check `export_netlist`.
