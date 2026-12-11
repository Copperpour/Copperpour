### `open_schematic_viewer` refuses to render after a failed project snapshot copy (patch release)

The viewer renders from a snapshot of the project, and the snapshot's copy of
the `.kicad_pro` file supplies text variables and title-block settings. If
copying that file fails — an unreadable project file, a full disk, or a write
limit — the viewer no longer renders from the truncated copy or from default
settings. Starting the viewer fails with `root render failed: project snapshot
copy failed for '<path>': <error>`, and kicad-cli is not run. On a later
refresh, the same error is reported in the viewer state; sheets that had to be
re-rendered (all sheets on a manual refresh) are unavailable until a render
succeeds, and only the other sheets keep their cached render. Fix the cause
(disk space, permissions, a readable project file) and retry. No arguments or
response fields changed; a snapshot copy that succeeds renders exactly as
before.
