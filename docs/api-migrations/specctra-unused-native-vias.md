### Native Specctra export records vias that no net uses (patch release)

Issue #1918. KiCad's native DSN lists its Default class's via even when every net is in
another class, and the size of each locked via. Freerouting repeats every listed via in
its session, and the import refused one that the manifest did not have. With
`native_bridge_mode` set to `prefer` or `require`:

- `export_specctra_dsn` now adopts the DSN of a board on which no net's class uses the
  Default class's via. It was refused before (`require` returned `plan_blocked`; `prefer`
  fell back to the Rust writer).
- The session of a board with a locked via whose size is no net class's now imports. It
  was refused after routing with `SES library contains unknown via padstack ...`, so such
  a board no longer needs `native_bridge_mode: "disable"`.

The reverse manifest moves to schema 12. A via that KiCad lists and no net's class uses
is in `padstacks` with the new `purpose` `unused_via` and no drill.
`plan_specctra_ses_import` and `apply_specctra_ses` accept it in the session's library and
refuse a session that routes with it. A Copperpour release from before this change refuses
a schema 12 manifest: export and import with the same release. A manifest of an earlier
schema still imports.

Callers that read the manifest's padstacks should expect the new purpose; others have
nothing to change.
