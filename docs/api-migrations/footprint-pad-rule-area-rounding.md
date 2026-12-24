### Footprint pads and rule areas match after KiCad rounding (patch release)

`update_footprints_from_library` planned false `pads` and `rule_areas` changes for
footprints placed at angles that are not multiples of 90 degrees
([#1811](https://github.com/Copperpour/Copperpour/issues/1811)). On KiCad 11, applying
a false `pads` change could also end as `mutation_outcome_uncertain` because KiCad holds
the pad 1 nm from the position sent.

- **Pads:** KiCad stores pad positions in whole nanometres in the footprint's frame when
  saving (KiCad 10 and 11) and in memory on KiCad 11. Both planning and post-apply
  readback now accept a footprint's pads where the library puts them or where up to 10
  of KiCad's own roundings leave them. Saving and reopening a board is one rounding on
  KiCad 10 and two on KiCad 11, each of at most 1 nm per axis.
- **Rule areas (KiCad 11):** when KiCad 11 loads a KiCad 10 board, it converts rule-area
  corners into the footprint's frame with the same rounding. Planning now compares
  KiCad 11 rule areas after that rounding, while post-apply readback stays exact.
- **Limits:** a pad that KiCad has moved more than 10 nm from its library place, by many
  saves near a right angle, is planned again. False changes can also still be planned for
  a footprint turned more than once in KiCad 10 through angles that are not multiples of
  90 degrees.
- **Plan revision:** the planner tag changes from `footprint-refresh-plan-v8` to
  `footprint-refresh-plan-v9`. A dry-run `plan_revision` from an earlier build is refused
  as `stale_plan_revision` (`status: "conflict"`) before any write; rerun the dry run
  before applying.

What is sent to KiCad, tool arguments, and response fields do not change.
