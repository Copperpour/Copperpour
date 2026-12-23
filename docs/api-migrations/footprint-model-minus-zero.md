### Footprint 3D model comparison treats `-0` as `0` (patch release)

`update_footprints_from_library` planned a `models` change for footprints whose library
3D model contained `-0` in its vectors, such as the stock
`Connector_Coaxial:U.FL_Hirose_U.FL-R-SMT-1_Vertical` with `(rotate (xyz -0 -0 -0))`
([#1812](https://github.com/Copperpour/Copperpour/issues/1812)).

- **3D model comparison:** `Footprint3DModel` items are now decoded and re-encoded before
  comparing, so `-0` and `0` in offset, scale, and rotation are treated as equal. Any
  actual change to offset, scale, or rotation is still planned.
- **Plan revision:** the planner tag goes from `footprint-refresh-plan-v7` to
  `footprint-refresh-plan-v8`. A dry-run `plan_revision` from an earlier build is refused
  as `stale_plan_revision` (`status: "conflict"`) before any write; rerun the dry run
  before applying.

What is sent to KiCad, tool arguments, and response fields do not change.
