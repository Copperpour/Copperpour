### `update_pcb_from_schematic` adds footprints with their rule areas and reads them back (minor release)

The v0.19.0 note
[Typed placement and the library refresh carry rule areas inside footprints](../API_MIGRATIONS.md#typed-placement-and-the-library-refresh-carry-rule-areas-inside-footprints-minor-release)
listed `update_pcb_from_schematic`, but a footprint the sync added had no rule areas, and
the answer did not say so. An addition now carries them, on the front and unrotated.
Unlike placement, which sends every copper layer the library names, the sync keeps only
the library's copper layers that the board has, as the library refresh does; a front-only
keepout stays on the front. An apply that adds a footprint with a rule area reads the
board's copper layer count first.

Staging now counts each added footprint's rule areas as part of its box, so a keepout that
reaches past the courtyard, such as an antenna keepout, is staged clear of the board and of
the other staged parts. Such a footprint takes more room in the staging columns than
before, and a plan can now be refused with `staging_out_of_range` because of its rule
areas.

After an apply, the sync compares the rule areas of each footprint it added, updated or
replaced with those it sent. A footprint whose rule areas KiCad did not keep gets a
`board_readback_differs` diagnostic and is left out of the applied counts, so the outcome
is `partial`, or `uncertain` when another part of the readback could not be checked;
inspect the footprint before relying on it. A footprint whose rule areas cannot be read
back is left unverified, as one with an unreadable pad is.

KiCad drops the repeated last point of a library rule-area outline that ends where it
starts. Outlines are compared without that point, so a repeated closing point alone gives
the sync no `board_readback_differs` diagnostic, and `update_footprints_from_library` no
longer plans a rule-area change for it or reports an uncertain readback.
