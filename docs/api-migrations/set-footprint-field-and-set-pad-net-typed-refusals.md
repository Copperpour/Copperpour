### `set_footprint_field` and `set_pad_net` return typed refusal errors (minor release)

Issue #2125. Calling `set_footprint_field` or `set_pad_net` with a `reference` no
footprint carries, an empty `reference`, a `reference` several footprints share, or a
footprint Copperpour cannot safely edit returned `handler_error` and stored a pending
issue report.

Both tools now return typed errors for these refusals without storing an issue report.
Message text and `recovery` are unchanged:

- `invalid_argument` with `error.field` `"reference"`: a `reference` no footprint
  carries, an empty `reference` (which names no footprint in these tools), or a
  `reference` several footprints share.
- `plan_blocked` with `error.operation` set to the tool name (`"set_footprint_field"` or
  `"set_pad_net"`): the footprint has no KIID or no definition; KiCad's list of
  footprints, or a field (`set_footprint_field`) or pad (`set_pad_net`) of the footprint,
  cannot be read; the footprint has two fields with the requested name
  (`set_footprint_field`); or the edit would erase data from a newer KiCad that
  Copperpour cannot read.

Update callers that expected `handler_error` for these cases to handle `invalid_argument`
on `reference` and `plan_blocked` on `set_footprint_field` or `set_pad_net`.

`invalid_argument` on `pad_number` and `name`, `plan_blocked` for a footprint that owns
groups or a busy or not-ready KiCad, `editor_unavailable`, `ipc_outcome_unknown`, and
reported `handler_error` for errors KiCad itself returns stay as before, as do arguments
and success responses.
