### Placement tools return structured refusals (minor release)

The affected MCP error results now carry JSON text with `message` and `error`.

- `plan_bga_fanout` reports `invalid_argument` with `field: "reference"` and
  `reason` if the footprint's pads fail the regular-grid check. Choose a footprint
  with a regular BGA-style pad array before retrying.
- When IPC fails during `plan_bga_fanout` with `apply: true`, the result includes
  the shared PCB IPC error and `recovery` guidance.
  - For `editor_unavailable`, check the endpoint and open the requested board
    in PCB Editor as directed by `recovery`.
  - For `wrong_document`, `stale_target`, `ambiguous_target`, or
    `ambiguous_open_board`, resolve the board identity as directed by `recovery`.
  - An explicit rejection can return `handler_error` with a structured reason.
    Follow its recovery steps before retrying.
  - For `ipc_batch_recovered`, the batch was aborted. Make a fresh plan before
    deciding whether to apply again.
  - For `ipc_outcome_unknown`, inspect the requested live board and reconcile
    applied work before retrying.
- `auto_place_from_schematic` and `refine_placement_force_directed` report
  `plan_blocked` with `operation` and `reasons` when the saved board has no
  usable board-level `Edge.Cuts` outline. These planners read board-level
  graphics from the saved board. For an outline inside a footprint, use
  explicit `move_component` calls and validate in KiCad. If the board has no outline, use
  `set_board_size` to add an axis-aligned rectangle. If `set_board_size` returns
  `source: "ipc"`, save the board with `save_project` before rerunning the planner.
  Repair existing board-level geometry before retrying if a rectangular outline
  is appropriate for the design. This refusal occurs before planning or writes.
