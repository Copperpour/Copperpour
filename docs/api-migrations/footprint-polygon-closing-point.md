### Footprint polygons keep a repeated closing point in placement and refreshes (patch release)

A footprint polygon whose last point repeats its first (892 of KiCad 10.0.8's stock
footprints have one) now reaches KiCad with that point in `place_component`,
`duplicate_component`, `update_footprints_from_library`, `update_pcb_from_schematic`'s add
and replace, and `repair_corrupted_footprints`. Before, KiCad's API dropped it, so the
saved board had one point fewer than the library and KiCad's DRC reported
`lib_footprint_mismatch` for the footprint. The polygon is sent as an open outline with
every point; the saved `fp_poly` is the one KiCad writes for the library footprint, and it
stays filled. `import_svg_logo` builds its live board polygons the same way, so an outline
there that repeats its first point keeps it too; board graphics have no library to match,
so nothing else changes.

A custom pad's polygon primitive that repeats its first point still loses it: the point is
dropped when the pad is read from the library, before it is sent. A footprint with such a
pad (of the stock footprints, `Package_DFN_QFN:Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm`) still
differs from its library after placement.

#### The reply says when DRC sees the change

Until the board is saved and reopened, KiCad holds such a polygon as an open outline, and
its parity check (`SHAPE_LINE_CHAIN::CompareGeometry`) still tells it apart from the
library's closed one. So the PCB Editor's DRC may report `lib_footprint_mismatch` for the
footprint until then; `kicad-cli pcb drc` on the saved board reports nothing. A reply that
sent such a footprint says so in a diagnostic with the code
`lib_footprint_mismatch_until_reopen` that names the footprint:

| Tool | Where the note is |
|---|---|
| `update_footprints_from_library` | `diagnostics` of an apply, and of an uncertain reply after KiCad acknowledged the commit, one per footprint, with `reference` |
| `update_pcb_from_schematic` | `diagnostics` of an apply, one for every such footprint, with `references` |
| `repair_corrupted_footprints` | `diagnostics` of an apply, one per footprint, with `reference` |
| `place_component`, `duplicate_component` | a new `diagnostics` list, present only with the note |

A dry run, a noop and a footprint without such a polygon carry no note. The refresh's
uncertain replies (`commit_acknowledged`, `verified_footprints`) now always have a
`diagnostics` list, empty unless KiCad acknowledged the commit. Callers that treat
any entry in `diagnostics` as a failure should let this code through: the footprint was
placed or updated. Save the board, reopen it, then run DRC.

#### Footprints refreshed before this release

This tool plans no change for a footprint refreshed before this release, so use KiCad's
Update Footprints from Library to restore the point. This tool restores it only when it
rewrites the footprint for another change.
