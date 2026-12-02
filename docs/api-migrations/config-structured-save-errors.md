### Configuration save refusals use structured errors (minor release)

Served MCP calls already refuse a missing or null `value` with
`invalid_argument`. The direct `save_user_config` and `save_project_config`
handlers now return the same kind and name the `value` field. Pass a
non-null JSON value to save a setting.

If the updated configuration cannot be serialized, the save tools and
`add_design_rule` retain `handler_error` and return it as structured JSON
before persistence. `error.reason` contains the target path and serializer
diagnostic. Write and readback failures keep their existing behavior.

Decode the MCP error text as JSON, branch on `error.kind`, and use `message`
for display. Success responses are unchanged.
