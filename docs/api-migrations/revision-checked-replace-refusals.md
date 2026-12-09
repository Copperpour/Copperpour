### Revision-checked file replacement refuses symbolic links and late saves (patch release)

The tools that replace an existing file only while it still holds the text they read,
among them the bus tools (`add_bus`, `batch_add_bus`, `add_bus_entry`,
`connect_pins_to_bus`), `set_layer_constraints`, `replace_board_outline` and the tools
that edit a symbol library, answer differently in three cases (#1238, #1319):

- When there is something to write, a symbolic link or another non-regular entry as the
  file is refused as `invalid_write_target`, as `add_wire` already refused it, and nothing
  is written. Before, the tool read the file the link names, then renamed its new file
  over the link itself, so the link became a regular file, the original stayed unchanged,
  and the call reported success. Pass the actual file path.
- A save by another program while the new file is being written, after the first
  comparison, is refused as `conflict`, and that save is kept. Before, the rename replaced
  it. Reload the file and retry.
- A failure after the new file has replaced the old one, such as a failed directory sync,
  is `mutation_outcome_uncertain` instead of a handler error. Read the file back before
  retrying.
