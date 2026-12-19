### `update_footprints_from_library` ignores child lock flags on library refresh (patch release)

In KiCad 10, a pad inside a locked footprint inherits its parent footprint's lock state,
so KiCad's IPC `GetItems` response reports `LS_LOCKED` on every pad of a locked footprint
even though the saved `.kicad_pcb` locks only the footprint itself. Before,
`update_footprints_from_library` normalized child lock flags only on `BoardGraphicShape`
and `ReferencePoint`, so refreshing any locked footprint planned a spurious `pads` change
and failed post-commit readback with `mutation_outcome_uncertain` (and dry runs on
footprints with individually locked child user text, custom fields, or rule-area zones
planned spurious changes in `graphics`, `metadata`, or `rule_areas`).

Now `update_footprints_from_library` also normalizes child lock flags on `Pad`, custom
pad `custom_shapes`, `Zone` (rule areas), `Field` (custom properties), and `BoardText`
(`fp_text user`) when comparing library definitions and verifying readback.
`FootprintInstance.locked` is still preserved across the refresh and verified in
post-commit readback. `update_pcb_from_schematic` also ignores child lock flags when
comparing footprint rule areas.

The `plan_revision` tag advances from `v4` to `v5`, so any `plan_revision` from an
earlier build is rejected as `stale_plan_revision` (`status: "conflict"`). Re-run a dry
run to obtain a fresh `plan_revision`.

Validation note: inherited `Pad.locked = LS_LOCKED` on locked footprints and clean apply
+ convergence + DRC parity were observed on KiCad 10.0.8 (Linux). KiCad 10.0.9 and Windows
remain unobserved.
