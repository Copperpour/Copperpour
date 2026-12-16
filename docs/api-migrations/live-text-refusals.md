### Live text tools type their pre-change refusals (minor release)

Issue #1566. `list_footprint_fields`, `edit_footprint_field`,
`list_board_texts`, `edit_board_text` and `set_footprint_field_style`
share one mapping for live-board failures after the board lookup.
Three refusals that returned a reported `handler_error` now return a
typed kind and capture no issue report:

- A check Copperpour could not complete before changing anything — a
  footprint inventory it cannot read, a footprint sent without a KIID —
  returns `plan_blocked` with `error.operation` naming the tool, the
  refusal in `error.reasons`, and `recovery.mutation_outcome` of `none`.
  This is the board write gate's typing for the same refusal.
- A field or board text that lacks the parts needed to describe it —
  in KiCad's message, or in the saved board for a named
  `set_footprint_field_style` field — returns `stale_target` naming the
  field or text, with the missing part in `error.reason`. Nothing was
  attempted. A whole-board `set_footprint_field_style` run still lists
  such fields under `skipped` instead of refusing.
- KiCad answering `AS_UNHANDLED` or `AS_UNIMPLEMENTED` after the board
  lookup returns `unsupported_capability` with `error.capability`
  naming the tool and `error.kicad_version` null. The message names
  the status and says to update KiCad; nothing was applied.

Other KiCad rejections of a well-formed request, such as
`AS_BAD_REQUEST`, a busy answer after KiCad accepted a change, and
refusals of the board lookup itself stay as they were. Clients that
branch on `handler_error` for these tools should handle the three
kinds above for refusals that apply nothing.
