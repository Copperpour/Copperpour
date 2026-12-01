### Schematic bus tools return structured refusal kinds (minor release)

Decode MCP error text as JSON and read `error.kind` for these whole-call
refusals. The `message` field contains a readable diagnostic.

| Tool | Refusal | Structured error |
| --- | --- | --- |
| `add_bus` | Segment is diagonal | `invalid_argument` with field `x2`. Adjust `x2` or `y2` to align the endpoints. |
| `connect_pins_to_bus` | Both bus coordinates are supplied or both are omitted | `invalid_argument` with field `bus_y`. Supply exactly one of `bus_y` and `bus_x`. |
| `connect_pins_to_bus` | The schematic S-expression cannot be parsed | `malformed_file` with `path` and the parser diagnostic in `reason`. Repair the named sheet before retrying. |

Direct handler calls also return `invalid_argument` for an unrecognized
direction string in `add_bus_entry`, a missing or non-array `buses` argument
in `batch_add_bus`, or a missing or non-array `connections` argument in
`connect_pins_to_bus`. Served calls already reject these inputs and
non-string directions through schema validation.

Batch item diagnostics still appear in the successful reply's `errors` array.
