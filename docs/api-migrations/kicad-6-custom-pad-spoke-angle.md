### Custom pads from KiCad 6 and older footprints keep KiCad's 90° spoke angle (patch release)

In a footprint file of format 20211014 (KiCad 6) or older, KiCad gives a custom
pad without a `thermal_bridge_angle` a thermal spoke angle of 90°, whatever its
anchor. The tools that build a footprint from its library over KiCad's API sent
45° for such a pad with a circle anchor or no `options`, which turned its spokes
in a zone. They now send 90°
([#1764](https://github.com/Copperpour/Copperpour/issues/1764)).

- **Changed:** live placement (`place_component`, `place_component_array`),
  footprints `update_pcb_from_schematic` adds or replaces,
  `update_footprints_from_library` and `repair_corrupted_footprints`.
- **Refresh:** `update_footprints_from_library` compares with 90° too, so it
  plans a pad change for a footprint placed with 45° and none for one that
  already has 90°. It still skips a footprint file with a `tedit`, which KiCad 6
  itself always writes, as does a replacement by `update_pcb_from_schematic`.
- **Unchanged:** pads that state an angle, other pad shapes, custom pads with a
  rect anchor, files of format 20211015 or later, and footprints written to a
  closed board file.
- **Plan revision:** `update_footprints_from_library` bumps its planner tag
  from `footprint-refresh-plan-v5` to `footprint-refresh-plan-v6`. A dry-run
  `plan_revision` from an earlier build is refused as `stale_plan_revision`
  (`status: "conflict"`) before any write; rerun the dry run before applying.

Any pending `update_footprints_from_library` dry-run plan from an earlier build
must be rerun; no other call needs to change.
