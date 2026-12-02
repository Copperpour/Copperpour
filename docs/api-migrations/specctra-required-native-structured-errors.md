### Required native Specctra export reports structured refusals (minor release)

`export_specctra_dsn` with `native_bridge_mode: "require"` now returns
`plan_blocked` if the KiCad 10 native bridge cannot supply an export or if
the native DSN fails semantic validation. `error.operation` names the tool.
`error.reasons` lists the bridge diagnostics or the semantic validation
failure. `message` retains the human-readable refusal.

Decode the MCP error text as JSON and branch on `error.kind`. Inspect the
diagnostic before retrying. These refusals leave the board unchanged and
create neither the requested DSN nor the reverse manifest. The `require`
mode still never falls back to the Rust exporter. The `prefer` and `disable`
modes keep their existing behavior.
