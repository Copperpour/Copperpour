### Board readers identify saved names and unavailable nets (minor release)

`sources.layer_user_names` identifies the saved-board origin of `layers[].user_name`,
including when the same layer has a different live `display_name`. It is `unavailable`
if the saved layer table could not be read.

Each layer now has a `display_name_source`: `ipc`, `saved_board`, or `derived`.
`derived` means the tool used the canonical layer name because the live name lookup
did not return a name. When any live name falls back, `sources.layer_names` changes
from `ipc` to `per_layer`; read `display_name_source` on each row.

If `get_netclasses` can read the project definitions but cannot read the saved PCB
nets, `source_evidence.board_state`, `sources.board_nets`, and `sources.matched_nets`
are `unavailable`. The legacy `nets_on_board: 0` and `matched_nets: []` placeholders
remain; only interpret them as checked values with available source evidence.

When `board_source: "auto"` falls back to the saved board with no sibling
editor lock, `source_evidence.detail` no longer claims the file was read if
KiCad IPC is unreachable, has no PCB editor at the endpoint, or does not
implement listing open documents. This affects `get_board_info`,
`get_board_extents`, `get_layer_list`, `list_zones`, `get_component_pads`,
`get_pad_position`, `score_placement`, `get_placement_overview`,
`check_clearance`, and `get_netclasses`. Source and reason codes for those
fallbacks are unchanged on successful reads.

The `get_netclasses` `nets_source` text also reflects this fallback wording
and now says "saved board nets unavailable" when it cannot read the saved nets.
