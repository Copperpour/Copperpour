### `set_board_stackup` accepts mask and silkscreen materials (minor release)

Existing calls need no changes. On a closed board, `solder_mask` now accepts
`material`, `epsilon_r` (positive) and `loss_tangent` (zero or positive).
`silkscreen` also accepts `material`. Custom names are allowed.

Each setting applies to both enabled sides. Omitted fields keep each layer's
values. When a mask gains a material and has no electrical values, KiCad's
defaults are 3.3 for εr and 0 for loss tangent.

If you supply either number and any enabled mask layer lacks a material,
the tool returns `invalid_argument` without writing. Supply `solder_mask.material`
in the same call so KiCad keeps the numbers.
