### Footprint files saved by KiCad 11 are read and edited (patch release)

KiCad 11 saves a library footprint as `(kicad_footprint_lib (version …) …
(footprint "NAME" …))`. Copperpour refused such a file, or read no pads, fields
or models from it. These tools now take it:

- `set_footprint_metadata`, `set_footprint_graphics`, `set_footprint_models`,
  `set_footprint_rule_areas`, `edit_footprint_pad` and `rename_footprint` edit
  the footprint inside and keep the form the file has. KiCad 10 cannot load the
  new form, so a file in the older form is not converted.
- `get_footprint_info` and `create_3d_model` read it.
- `place_component`, `place_component_array`, `duplicate_component`,
  `add_mounting_hole`, `update_footprints_from_library`,
  `repair_corrupted_footprints` and `update_pcb_from_schematic` place, refresh
  or repair from it. A pre-6.0 `(module …)` footprint can be placed when
  `kicad-cli` is KiCad 11's.
- `upgrade_library` with KiCad 11's `kicad-cli` can compare and replace the
  footprints of a `.pretty` library, which KiCad 10 then cannot load.

Arguments and response fields do not change.
