### Schematic batch and text argument refusals return structured errors (minor release)

`add_schematic_text` returns `invalid_argument` when its handler rejects conflicting
or unknown justification tokens, a non-positive stroke thickness, or an invalid
colour channel or alpha. Read the diagnostic from `message` and use `error.field`
(`justify`, `thickness`, or `color`) and `error.reason` to correct the request. These
refusals occur before the tool edits the schematic.

The direct handlers of `batch_connect_to_net`, `batch_place_components`,
`batch_connect_pins`, `batch_edit_schematic_components`, and
`batch_delete_schematic_components` also return `invalid_argument` for a missing or
non-array required list. Served MCP calls already receive a structured refusal
from schema validation in those cases.
