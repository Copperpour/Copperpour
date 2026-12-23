### Footprints that match their library plan no change on KiCad 11 (patch release)

`update_footprints_from_library` planned `graphics` or `metadata` changes on
KiCad 11 for footprints that already had their library's
([#1755](https://github.com/Copperpour/Copperpour/issues/1755)).

- **Rectangles:** KiCad 11 reports the corners of an upright footprint rectangle
  sorted, whatever the footprint's side and angle. The refresh now compares a
  rectangle whichever way its corners are given, as KiCad's library check does.
- **Texts and custom fields:** KiCad 11 rounds the position of a footprint's text
  when it loads a KiCad 10 board, by up to 3 nm at angles other than 0°, 90°, 180°
  and 270°. The refresh now takes a text within 3 nm of its place, on each axis,
  as being there.
- **Plan revision:** the planner tag goes from `footprint-refresh-plan-v6` to
  `footprint-refresh-plan-v7`. A dry-run `plan_revision` from an earlier build is
  refused as `stale_plan_revision` (`status: "conflict"`) before any write; rerun
  the dry run before applying.

A rectangle that differs in size or place, or a text moved further than that, is
planned as before. Arguments and response fields do not change.
