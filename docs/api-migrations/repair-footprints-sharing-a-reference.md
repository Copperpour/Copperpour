### `repair_corrupted_footprints` repairs footprints that share a reference (minor release)

Before, the repair looked up each corrupted footprint's library entry, position
and rotation by its reference. When two footprints on the board shared a
reference (`REF**` before annotation, or after a copy), it could rebuild one with
the other's data: its pads and drawing shapes at the other's place, or a
`signature_mismatch` against the other's library entry. After an apply, a
footprint that shared the reference could also fail the read-back check, so a
repair that had worked was reported as `mutation_outcome_uncertain`.

Each footprint is now rebuilt from its own placement and library entry, and the
read-back checks it by its KIID. The `live_summary_missing` diagnostic is gone:
the repair no longer reads footprint summaries separately. The `references`
argument still selects every footprint with a listed reference. The check for
groups the repair would drop now goes by KIID too: a corrupted footprint is
refused with `footprint_children_not_carried` when it owns a group itself, no
longer when another footprint with its reference does. When the board KiCad
writes cannot tell which footprint owns what (two footprints with one UUID, or
one without), every repair is refused with that code as before, naming no
`kiid`.

A footprint whose KIID another item on the board also has (another footprint,
a group, a track or any other item), or that KiCad lists without one or with
the nil KIID (a legacy `(tstamp 0)`), is now refused before anything is
written, with the new diagnostic `ambiguous_footprint_kiid`. KiCad writes a
repair to the item its KIID names, never to the nil one, and a hand-edited
board can load with duplicates. Run Tools > Repair Board in KiCad, which keeps
each footprint's KIID and gives the other items new ones, then retry; repair a
footprint with the nil KIID in KiCad's PCB editor.

Candidates and the diagnostics about one footprint, the note to reopen the board
for DRC included, now carry its `kiid` beside `reference`, so footprints that
share a reference can be told apart. Nothing is
removed; `reference_not_found` and `stale_plan_revision` name no footprint and
carry none.
