### `get_footprint_info` lists a footprint's attributes (minor release)

`get_footprint_info` now always returns `attributes`, the words of the file's `(attr …)`
block as written, such as `["smd", "exclude_from_bom"]`, or an empty array when it has
none. `set_footprint_metadata`'s `attributes` replaces the whole list, so to add or remove
one attribute, read the list here, change it and pass it back.

A footprint saved by KiCad 11 can list `exclude_from_sim`, which `set_footprint_metadata`
does not accept: passed back, it is refused as `invalid_argument`; left out, it is dropped
with a warning.
