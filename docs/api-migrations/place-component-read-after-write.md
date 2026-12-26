### `place_component` reports reads that fail after a live placement (minor release)

Issue #1925. On a live board, `place_component` reads the board again after KiCad has
created the footprint. When one of those reads failed, the tool could answer that the
placement was not written, although the footprint was on the board.

- **3D models could not be read:** the call now succeeds, since the placement was already
  confirmed. `models` is `null` instead of a list, and `warning` says why. An empty list
  still means that the footprint has no models. To read them later, call
  `set_placed_footprint_models` with `mode: "inspect"`. That call looks the footprint up
  by reference, which another footprint may carry by then, so compare the `kiid` it
  returns with the one `place_component` returned.
- **New field:** a live placement returns the footprint's `kiid`.
- **Footprint gone by that read:** the answer is `mutation_outcome_uncertain`.
- **Another footprint with the same reference:** the model read, the flip and the removal
  after a failed flip go by the new footprint's KIID, so they never read or change the
  other one.
- **`layer: "B.Cu"`, footprint not confirmed on B.Cu after KiCad's flip:** the answer is
  always `mutation_outcome_uncertain` with `operation: "place_component"`. Depending on
  the read it was a refusal, `ipc_outcome_unknown`, or `operation: "flip_component"`.
- **`layer: "B.Cu"`, flip failed and the new footprint could not be removed again:** the
  answer is `mutation_outcome_uncertain`, with both causes in `error.reason`, instead of a
  refusal or `ipc_outcome_unknown`. A flip that fails with a confirmed removal is still
  a refusal.
- **`layer: "B.Cu"`, new footprint renamed or gone before the flip:** the answer is
  `stale_target`. The message says whether the footprint was removed again or was no
  longer on the board.

On `mutation_outcome_uncertain`, `error.path` names the footprint and its KIID. Inspect the
board in KiCad before placing the part again.
