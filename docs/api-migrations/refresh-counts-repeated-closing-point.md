### `update_footprints_from_library` plans a polygon that lost its repeated closing point (patch release)

`update_footprints_from_library` compared footprint polygons without their repeated
closing point, so a board polygon of 3 points equalled a library polygon of 4 whose last
point repeats its first (#1288). It planned such a footprint as unchanged, while KiCad
10.0.8's library parity check counts every vertex first and reports
`lib_footprint_mismatch` for it. A board can hold such polygons when its footprints were
placed or refreshed by v0.18.0 or earlier (graphics, like a silkscreen pin-1 triangle), by
v0.19.0 or earlier (custom pad primitives), or moved live before #1326.

The refresh now counts the repeated point, as KiCad does, and still ignores where the loop
starts. A footprint whose graphic or custom pad polygon lost the point is planned as a
`graphics` or `pads` change; applying the plan sends the library outline with every point,
and KiCad keeps it. As after placement, the reply carries
`lib_footprint_mismatch_until_reopen`: KiCad holds the outline open until the board is
saved and reopened, so the PCB Editor's DRC can report the footprint until then. A dry run
on a board that has not changed can therefore report changes it did not report before.
Outlines of zones inside a footprint are compared as before.

A plan revision from an earlier dry run is refused before a commit with the
`stale_plan_revision` diagnostic, even where the board and libraries have not changed, so
an approval of the earlier plan cannot apply the new one. Run a fresh dry run and apply
its revision.
