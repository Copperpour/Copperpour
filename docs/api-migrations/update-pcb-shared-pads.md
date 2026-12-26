### `update_pcb_from_schematic` accepts two pins on one pad (patch release)

Issue #1946. In a KiCad 11 project whose pin map puts two pins of a symbol on the same
pad, the call refused the whole board with "appears in more than one net", even with both
pins on one net. KiCad 11's netlist lists such a pad once per pin. On one net the pad is
now read once, with the first pin's function and type, as KiCad reads it. A pad on two
nets is still refused, also when a pin on it is unwired, since KiCad gives that pin a net
of its own. The arguments and the response are unchanged.
