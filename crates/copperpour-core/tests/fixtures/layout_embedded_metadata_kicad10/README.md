# Embedded symbol metadata exports

Build the baseline with Copperpour's served tools. Create one passive pin on
`Witness:Probe` with `create_symbol`, set its description to `Fixture description`,
keywords to `fixture keyword`, and footprint filters to `["Test_A*"]`. Register
the library locally, create `embedded_metadata.kicad_sch` and place `U1` at
`(101.6, 76.2)`. No external library is needed to export the saved fixture.

Copy the baseline into each candidate directory. Change only the named library
property with `set_symbol_properties`, then re-embed `U1` with
`update_symbols_from_library`, which keeps the placed fields.

| Copy | New embedded value | Native netlist difference |
| --- | --- | --- |
| `description` | `Revised embedded description` | Component `libsource` description and the library part's description and Description field |
| `keywords` | `revised keyword` | Component `ki_keywords` property |
| `filters` | `["Test_B*"]` | Component `ki_fp_filters` property and library part's footprint-filter list |

Resave as `embedded_metadata.kicad_sch` using `kicad-cli sch upgrade --force`
on KiCad 10.0.8. The first save creates a UUID for the placed pin; the committed
files resave byte-identically on 10.0.6 and 10.0.8. On both versions,
`kicad-cli sch export netlist --format kicadxml` and `--format kicadsexpr` on
the committed bytes show only the named changes outside source and date.
The BOM (`sch export bom --fields Reference,Value,Footprint,Datasheet,Description
--labels Reference,Value,Footprint,Datasheet,Description --group-by ""`) is
unchanged, with `Fixture description` and an empty Footprint for `U1`.

The PCB reader skips the embedded description and keeps the placed field map.
It stores keywords in the component's property map, but the updater does not
copy them to the footprint. The updater uses the `ki_fp_filters` property for
the footprint's filter metadata, not for its assigned footprint identity.

SHA-256 of `embedded_metadata.kicad_sch` in each directory:

```text
83199c211a21f5e5f56f1e4431283250ba68987d305195faa9796a5f7d757f5e  baseline
3c493b5c3edc55163cce7845568128d61b1aa2ff8214e9de4d691bd44bf84133  description
2c7de7796f3ebbaba0cf9a5cff037cc503c923358d734f40af0c1de41f0044aa  keywords
1204be97bb4dca88cb3b9b83b08799be5cb9bd61fa1758a89681008403c35c0b  filters
```
