### Live pad lookups refuse incomplete `GetItems` inventory evidence (patch release)

When KiCad answers a live footprint `GetItems` request without a `GetItemsResponse`
payload, with an unexpected response or item type, or with an unreadable footprint
entry, `get_component_pads`, `get_pad_position`, and `route_pad_to_pad` no longer
report `invalid_argument` claiming the footprint is missing from the open board.
Instead they return a structured preflight refusal (`recovery.cause` is
`preflight_refusal` and `recovery.mutation_outcome` is `none`), with `error.kind`
`editor_unavailable` for `get_component_pads` and `get_pad_position` and
`handler_error` for `route_pad_to_pad`, which refuses before writing copper.
With the default `board_source: "auto"`, incomplete live evidence prevents the
pad readers from falling back to the saved board file.

Live pad lookups skip footprints with empty references. A valid typed inventory
without the requested reference keeps the existing `invalid_argument`
missing-footprint refusal.
