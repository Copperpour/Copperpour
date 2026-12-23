### `check_schematic_overlaps` reports free-text notes (minor release)

`check_schematic_overlaps` and `check_placement` used to leave a sheet's free-text notes
out, so a note drawn over a label, a part or another note reported clean. Both now
compare each top-level note's ink, measured as `get_schematic_layout` measures it with
`include_notes`:

- A note over another note, a label's or a visible field's text, or a symbol's body is a
  `text_overlap`. The note is the side `{"kind": "note", "uuid", "text"}`; `uuid` is the
  one `edit_schematic_text` takes.
- A wire through a note is a `wire_note_overlap`: `a` names the wire, `b` the note, and
  `bounds_b` gives the note's box in millimetres.
- A note of several lines is compared line by line, so an item in the blank beside a short
  line is not an overlap. The bounds are those of the lines that overlap.
- `notes_unresolved` lists each note that could not be measured, and every text box, as
  `{uuid, kind, reason}`, with `kind` `text` or `text_box` and the reasons
  `get_schematic_layout` gives. Such a note is not known to be clear.

Both tools count the new entries in `overlap_count`, so a sheet that reported zero can now
report findings. A caller that counts only symbol, label and field collisions can skip
entries with a side whose `kind` is `note`.

Arguments and other entries do not change. `compare_schematic_layout`, field placement and
the clearance reports of the authoring tools do not count notes. Notes over pins and their
names and numbers, buses, sheet symbols, graphic shapes and tables are not checked.
