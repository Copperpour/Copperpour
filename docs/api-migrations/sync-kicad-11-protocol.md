### Vendored KiCad IPC protocol synced to `11.0.0-rc1` (minor release)

The vendored KiCad IPC protocol snapshot is now synced to KiCad `11.0.0-rc1`
(`119962927dfe431dd4f1f5cd3bd637b726817410`), replacing the `10.0.8` base snapshot and
all 16 `[newer]` excerpt files. Callers should expect these observable changes:

- **KiCad 11 `AS_INTERNAL_ERROR` (status 9):** Live IPC tools (such as
  `add_drc_exclusion` and other tools that report KiCad API statuses) now decode status
  9 as `AS_INTERNAL_ERROR` instead of an unknown status code decode error. Because an
  internal error does not prove that nothing changed, IPC tools that emit a `recovery`
  object report `mutation_outcome: "unknown"` with `retry_safe: false`.
  `add_drc_exclusion` continues returning `error.kind: "handler_error"` without a
  `recovery` object, now with message
  `KiCad IPC error: <reason> (AS_INTERNAL_ERROR). The project is unchanged.`.
- **KiCad 11 ellipse refusals:** `move_component`, `rotate_component`,
  `set_component_placements`, and `transform_pcb_items` now decode KiCad 11 `Ellipse` and
  `EllipseArc` graphics natively and still refuse to move or rotate them, with an
  explicit message: `cannot move or rotate footprint '<ref>': it contains an ellipse
  graphic; make the change in KiCad` for footprints, or `Copperpour cannot move or rotate
  an ellipse graphic; move it in KiCad` for board graphics. A graphic with missing
  geometry still refuses with `Copperpour cannot read its geometry; move it in KiCad`.
- **Removed schematic selection type:** `get_editor_selection` no longer accepts the
  removed `kiapi.schematic.types.Line` message; KiCad 11 sends
  `kiapi.schematic.types.SchematicLine` (already handled), and KiCad 10 does not report
  schematic selection identities.
- **Footprint graphic listing for KiCad 11 ellipses:** `list_board_footprint_graphics`
  previously skipped KiCad 11 `Ellipse` and `EllipseArc` graphics because their geometry
  could not be decoded; it now reports them with `kind: "ellipse"` or `"ellipse_arc"`,
  `points: [center]`, and `editable: false`. `delete_graphics` continues grouping KiCad
  11 ellipses under `"shape"` in both live and file modes.
- **KiCad 10 post-machined vias and pads:** KiCad 11 `PostMachiningProperties`
  (`Distance` and `Angle` submessages) now decode natively, while KiCad 10's `int32`
  varint `size`, `depth`, and `angle` fields are bridged on decode and preserved on
  write. Behavior for KiCad 10 callers of `query_pcb_items`, `query_vias`, `move_via`,
  `move_component`, `copy_routing_pattern`, `repeat_layout`, and `apply_copper` is
  unchanged.
- **KiCad 11 fields in footprint refresh:** `update_footprints_from_library` and PCB sync
  now carry over footprint `height`, `exclude_from_simulation` (unless fabrication
  attributes are reset), and per-pad `custom_properties` and simulation roles when the
  pad remains. Removing a pad with those KiCad 11 fields, conflicting duplicates across
  pads sharing a number (including default vs non-default values), placed `Body3D`
  extrusion bodies, pads with KiCad 11 `custom_shapes` metadata, or placed
  fields/graphics/texts/text boxes/reference points/zones with KiCad 11 custom properties,
  line endings, or custom-pad-shape options is refused before writing.
