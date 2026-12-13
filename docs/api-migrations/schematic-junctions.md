### `list_schematic_junctions` lists junction dots, and `find_orphan_items` reports one on no wire (minor release)

A new tool in `sch_analysis`
([#1446](https://github.com/Copperpour/Copperpour/issues/1446)) takes `schematic` and
returns `count` and `junctions`, each with `x`, `y` and `uuid`, the identifier
`batch_delete` takes. `find_orphan_items` also reports a junction dot that no wire or bus
reaches, as `floating_junction` with its `x`, `y` and `uuid`, and counts it in
`orphan_count`. A caller that reads `orphans` by `type` sees the new type; a sheet that
carries such a dot no longer comes back with no orphans.
