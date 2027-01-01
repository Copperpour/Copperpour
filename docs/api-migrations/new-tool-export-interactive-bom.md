### New tool `export_interactive_bom` (minor release)

`export_interactive_bom`, in the `pcb_export` toolset, writes the saved board as one HTML
file for soldering and debugging: the parts in a table beside drawings of both sides.
Choosing a line, a reference or a part on the board lights it in both.

```json
{ "board": "lamp.kicad_pcb", "output": "lamp-bom.html", "fields": ["MPN"] }
```

- The file works offline and loads nothing. It states the board's file name and SHA-256,
  its title block's title, revision and date, and the KiCad and Copperpour versions.
- Parts are grouped by value, footprint and `fields`, which are footprint fields such as a
  part number. Parts excluded from the BOM are left out; DNP parts have their own lines.
- The answer and the page name what is missing: parts left out or not drawn, layers the
  board does not have, fields in which parts on one line differ, and design variants.
- `output` must end in `.html` or `.htm`. An existing file is replaced, and the project's
  own files are not touched.

`export_bom` still writes the CSV bill of materials from the schematic. No existing tool
changes.
