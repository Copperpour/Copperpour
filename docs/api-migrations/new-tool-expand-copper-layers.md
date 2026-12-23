### New tool `expand_copper_layers` (minor release)

Issue #80. Adds `expand_copper_layers` to `pcb_copper` to add inner copper layers to the
board open in KiCad through `SetBoardEnabledLayers`, up to an even total of 32. It is
live-only with no file fallback; use `add_layer` (`pcb_board`) for a saved board KiCad
does not hold open.

Arguments: `board`, `copper_layer_count` (even, 4 to 32, above expected),
`expected_copper_layer_count` (even, 2 to 30, matching `get_layer_list`), and `dry_run`
(default `true`). A dry run returns `previous_copper_layer_count`, `copper_layer_count`,
`changed_count`, `added_layers`, and `source: "ipc_plan"`. Applying sends every enabled
layer back to KiCad (KiCad deletes items on omitted layers), reads the layer set back,
and returns those fields plus `enabled_layers`, `source: "ipc_readback"`, `saved: false`
and a reminder `note`.

Refusals change nothing:

- `invalid_argument`: target not above expected, or a count that is odd or out of range.
- `stale_target`: open board's copper count differs from `expected_copper_layer_count`.
- `wrong_document`: requested board differs from the one open in KiCad.
- `unsupported_capability`: running KiCad does not support `SetBoardEnabledLayers`.

Overlapping applies through one server process are serialized, so the later call reads
the new count and returns `stale_target`. Do not change layers in KiCad while an apply
runs, because `SetBoardEnabledLayers` cannot refuse a stale layer list.

A failed or mismatched readback returns `mutation_outcome_uncertain`; a lost reply
returns `ipc_outcome_unknown`. Inspect the board with `get_layer_list` before retrying.

KiCad records no undo step, and KiCad 10 does not mark the board as modified, so it can
close without asking to save: the caller must save. The tool does not save the board and
does not edit the physical stackup (it still omits the new inner layers; set it in Board
Setup before fabrication).
