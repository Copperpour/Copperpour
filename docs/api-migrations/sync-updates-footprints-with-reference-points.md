### `update_pcb_from_schematic` updates footprints that own a reference point on KiCad 10.0.7+ (patch release)

`update_pcb_from_schematic` skipped every in-place update of a footprint that
owns a reference point, its `(point …)`, on every KiCad version: with a
`footprint_children_not_carried` conflict, or, when only its sheet differed,
with a `footprint_sheet_not_updated` note
([#1195](https://github.com/Copperpour/Copperpour/issues/1195)). 617 of KiCad
10.0.8's stock footprints own one, among them the DIP packages.

On KiCad 10.0.7 and later, KiCad's API lists a footprint's points and keeps
the ones an update sends, so the sync now updates such a footprint in place,
sending its points as KiCad lists them. Before 10.0.7 it is skipped as
before, and the message names the KiCad version. Still skipped on every
version:

- a footprint that owns a group or a variant; on KiCad 10.0.7+ its message no
  longer counts points;
- a footprint the schematic names differently, which the sync would replace
  with the new footprint and its points;
- a footprint whose points KiCad's item read does not list as the board KiCad
  writes has them; run the dry run again.

A skipped update leaves the rest of the plan to apply; with nothing else to
apply the plan is a conflict, or `noop` when only a sheet-only update was
left out.
