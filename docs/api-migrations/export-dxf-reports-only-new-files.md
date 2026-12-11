### `export_dxf` reports only the files it wrote (patch release)

`export_dxf` used to list every entry in `output_dir` under `files`, so a
folder reused from an earlier export also listed that export's files as new.
It now has KiCad write into a fresh staging folder inside `output_dir`, then
moves only those files into `output_dir` and lists them. Other files in
`output_dir` are left in place and no longer appear in `files`. A file this
call wrote replaces one of the same name. Callers that read `files` to find
this call's output need no change; callers that relied on it to list the
whole folder should list the folder themselves.

If KiCad exits successfully without writing a DXF, `export_dxf` now
returns an `invalid_argument` error on `layers` instead of reporting
success.
KiCad 10 writes nothing for a copper layer the board does not enable, such
as `In1.Cu` on a two-layer board: request only layers the board has.

The `export_ipc2581` and `export_odb` argument descriptions now say what
KiCad 10 writes at `output`: for `export_ipc2581` with `compress`, a zip
archive under the same name (KiCad adds no .zip extension); for
`export_odb` with `compression: "none"`, a directory. The tools' behaviour
is unchanged.
