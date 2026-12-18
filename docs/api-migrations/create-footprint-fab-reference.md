### `create_footprint` adds a fabrication reference by default (minor release)

With pads, `create_footprint` now centres one `${REFERENCE}` user text on the
fabrication outline. It follows the outline's layer, with mirrored text on B.Fab.
The Reference field stays on silkscreen. A footprint without pads gets no fabrication
outline or user text.

If you already add a fabrication reference, pass `fab_reference: false` to keep the
previous output. The default text is 1 × 1 mm with a 0.15 mm stroke and may extend
beyond a small outline. To resize it, get its `item_id` from `get_footprint_info`
with `include_graphics: true` and use `set_footprint_graphics` in `replace` mode.
