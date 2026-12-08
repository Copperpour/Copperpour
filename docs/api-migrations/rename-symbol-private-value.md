### `rename_symbol` renames a private Value that equals the old name (patch release)

A Value field marked private, written `(property private "Value" "R" …)`, kept the old
name when `rename_symbol` renamed its symbol, and the answer had no `value`. A private
Value that equals the old name now takes the new name, as a public one does, and stays
private; the answer reports it under `value` with `previous` and `current`.
