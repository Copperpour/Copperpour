### Specctra export places back footprints at KiCad's full angle (patch release)

`export_specctra_dsn` rounded the `(place ...)` angle of a footprint on the back to six
significant digits, while KiCad writes ten. With `native_bridge_mode: "require"` it
refused KiCad's own DSN of a board with such a footprint at, for example, 12.3456789
degrees ("native DSN changed placement or pins for component '…'"), and with `"prefer"`
it fell back to the Rust writer. It now adopts that DSN. The Rust writer's DSN and the
manifest's `rotation_degrees` carry the same angle, `192.3456789` where they had
`192.346`.

`plan_specctra_ses_import` and `apply_specctra_ses` now accept a session's placement
angle within 0.0005 degrees of the manifest's, where the limit was 1e-9. Freerouting
before 2.6.0 rounds session angles to three decimals, so a session was refused with "SES
changes placement of component '…'" for a front footprint at a finer angle, or a back
one placed at a finer angle under 100 degrees. A larger turn is still refused. Manifests
and sessions made before this change still import.
