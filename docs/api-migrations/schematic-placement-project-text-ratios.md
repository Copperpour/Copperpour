### Schematic layout tools follow the project's text ratios (minor release)

These tools placed labels, pin names and pin numbers at KiCad's default spacing. They now
use the owning project's `text_offset_ratio` and `label_size_ratio` (Schematic Setup >
Formatting), as `check_schematic_overlaps` does:

- `compare_schematic_layout`
- `connect_to_net`, `connect_pins`, `batch_connect_pins`, `add_schematic_connection` and
  `move_connected`
- `add_power_symbol` and `batch_add_power_symbol`, and `apply_template` for the power
  flags it places
- `autoplace_schematic_fields`, and `add_schematic_component`, `batch_place_components`
  and `rotate_schematic_component` with `autoplace_fields: true`
- `plan_schematic_cleanup`, `apply_schematic_cleanup` and
  `exchange_schematic_wires_and_labels`
- `preview_block_placement` and `preview_block_order`

In a project that changes the ratios, scores, reported overlaps, routes, power symbol
directions and field positions can differ from before. They do not at KiCad's defaults.

`compare_schematic_layout` now returns `text_ratios`, with the ratios used and their
`source`. It measures `schematic` and `baseline` at the ratios of the project that owns
`schematic`, so a baseline kept outside the project compares like for like. The other
tools return `text_ratios` only when its `source` is `assumed_defaults`: the project could
not be determined or read, and `reason` says which. `apply_template` gives it in the
flag's entry of `power_flags_placed`. Fix the project before relying on their clearance of
labels or pin text. `preview_block_order` blocks on such a project, as before.

`apply_schematic_cleanup` also refuses with `conflict` when the ratios changed since the
preview; run `plan_schematic_cleanup` again. `preview_block_order` no longer blocks with
`project_label_ratios_not_measured`. Arguments are unchanged.
