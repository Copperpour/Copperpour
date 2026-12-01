### `create_footprint` and `edit_footprint_pad` gain `drill_offset` (minor release)

Both tools now accept a `drill_offset` argument, KiCad's pad-local drill
offset that the file format nests inside the pad's `(drill …)` child
(Copperpour #57):

- `create_footprint` takes `drill_offset: {x, y}` in millimetres on a pad
  that also has `drill`, on `thru_hole` and `np_thru_hole` pads only.
- `edit_footprint_pad` distinguishes three intentions: omitting
  `drill_offset` preserves the saved offset, an `{x, y}` object sets or
  replaces it, and the string `"none"` removes it.

The offset moves the copper pad shape away from the hole: the hole stays at
the pad's position, matching KiCad's own semantics (the offset of the pad
shape centre from the hole centre). It is expressed in pad-local axes and
rotates with the pad. A set or replace must keep the hole within the pad
shape, checked per axis, the same fit rule the drill dimensions already
follow.

Two offsets are deliberately not propagated, consistent with the existing
drill-dimension behavior: an edit that changes only the pad size without
`drill_offset` can leave a saved offset pointing at a too-small shape (the
call still succeeds), and courtyard and silkscreen derivation ignore the
offset's copper displacement.

Callers can observe these changes:

- `get_footprint_info(include_pads=true)` and `get_component_pads` now
  report each saved drill offset as `pads[].drill.offset` (`{x, y}`, null
  when the pad has none); `get_footprint_info` also sets `"source": "file"`
  on the response, marking every pad field as read from the saved file.
- `edit_footprint_pad` reports the moved offset as `drill_offset` with its
  `previous` and `current` value, like the other reported edits.
- An `edit_footprint_pad` drill edit no longer refuses a pad whose saved
  drill carries an offset; it preserves that offset (or clears or replaces
  it, per the argument). Previously such a call failed with
  `invalid_argument` on field `shape`.
- Drill refusals in `edit_footprint_pad` now name the offending argument as
  the error `field` (`drill`, or `drill_offset` for offset refusals) instead
  of reporting every pad-block refusal under `shape`. A `drill_offset` edit
  on a pad whose saved drill names no size (an SMD pad's shape offset, which
  KiCad also nests in the drill) is refused with field `drill_offset` and a
  message saying the pad is not drilled; moving or clearing such an offset
  is not supported yet.
- The pad's shape offset is reported the same way whatever answers the read,
  in both places it can appear: saved reads fill `pads[].copper_layers[].offset`
  from the saved `(drill … (offset …))` clause, and live reads fill
  `pads[].drill.offset` from the pad-stack message's copper layers when every
  layer carries the same offset (KiCad keeps one offset per pad and writes it
  on each copper-layer entry; its drill object carries none, and the offset
  already shows on each `copper_layers[].offset`). KiCad's pad-stack
  serializer packs an absent offset as `{0, 0}` on the copper layers, so a
  live read reports a pad without an offset as null in both fields, the same
  shape a saved read gives a pad whose file names no offset.
