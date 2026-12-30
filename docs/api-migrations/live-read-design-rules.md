### `get_design_rules` and `list_custom_rules` read live KiCad 11 boards (minor release)

Both tools now accept the optional `board_source` selector (`"auto"` default, `"live"`,
or `"saved"`) and read the open board over KiCad 11's IPC API instead of always reading
saved files on disk.

#### Changed behavior

- **`get_design_rules`:** When the exact board is open in KiCad 11 and `board_source` is
  `"auto"` or `"live"`, it reads `GetBoardDesignRules` over IPC (including unsaved editor
  changes), reports `sources.rules: "ipc"`, `source_evidence.board_state: "ipc"`, and
  `source_evidence.excludes_unsaved_editor_state: false`. A reply missing `constraints`
  is refused with `handler_error` rather than falling back to `.kicad_pro`.
- **`list_custom_rules`:** When the exact board is open in KiCad 11 and `board_source` is
  `"auto"` or `"live"`, it reads `GetCustomDesignRules` over IPC and maps KiCad's parse
  status into `exists`, `rules`, and `faults` (no raw status field is returned): no rules
  file sets `exists: false` with empty `rules`/`faults`; an invalid file sets
  `exists: true`, `rules: []`, and `faults` containing KiCad's error text (or a default
  message when empty); a valid file sets `exists: true`, `faults: []`, and structured rule
  objects (`name`, `line: null`, `text: null`, `severity`, `condition` or `null` when
  empty, `layer`, `layer_reported`, optional `layer_note`, `comments`, and `constraints`
  with scaled values in `mm`, `ps`, `deg`, `ratio`, or raw/unitless integers for unitless
  types, `solder_paste_rel_margin`, and unrecognized constraint types). `sources` is
  `{ "rules": "ipc" }` (no `user_layers`, even when `exists: false`),
  `unchecked_properties` is `[]`, and `source_evidence.excludes_unsaved_editor_state` is
  `false`. On KiCad 11.0.0-rc1, `GetCustomDesignRules` parses the `.kicad_dru` file on
  disk and omits `layer_condition` for `outer`, `inner`, and wildcard/user-defined layer
  names; whenever KiCad IPC omits `layer_condition` or sends `CRLM_UNKNOWN`, the rule
  reports `layer: null`, `layer_reported: false`, and a `layer_note` explaining that a
  rule with no layer filter cannot be distinguished from an unreported layer limit. A
  reply with `CRS_UNKNOWN` or an unrecognized status is refused with `handler_error`.
- **Saved fallback and `source_evidence.reason`:** `board_source: "saved"` skips IPC and
  reads the saved files on disk even when the board is open. Under `board_source: "auto"`,
  unreachable KiCad or a board that is not open also reads the saved files on disk with
  the standard `board_source` reason codes (for example `kicad_ipc_unreachable`,
  `kicad_ipc_unreachable_with_editor_lock` or `board_not_open_in_kicad_with_editor_lock`
  when a sibling `.kicad_pro` lock is present for `get_design_rules`,
  `board_not_open_in_kicad`, `explicitly_requested`, or
  `explicitly_requested_after_live_observation`) instead of `saved_snapshot_only`. Under
  `board_source: "live"`, unreachable KiCad returns `editor_unavailable` and a board not
  open returns the wrong-document refusal (never falling back to disk). After a board has
  been observed live in the session and is then lost, `"auto"` refuses with
  `unsafe_file_fallback`; pass `board_source: "saved"` to read the saved file explicitly.
- **KiCad 10:** When the running KiCad answers `AS_UNHANDLED` or `AS_UNIMPLEMENTED`,
  `board_source: "auto"` falls back to the saved `.kicad_pro` or `.kicad_dru` file with
  `source_evidence.reason: "live_capability_unsupported"` and
  `excludes_unsaved_editor_state: true`. `board_source: "live"` refuses with
  `unsupported_capability` (`capability: "live_design_rules"` or `"live_custom_rules"`).
  Other live IPC failures (such as `AS_BUSY`) refuse with `editor_unavailable` without
  substituting saved files.
- **Migration:** Callers that require the saved `.kicad_pro` or `.kicad_dru` file (or
  raw `line`/`text` rule slices in `list_custom_rules`) should pass
  `board_source: "saved"`. Callers receiving `unsupported_capability` on KiCad 10 should
  retry with `board_source: "saved"`.

#### KiCad versions

Live IPC reads were observed on KiCad `11.0.0-rc1` (Linux headless `kicad-cli
api-server`). KiCad 10 live IPC refusals and fallbacks (`AS_UNHANDLED` and
`AS_UNIMPLEMENTED`) were tested with mock IPC servers; no live KiCad 10 IPC server,
other KiCad 10/11 versions, or GUI sessions have been observed for this change.
