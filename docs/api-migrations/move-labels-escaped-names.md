### `move_labels_by_offset` accepts displayed slash names (patch release)

Pass either `I2C/BUS` or `I2C{slash}BUS` to move labels stored as `I2C{slash}BUS`.
On a sheet holding labels saved with both spellings, a call with either
spelling now moves all of them, where it used to move only those saved with
the spelling given. The move preserves the saved label text. The argument
format is unchanged.
