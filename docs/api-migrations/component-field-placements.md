### `get_schematic_component` adds `field_placements` with `verbose` (minor release)

With the new optional `verbose: true`, each entry of `units` in
`get_schematic_component`'s response holds `field_placements`, keyed by field name, with
the keys `edit_schematic_component` already reports: `x`, `y`, `rotation`,
`drawn_orientation`, `hide`, `size`, `width`, `justify`, `bold` and `italic`. A caller can
read where a field's text sits without calling an edit tool first. All of these but
`drawn_orientation` can be passed back in `field_placements`. Without `verbose` the
response is as before.

In every schematic component response that holds `field_placements`, `hide` is now true
for a field hidden by `hide` or `(hide)` in its `(effects …)`, as older files have it; it
was reported as shown. `edit_schematic_component` and `batch_edit_schematic_components` do
not remove that form, so `hide: false` on such a field now refuses the whole call with
`stale_target` and writes nothing, where the field was reported shown and stayed hidden.
Save the sheet in KiCad 10 first.
