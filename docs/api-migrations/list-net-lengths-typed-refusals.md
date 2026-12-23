### `list_net_lengths` reads decimal commas and refuses with specific error kinds (minor release)

Issue #1774. With KiCad set to a language that writes a decimal comma, such as German or
French, `list_net_lengths` could not read the lengths and failed with a reportable
`handler_error`. It now returns them.

These expected failures also returned `handler_error`. They now return a specific
`error.kind` with the cause and what to do, and are not captured as issue reports:

| Cause | `error.kind` |
|---|---|
| `kicad-cli` cannot load `board`, for example one saved by a newer KiCad; its text is in the message | `malformed_file` |
| `kicad-cli` is not installed | `plan_blocked` |
| `board` leads through a file, as in `notes.txt/board.kicad_pcb` | `file_not_found` |
| `board` is empty, a folder, or not a name the system allows | `invalid_argument`, field `board` |

A `kicad-cli` failure that none of these explain is still a `handler_error`. Callers that
matched `handler_error` for these causes should branch on `error.kind`.
