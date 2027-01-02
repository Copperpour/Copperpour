### `set_design_rules` edits live KiCad 11 boards over IPC (minor release)

`set_design_rules` previously refused any board open in KiCad with `conflict` and only
edited the sibling `.kicad_pro` file on disk. When the exact board is open in KiCad 11,
it now updates the live board's design rules over KiCad 11's `GetBoardDesignRules` and
`SetBoardDesignRules` IPC commands without modifying `.kicad_pro` on disk.

#### Changed behavior

- **Live KiCad 11 edit:** When the exact board is open in KiCad 11, `set_design_rules`
  reads the current `BoardDesignRules`, applies only the requested minima in nanometres,
  and sends `SetBoardDesignRules` while leaving `predefined_sizes`, `solder_mask_paste`,
  `teardrops`, and `via_protection` unset (untouched by KiCad) and echoing `severities`
  and `exclusions` so KiCad does not clear them (one severity is lost, see below). It
  reads the rules back from KiCad before reporting success. The response adds
  `source: "ipc"`, `saved: false`, and a `note` on how the change reaches `.kicad_pro`.
  Calls from one Copperpour server run one after another, so none undoes another's rule.
  When all requested minima already match KiCad's current values (or none are passed), no
  `SetBoardDesignRules` command is sent and `changed` is `[]`. On live updates,
  `min_text_thickness` is always reported in `changed` as `min_silk_line_width`.
- **Severity KiCad's API cannot name:** KiCad 11.0.0-rc1 sends the severity of
  `via_stitch_overlap` as `DRCET_UNKNOWN` and cannot take it back, so a live edit sets
  that check to `error` on the open board. When its severity was `warning` or `ignore`,
  the response has a `warnings` array that says so, and a `mutation_outcome_uncertain`
  message adds it. Set the severity again in KiCad's Board Setup, or save the board and
  reopen it: the project file keeps the old severity. A call that sends nothing loses
  nothing.
- **KiCad 10 open board:** When KiCad holds the board open and answers `AS_UNHANDLED` or
  `AS_UNIMPLEMENTED` to `GetBoardDesignRules` or `SetBoardDesignRules`, `set_design_rules`
  still refuses with `conflict` (the message notes that live editing requires KiCad 11)
  and does not write `.kicad_pro`, which KiCad would overwrite on save. Close the board
  in KiCad (or edit the rule there) and retry.
- **Live refusals and uncertain outcomes:** A `GetBoardDesignRules` reply without
  `constraints` refuses with `handler_error` without sending `SetBoardDesignRules`. An
  explicit `SetBoardDesignRules` refusal (`AS_BAD_REQUEST` or `AS_TOKEN_MISMATCH`, e.g.,
  when KiCad's rule validation rejects a value) refuses with `plan_blocked`; `AS_BUSY` /
  `AS_NOT_READY` refuses with `plan_blocked` and recovery guidance. Any unconfirmed
  `SetBoardDesignRules` error (such as `AS_OK` with an empty or malformed reply,
  `AS_TIMEOUT`, `AS_UNKNOWN`, or a lost reply), or a fresh readback after
  `SetBoardDesignRules` that fails, lacks `constraints`, or does not hold every requested
  minimum, returns `mutation_outcome_uncertain`. The message says KiCad accepted the
  change only when the readback is what failed. Inspect the rules in KiCad's Board Setup
  or with `get_design_rules(board_source='live')` before retrying.
- **Saved-file fallback:** When no live KiCad holds the board (and it was not previously
  observed live in the session), `set_design_rules` edits the sibling `.kicad_pro` file as
  before (refusing when a KiCad project lock `~<project>.kicad_pro.lck` is present, and
  when a board lock is present while IPC is unreachable) and now adds `source: "file"`,
  `saved: true`, and `fallback_reason`. A board previously observed live that becomes
  unreachable or closed still refuses with `unsafe_file_fallback`, unless its board lock
  was present when it was observed and is gone now: KiCad then closed it cleanly, and the
  file is edited. After a refusal, reopen the board in KiCad, or reconcile and confirm the
  saved file before restarting Copperpour.
- **Custom rules unchanged:** `set_custom_rule` and `delete_custom_rule` stay on their
  lossless, revision-checked `.kicad_dru` writer. KiCad 11.0.0-rc1's
  `SetCustomDesignRules` writes `.kicad_dru` directly to disk (no in-memory state), forces
  `(version 2)`, drops top-level `#` comments, and round-tripping through
  `GetCustomDesignRules` omits wildcard, user-defined, and unreported `(layer ...)`
  clauses. `SetCustomDesignRules` is therefore marked `not exposed`.
- **Migration:** Callers checking only `success`, `project`, `changed`, and `rules` keep
  working. Callers that need the change persisted to `.kicad_pro` after a live edit must
  save the board in KiCad (check `saved: false` and `source: "ipc"`). Only the PCB
  Editor's save was seen to write the rules; `kicad-cli api-server` 11.0.0-rc1 does not
  write them. Confirm with `get_design_rules(board_source='saved')` before closing the
  board.

#### KiCad versions

Live IPC writes were observed on KiCad `11.0.0-rc1` (Linux headless `kicad-cli
api-server`): `set_design_rules` updated the live rules in memory (confirmed via
`get_design_rules(board_source='live')` and a repeat no-op call returning `changed: []`)
while leaving `.kicad_pro` untouched. On headless `kicad-cli api-server` `11.0.0-rc1`,
`save_project` saved the board file without writing the updated rules into `.kicad_pro`.
In GUI `pcbnew` `11.0.0-rc1`, `save_project` after a live edit wrote the new minimum to
`.kicad_pro`, and `via_stitch_overlap` kept its `ignore` there. KiCad 10
`AS_UNHANDLED` / `AS_UNIMPLEMENTED` refusals, `AS_BAD_REQUEST`, `AS_BUSY`, missing
`constraints`, and stale/failed readbacks were tested with mock IPC servers; no live
KiCad 10 IPC server or other KiCad 10/11 version has been observed for this change.
