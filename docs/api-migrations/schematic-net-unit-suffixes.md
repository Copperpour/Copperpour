### Nets named after a unit's pin follow KiCad's unit suffix rules (patch release)

A net named after a pin of a multi-unit symbol, such as `Net-(U2A-+)`, now gets the unit
suffix a KiCad 10.0.9 netlist gives it in these cases:

| Unit setting | Before | Now |
|---|---|---|
| `(unit_name "")` | `U2` | `U2A` |
| `(unit_name "First")`, then `(unit_name "Second")` | `U2First` | `U2Second` |
| Project settings with a fraction, such as `46.9` and `49.9` | `U2A` | `U2.1` |

This changes `net` in `get_component_nets`, `get_pin_connections`, `get_pin_net_name`,
`check_schematic_wire_runs` and `check_connector_pin_signals`, and in the `joined_pins` of
`add_schematic_component` and `batch_place_components`. The schematic table tools
(`add_schematic_table`, `list_schematic_tables` and `edit_schematic_table`) use the same
suffix to link a cell reference such as `${U2A:VALUE}` to its symbol and to show it.

In `exchange_schematic_wires_and_labels`, the `rename.from` of a preview uses the same
name. Take `acknowledge_rename` from a new preview, not one made by an earlier release.

A `(unit_name ...)` on the parent symbol, or one with no value, an unquoted value or extra
tokens, gives no suffix. Before, the first value was used, or the project's notation. Now:

- `net` is `null` when that unit's pin could name the net.
- A table reference to the unit is not linked.
- `exchange_schematic_wires_and_labels` refuses an edit that would rename such a net.

KiCad 10.0.9 cannot load a schematic with any of these except an unquoted value. For that
one, resave the schematic in KiCad: it quotes a word, and drops a number, which leaves
the unit the project's notation. For the others, re-embed the symbol with
`update_symbols_from_library`.

Arguments and response keys are unchanged. Read a net's name again instead of reusing one
stored from an earlier release.
