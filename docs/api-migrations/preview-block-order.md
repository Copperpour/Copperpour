### Add `preview_block_order` (minor release)

Load `sch_readability` and call `preview_block_order` with a saved `schematic` path.
The tool reads that sheet and its project's page settings, and reports the sheet's
SHA-256 `revision`. It does not read unsaved editor changes, write a design file,
or run KiCad.

Select at least one block and at most 12 blocks and connectors in total.

- `blocks`: Each block has an `anchor` and `members`, using the same `{uuid, unit}`
  identities as `preview_block_placement`. Include the power symbols that are part of
  the block's local drawing. Supply `series_members` for any listed resistor whose
  open side acts as a port for a directly wired anchor pin. `note_uuids` lists
  placed `text` notes and `shape_uuids` lists placed shapes to carry. Text boxes
  can't be carried yet.
  `locked` fixes the block.
- `connectors`: Each signal connector has a `symbol` identity and may list its local
  `power_symbols`. Declare `role: "input"` or `"output"` when known. A passive pin can
  end a directed connection when the other end establishes its direction. All
  signal pins on a connector must agree on its side. `locked` fixes the connector.
- `feedback_links`: An optional list of observed directed links to exclude from
  column assignment. Specify `from` and `to` as `{symbol: {uuid, unit}, pin}` using
  the anchor pin even when the signal reaches it through a listed resistor. A
  declared feedback link remains connected and has the same route limit as other
  boundary links.

The tool reports the observed `edges`, `ignored_edges` and the saved-sheet
`comparison`. A plan lists `translations` only for nodes that move, each with
`offset_mm` and the `item_uuids` it carries. Each boundary in `routes` has
`from_symbol`, `to_symbol`, `replace_wire_uuids`, the retained taps and labels in
`attachments`, the new `segments_mm` and `new_junctions_mm`, `span_mm` and
`drawn_length_mm`. The drawing inside each node is translated as a unit. The
preview does not rearrange parts inside an anchor, so prepare that layout first.
Once the blocks fit on the page, `nodes` gives each node's `column_index` and its
before and after rectangles, also when routing then blocks the plan.

The first column stays in place and the later columns pack towards it. When a
block is locked, packing starts from the first column with a locked block, and
columns on both sides pack towards it. Locked connectors and the other nodes in
the starting column stay in place.

For a checked `improved` plan, the proposed offsets use a 2.54 mm grid, adjacent
columns leave at least 7.62 mm, and each drawn boundary run is at most 17.78 mm
in both span and length. `unchanged` returns no edits. A `blocked` response has
no plan and lists what prevented the preview. For example, an unassigned wire
attachment, unclear direction, locked connector or unresolved drawing bounds can
block placement. An invalid request or stale item identity returns a tool error.
