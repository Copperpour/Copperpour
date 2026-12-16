### `set_footprint_graphics` writes user texts, and `get_footprint_info` lists them (minor release)

`set_footprint_graphics` accepts a `text` item beside its shapes:
`{"type": "text", "text": "+", "at": {"x": 1, "y": -2}}`, with optional `rotation`
(degrees), `font_size_mm` (`{"height", "width"}`) and `thickness_mm`; a new text defaults
them to 0, 1 × 1 mm and an eighth of the smaller glyph side. It is written as a user
text (`fp_text user`) with a new UUID, mirrored on a back layer. `append` adds texts on
`selector.layer`.

`selector.item_id` now also selects a user text, and the new `selector.text` selects the
one user text with exactly that text, for a text without an ID as in KiCad's own library
footprints. Both take `replace` and `delete` only, and refuse as `stale_target` when
nothing matches. Several matches by exact text return `ambiguous_target`, with each
candidate named by its item ID or, when it has none, its layer and `(at …)` position.
Duplicate item IDs still return `conflict`. A `replace` of one user text
with one `text` item takes the position and text from the item, and the rotation, glyph
size and thickness when the item gives them; it keeps the others and every other clause
the text had, such as its layer, ID, hide, justification, bold, italic and font face.
The old `render_cache` is dropped so KiCad can rebuild it. A one-for-one text
replacement refuses bare legacy keywords, such as `hide` or `unlocked` in `(at …)`,
as `invalid_argument` on `footprint_path`. Apply `upgrade_library` as below, then
inspect the footprint again. A KiCad 10 library upgrade can convert hidden `%R` user
text to a `Field4` property that `set_footprint_graphics` cannot select.

A layer selector still matches shapes only, so a layer `replace` or `delete` keeps every
text. A layer `replace` that includes a `text` item is now refused as
`invalid_argument` on `graphics`; append the text, or replace an existing text by
`item_id` or `text`. Reference and Value are never selected, in either the `(property …)`
or the older `(fp_text reference …)` / `(fp_text value …)` form. Move them with
`set_footprint_metadata`'s `field_placements`, which needs the `(property …)` form.
For an older footprint, pass its containing `.pretty` directory as `library_path` to
`upgrade_library`. Set `dry_run` to `false` to apply the upgrade (the default only
reports what would change), then retry `field_placements`.

With `include_graphics` or `graphics_layer`, `get_footprint_info` now lists each user
text in `graphics`, and counts it in `graphic_count`, as a `text` item with `layer`,
`text`, `at`, `rotation` (0 when the file gives none), `item_id`, and `font_size_mm` and
`thickness_mm` when the file has them, without `stroke_width_mm`. To write a listed text
back, drop `layer` and `item_id`, and select it by its `item_id`, or by its `text` when
`item_id` is null. If inspection lists an empty string with an ID, select it by that
ID and supply a nonempty `text` value in the replacement. Inspection can list a
whitespace-only text without an ID, but `selector.text` rejects blank text, so it
cannot select that item. A caller that expected only shapes in `graphics` should
filter on `type`. A user text missing its text or position is refused as
`invalid_argument` on `footprint_path` when graphics are requested.
