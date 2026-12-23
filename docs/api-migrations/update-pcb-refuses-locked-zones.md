### `update_pcb_from_schematic` refuses an update that would unlock a footprint's zone (patch release)

KiCad's API never sets or reads a zone's lock, so a footprint the sync updated came back
with every zone it owns unlocked: a locked rule area inside the footprint lost its lock
while the sync reported success
([#1832](https://github.com/Copperpour/Copperpour/issues/1832)). An update of a footprint
that owns a locked zone is now treated as one of a footprint that owns a group:

- it gets a `footprint_children_not_carried` diagnostic naming the footprint and how many
  locked zones it owns; its part is skipped, listed under `skipped_footprints`, and every
  other part is still synced, or, with nothing else to apply, the plan is a `conflict`;
- when only the footprint's sheet, footprint filters, symbol units or pad pins differ, it
  is left out with a `footprint_sheet_not_updated` note that refuses nothing.

Update such a footprint with KiCad's Update PCB from Schematic, which edits it in place,
or unlock the zone first. Arguments and response fields do not change.
