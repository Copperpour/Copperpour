### `duplicate_component` and the footprint graphic tools type their refusals (minor release)

Issue #1794. `duplicate_component`, `list_board_footprint_graphics` and
`edit_board_footprint_graphic` returned `handler_error` for a request Copperpour itself
refused on the live board. They now say what was wrong with it:

| Cause | Before | Now |
|---|---|---|
| No footprint has `reference` | `handler_error` | `invalid_argument` (`error.field: "reference"`) |
| `duplicate_component`: a footprint already has `new_reference` | `handler_error` | `invalid_argument` (`error.field: "new_reference"`) |
| `edit_board_footprint_graphic`: the footprint has no graphic `uuid`, or the graphic cannot take the new outline | `handler_error` | `plan_blocked` |

Messages and `recovery` are unchanged: `recovery.mutation_outcome` is `"none"`, so
correct the request and send it again. These answers no longer capture an issue report.

Failures KiCad reports, a busy or not-ready KiCad and unknown outcomes are unchanged.
Callers that matched `handler_error` for a missing footprint should match
`invalid_argument`.
