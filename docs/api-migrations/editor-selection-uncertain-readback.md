### `mutate_editor_selection` says when a change could not be read back (minor release)

Issue #1913. Once KiCad has the change, a failure to prove its result is no longer
reported like a refusal:

| Cause | Before | Now |
|---|---|---|
| The selection cannot be read back after the change | the read's own error, such as `unsupported_capability` or `stale_target` | `mutation_outcome_uncertain` |
| KiCad's answer to the change is lost or unusable | `stale_target` | `mutation_outcome_uncertain` |
| `clear` while an item Copperpour cannot decode is selected | `unsupported_capability` or `stale_target`, nothing cleared | the selection is cleared |

The error's `path` is the `document_path` of the call and its `reason` keeps the cause.
No file is changed. Read the selection with `get_editor_selection` before retrying; if
an item in it cannot be decoded, `clear` it. Like every `mutation_outcome_uncertain`,
the answer is captured as an issue report when capture is enabled.

After such a `clear`, `mutation.before` is `null`, because the earlier selection could
not be decoded. It is an object in every other successful answer.

`get_editor_selection`, `add` and `remove` still refuse a selection holding an item
Copperpour cannot decode, and `readback_mismatch` still means the selection was read
back and is not the one requested.
