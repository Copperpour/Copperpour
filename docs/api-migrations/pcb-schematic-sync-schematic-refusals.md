### `update_pcb_from_schematic` types its schematic and netlist refusals (minor release)

When the saved schematic or its exported netlist stops the sync before any
plan, the response keeps `isError: true`, `status: "conflict"`, the
`preflight_conflict` diagnostic and `outcome.status: "failed"` with
whole-request retry. These refusals now also carry `error`; branch on
`error.kind`:

- A sheet of the hierarchy with an editor lock file (`~<sheet>.lck`) beside
  it: `conflict`, with `paths` naming that sheet. Save and close the
  hierarchy in the schematic editor, or remove a stale lock, then sync again.
- A hierarchical sheet file that does not exist: `file_not_found`, with
  `path` and `absolute_path` naming the missing sheet file.
- A hierarchy that contains itself: `conflict`, with `paths` naming the
  sheet where the cycle closes.
- A sheet that is not a readable KiCad schematic (it does not parse, or is
  not UTF-8): `malformed_file`, with `path` and `reason`.
- A netlist with empty components and nets sections, as KiCad exports for a
  schematic with nothing on the board, or a multi-unit reference whose units
  disagree on Exclude from board, Exclude from BOM or DNP: `plan_blocked`,
  with `operation: "update_pcb_from_schematic"` and `reasons` holding the
  refusal; the diagnostic adds the preflight stage before it.

These refusals are not queued as issue reports. No request is sent to the
PCB editor before them; the netlist refusals come after `kicad-cli` exports
the netlist. After correcting the schematic, run a new dry run: an apply
needs the plan revision it returns.

Other failures at this stage still omit `error` and are reported as
`handler_error` when capture is enabled: `kicad-cli` that cannot run or
fails, a netlist the sync cannot read, a sheet file whose existence cannot
be checked, and other errors reading a sheet from disk.
