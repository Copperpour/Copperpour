### `set_layer_constraints` starts blank rules files with `(version 1)` and validates before writing (patch release)

When updating constraints (`min_clearance` or `min_trace_width` provided) and the
sibling `.kicad_dru` file is missing, empty, or contains only whitespace,
`set_layer_constraints` now starts it with `(version 1)` in the existing file's
line ending (LF for a new file or one without CRLF-only line breaks), matching
`set_custom_rule`. Before, empty or whitespace-only files got rules with no
header, which KiCad silently ignores.

When updating constraints, `set_layer_constraints` now runs Copperpour's static
KiCad 10 rule-file check before writing (without invoking `kicad-cli`, so
`${...}` text variables are refused and runtime condition property names are not
probed). Any fault (such as a comment-only file or a file missing `(version 1)`,
a faulty existing rule, or an invalid layer name) now returns `plan_blocked`
with `error.operation: "set_layer_constraints"` and `error.reasons`, leaving the
`.kicad_dru` file unchanged.

User layer names are loaded from the requested `.kicad_pcb` when it exists and
constraints are being updated, so existing `.kicad_dru` rules (and `layer`
arguments using `[A-Za-z0-9._]`) referencing board user-named layers are
accepted. If an existing `.kicad_pcb` cannot be read or parsed for layer names,
the call refuses without writing to `.kicad_dru` (`invalid_argument` when `board`
is a directory, `malformed_file` for non-UTF-8 bytes or an unparseable
S-expression, and `file_not_found` for permission denial). Unclosed strings and
unbalanced parentheses in the existing `.kicad_dru` still return `malformed_file`.

When neither `min_clearance` nor `min_trace_width` is passed, no update is made:
the tool neither reads nor writes the `.kicad_pcb` or the `.kicad_dru`.

Callers hitting `plan_blocked` or `malformed_file` should repair the `.kicad_dru`
(for example add `(version 1)` at the top or fix the reported rule/layer) or
the `.kicad_pcb`, then retry. For `file_not_found` on an existing `.kicad_pcb`,
check read permissions and retry.
