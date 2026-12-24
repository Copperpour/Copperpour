### Native Specctra export uses KiCad 11 IPC (minor release)

`export_specctra_dsn` with `native_bridge_mode` set to `prefer` or `require` now first
asks the connected KiCad 11 PCB Editor to run its own Specctra exporter over IPC
(`RunBoardJobExportSpecctraDsn`). The PCB Editor exports the open board, including
unsaved edits, with no plugin or setting. On a KiCad without that command (KiCad 10),
the opt-in ActionPlugin bridge runs as before. `disable` (Copperpour's Rust writer)
remains the default.

What callers see:

- A KiCad 11 IPC export succeeds with `method: "kicad11_native_ipc"`,
  `native_bridge_pid: null`, and `native_bridge_protocol_version: null`. KiCad writes to
  a temporary directory, normally beside the board, which Copperpour removes after
  reading the DSN and setting its name line to the requested output path.
- Under `require`, a failed KiCad 11 job, a KiCad without the PCB Editor
  (`kicad-cli api-server`), an unreadable DSN, or a DSN mismatch returns `plan_blocked`;
  a failed IPC call returns `handler_error` (lost or unreadable reply), `plan_blocked`
  naming KiCad's status (busy or not ready), or `editor_unavailable` (unreachable), with
  no DSN or manifest published. Under `prefer`, all of these fall back to the Rust writer
  with the reason in `native_bridge_diagnostics`.
- The board revision is read again only after KiCad's export succeeds (a change then
  returns `conflict` in both modes); after a failed export, `prefer` writes the Rust DSN
  from the first capture, and import refuses a session if the board has changed.
- Native DSN validation accepts both KiCad 10 and KiCad 11 formats: KiCad 11's copper
  zones as `(wire (polygon ...) (type protect))` with windows for fill-forbidding rule
  areas (each polygon must match a board zone and each window a rule area), board-edge
  keep-outs, rounded pad corners drawn outside the arc at the pad's nominal size, and
  fill-only rule areas without keep-outs (`native_keepouts_dropped` is `0`). Observed on
  KiCad 11.0.0-rc1, KiCad writes a window for a fill-forbidding rule area into every
  copper zone, even on layers where the rule area does not apply. Copperpour passes these
  windows on, so the router can see a hole in a zone that KiCad fills, while importing
  the result creates only tracks, arcs and vias and never changes the board's zones.
- When Freerouting repeats those zone polygons in its session, `plan_specctra_ses_import`
  and `apply_specctra_ses` accept a polygon when the board has a zone on that net and
  layer (adding no copper) and refuse any other as `malformed_file`. Earlier Copperpour
  versions refuse sessions that repeat KiCad 11 zone polygons in both tools without
  changing the board.

What to do:

- Accept `"kicad11_native_ipc"` in `export_specctra_dsn`'s `method` field alongside
  `"kicad10_native_actionplugin"` and `"kicad_ipc_snapshot"`, and treat
  `native_bridge_pid` and `native_bridge_protocol_version` as nullable.
- On KiCad 11, open the board in PCB Editor (not a headless `kicad-cli api-server`) and
  pass `native_bridge_mode: "prefer"` or `"require"`; no ActionPlugin configuration is
  needed. Update Copperpour before importing sessions from KiCad 11 zone DSNs, or pass
  `native_bridge_mode: "disable"` to keep using only the Rust writer.
