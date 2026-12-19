### `export_specctra_dsn` identifies blocked exports before writing (minor release)

For unsupported boards, custom rules the router cannot carry, incomplete routing
settings and Rust writer limits, match `plan_blocked` with `operation` set to
`export_specctra_dsn`. Read `error.reasons` instead of `handler_error`'s
`error.reason`. The message includes the cause and what to do next. If `prefer`
falls back to Rust, the diagnostic includes the native bridge's answer too.

Check the reason before switching exporters. Fix an open or self-crossing
`Edge.Cuts` outline. Use the KiCad 10 native bridge for a native-only feature
such as a custom pad. Neither exporter bypasses the shared board and rule checks.
Fix any custom rule parse errors before routing in KiCad.

- A missing board gives `file_not_found`. Save it and open that board in KiCad.
  An empty `manifest_output_path` gives `invalid_argument`; omit it to use the
  default beside the DSN.
- Non-UTF-8 custom rules or an invalid project setting read by the Rust writer
  give `malformed_file`. Correct the named file and save it before retrying.
- During board discovery or the check after native export, follow `recovery`
  when supplied. If `plan_blocked` identifies a busy or starting editor, wait for
  KiCad. If several editors might hold the board, resolve the target first.
  A board change during routing rule capture gives `conflict`, as does a change
  during native export. Retry from a stable revision.

These refusals create neither output. Unexpected failures still trigger issue
capture when enabled. The supported routing profile and output formats are unchanged.
