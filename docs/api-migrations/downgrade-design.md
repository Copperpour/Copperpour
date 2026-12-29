### New tool `downgrade_design` (minor release)

Issue #1893. KiCad 10 cannot open a design that KiCad 11 has saved. `downgrade_design`, in
the `project` toolset, writes a copy that it can, with KiCad 11's
`kicad-cli project|pcb|sch|sym|fp downgrade`. The source is never changed.

- `source` is a `.kicad_pro`, `.kicad_pcb`, root `.kicad_sch` or `.kicad_sym` file, or a
  `.pretty` directory. `output` is a path where nothing is yet, in a folder that exists:
  a folder for a project or schematic, otherwise one with the extension of the source.
- A project's copy has its libraries, library tables and design rules, but no 3D models or
  datasheets. A schematic's copy has its sheets, but no libraries.
- `target` is `10.0` (default) or `9.0`.
- `dry_run` defaults to true. It makes the whole conversion and keeps no copy.
- `changes` lists what the older format lacks: `action` (KiCad's `approximate` or `drop`),
  `feature`, `count` and `detail`. `data_loss` is true when there is any.
- `allow_data_loss` (default false) applies only when `dry_run` is false. Without it, a
  design with `changes` is refused as `plan_blocked`, with each of them in `reasons`; when
  true, the copy is written anyway. A dry run is not refused because of `changes`.

The answer also has `source`, `output`, `target`, `dry_run` and `written`. On KiCad 10 the
tool returns `unsupported_capability`, for a design that KiCad cannot convert
`plan_blocked` with KiCad's reason, and for an `output` that exists `conflict`.

In a project's copy, the library tables name the libraries as the project's own tables do.
KiCad 11.0.0-rc1 by itself writes paths there that lead nowhere.
