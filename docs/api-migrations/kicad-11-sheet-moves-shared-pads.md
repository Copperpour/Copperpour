### Sheet moves and splits accept KiCad 11 pins that share a pad (patch release)

When a KiCad 11 pin map puts several pins of a symbol on one pad of the same net, KiCad
writes that pad into the netlist once per pin. `move_schematic_objects_between_sheets`
and `apply_schematic_split` returned `plan_blocked` ("Repeated pin in KiCad netlist")
for every change in such a project, even when that symbol was not part of it.

They now accept the repeated pad and require KiCad to list it as many times after the
change as before. A change that disconnects one of those pins is still refused, and so
is any change in a project where one pad is on two nets. Arguments and responses are
unchanged. Callers can retry a change that was refused for this reason.
