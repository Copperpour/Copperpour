### S-expression parse errors report failure offset and bounded excerpt (minor release)

Offline tools that parse KiCad S-expression files — including
`check_schematic_page_fit`, `check_schematic_wire_runs`, and `add_mounting_hole` — now
report the failing byte offset and a bounded single-line escaped excerpt (at most 160
escaped characters with a trailing `…`, or `at end of input`) when a file does not
parse, instead of `offset 0` followed by the entire remaining file text.
`get_solder_mask_settings` and `set_solder_mask_settings` already truncated their
parse-error reason to 200 characters and now report the real failing byte offset and
bounded excerpt (or `at end of input`). `upgrade_library`'s unreadable-files refusal
keeps its offset-only per-file summary and now reports the real non-zero byte offset
for truncated list documents.

Structured `error.kind` values (`malformed_file`, `invalid_argument`, `handler_error`)
and tool recovery guidance are unchanged. Callers that parse free-text `message` or
`error.reason` strings from S-expression parse failures should rely on `error.kind`
rather than matching raw `nom` debug output.
