### `add_stackup_table` (minor release)

New `pcb_text` tool (`add_stackup_table`) that places KiCad's 7-column physical stackup
table (`Layer Name`, `Type`, `Material`, `Thickness`, `Color`, `Epsilon R`,
`Loss Tangent`) on an enabled board layer using English headers and values matching
`Build_Board_Stackup_Table`.

- **Arguments:** `board` (path to `.kicad_pcb`, required), `layer` (enabled canonical
  KiCad layer name or fixed alias; `Rescue` is refused, required), `x` and `y` (top-left
  coordinates in mm, required), and optional `units` (`"mm"` or `"mils"`, default `"mm"`;
  explicit `null` or any other value is refused with `invalid_argument`).
- **Behavior:** The table is a static snapshot and does not update automatically when the
  stackup changes later. Column widths are estimated from cell character counts (1.5 mm
  glyph width plus margins, rounded up to 0.5 mm) with 4 mm row heights, matching KiCad's
  table values rather than pixel-identical `Autosize()` dimensions. Bounds are checked so
  `x`, `y`, `x + width`, `y + height`, and column widths fit in KiCad's signed 32-bit
  nanometre range.
- **Modes:** On an open board in KiCad 10.0.7+, the table is created live via
  `CreateItems` inside a checked commit (`source: "ipc"`, `saved: false`). If the running
  KiCad does not support PCB table creation (`ISC_INVALID_TYPE`, `AS_UNHANDLED`, or
  `AS_UNIMPLEMENTED`), the empty commit is dropped and the tool returns
  `unsupported_capability` without modifying the saved file. When KiCad does not hold the
  board open (or IPC is unreachable with no lock), the tool appends the `(table ...)`
  S-expression using a revision-checked write (`source: "file"`, `saved: true`, plus
  `fallback_reason` and `warning`).
- **Verification:** Both paths read the placed table back and verify its UUID, layer,
  column count, column widths, row heights, cell count, text, layer, and bounds before
  returning success; a readback failure or mismatch returns `mutation_outcome_uncertain`.
- **Limits:** Older board format versions (`< 20200922`) and irregular copper stacks
  return `plan_blocked`. Expected refusals do not affect existing tools.
- **Call policy:** Classified in `OTHER_TOOLS` in `call_tool_policy.rs`, so `call_tool`
  runs it only when `call_tool_allow_writes = true`.
