### Template tools return structured lookup and load errors (minor release)

`get_template` and `apply_template` now return `invalid_argument` for an
unknown template ID. `error.field` is `template_id`, and `error.reason` names
the requested ID. Use `search_templates` to find an available ID.

For `apply_template`, loading the requested saved schematic can return:

- `file_not_found`: `error.path` and `error.absolute_path` identify the missing
  or unreadable schematic. `message` retains the load diagnostic. Correct the
  path or make the schematic readable and retry.
- `malformed_file`: `error.path` and `error.reason` identify the file and load
  diagnostic. Repair or re-save the schematic in KiCad before retrying.
- `plan_blocked`: `error.operation` is `apply_template` and `error.reasons`
  includes the schematic path and diagnostic for another load failure, such
  as a failure to acquire the cooperative lock before the document is read.
  Correct the condition reported in the diagnostic before retrying.

Decode the MCP error text as JSON and branch on `error.kind`. Use `message`
for display. These refusals leave project files unchanged. Successful template
responses and errors after the initial load keep their existing behavior.
