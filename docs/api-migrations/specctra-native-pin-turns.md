### Specctra export adopts KiCad's DSN when a pin's turn differs by rounding (patch release)

`export_specctra_dsn` with `native_bridge_mode: "require"` refused KiCad's own DSN of some
boards with a finely turned footprint, for example one at -91.335421355 degrees ("native
DSN changed pin rotation for component '…'"), and with `"prefer"` it fell back to the Rust
writer. KiCad writes such a pin's turn as `360` where Copperpour has 0, or `9.99998e-09`
where it has `1e-08`. It now adopts a DSN whose pin turns are within 0.001 degrees of the
board's, modulo a full turn. A larger turn is still refused. Callers need no change.
