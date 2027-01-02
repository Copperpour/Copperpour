### Schematic writes are refused while a KiCad 11 API server holds the sheet (minor release)

Issue #1883. KiCad 11's `kicad-cli api-server` opens a schematic without creating the
`~<name>.kicad_sch.lck` lock file, so Copperpour changed the file and KiCad's next save
lost the change. Every tool that changes an existing `.kicad_sch` file now first asks the
KiCad it can reach which sheets it has open. If the file is one of them, the write is
refused with `conflict`, `paths` names it, and nothing is written. Save and close the
schematic in KiCad, or stop its API server, then retry.

If a running KiCad does not answer within 2 seconds, because it is busy or frozen, the
version of the configured `kicad-cli` decides. With 10.99 or later, every change to an
existing `.kicad_sch` file is refused with `conflict`, including files KiCad may not have
open. Wait until KiCad is done, or close or restart it, then retry. With an older version,
or a `kicad-cli` that can't be run, the write goes ahead after the wait.

So set `kicad_cli` to the KiCad you work in. With KiCad 10's, a KiCad 11 that does not
answer can still overwrite the change at its next save. With KiCad 11's, a KiCad 10 that
does not answer is refused too.

`move_schematic_objects_between_sheets` and `apply_schematic_split` check the project's
lock file first, so they still refuse with `unsafe_file_fallback` while KiCad has the
project open.

New files are written as before, and so are files outside the open schematic when KiCad
answers. Apart from the wait above, nothing changes with KiCad 10 and its `kicad-cli`, or
without KiCad.

Copperpour asks only the address in `ipc_address` or, if that is empty, in
`KICAD_API_SOCKET`, which KiCad sets for plugins it starts. Without either, it asks every
KiCad it finds in KiCad's default socket folder (`api.sock` and `api-<pid>.sock`). A
server on any other socket is
[not detected](../TROUBLESHOOTING.md#a-schematic-write-is-blocked-by-kicads-api-server).
