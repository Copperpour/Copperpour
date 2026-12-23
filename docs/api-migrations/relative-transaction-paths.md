### Writes through a file transaction resolve a relative path as reads do (patch release)

`edit_schematic_text`, `delete_schematic_text`, `add_schematic_shapes`,
`set_schematic_title_block`, `add_hierarchical_sheet`, `duplicate_sheet`,
`renumber_sheet_pages`, `create_project`, `rename_project` and any other tool that hands
a file transaction the path as given now resolve a relative one against the server's
working directory, as reads already did. The transaction used to resolve it against the
directory that holds its journal, the project's own, so a relative path with a directory
part (`boards/demo/demo.kicad_sch`) was looked for in `boards/demo/boards/demo/`:

- Without such a directory, the call failed with "IO error: No such file or directory".
- With one, `create_project` made its files there and reported them at the requested path,
  and a sheet there with the same content was written in place of the one named.

Absolute paths, and the plain name of a file in the working directory, are unaffected.
Callers need no change.
