### `apply_copper`'s dry run with DRC names the other nets a plan opens (minor release)

Part of #1970. The `drc` object of a dry run with `drc: true` gains `nets_opened`: each
net outside the plan that would miss more connections than the board does as it is, as
when new copper cuts its pour. A row is `{net, unconnected_count_before,
unconnected_count_after}`, the largest gain first, then by name. The plan's own nets,
those of the items it removes included, stay in `open_nets`.

The list is whole only when `nets_opened_complete` is true; `nets_opened_diagnostic` says
why it is not, as when KiCad stopped at its limit of 499 missing connections. It is then
empty if that was in the DRC of the board as it is.

The dry run runs kicad-cli's DRC twice for this, side by side and under the same rules. If
either cannot run, the call fails. Callers need no change.
