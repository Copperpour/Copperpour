### `apply_template` keeps parts on the page and completes the bundled maps (minor release)

`apply_template` used to place every part in one column below
`position_x`/`position_y`, however far that ran past the page. On default A4,
`stm32_minimal` ran to y=405 (#89). When the sheet's drawing area is known, the
column now continues in new columns to the right. Each new column is level with
the first part's top and starts before the next part would reach the frame's
bottom or the title block. Placement measures symbol bodies, pins, and visible
fields. Clearance grows with the widest planned net label, including generated
names and names changed by `net_mappings`. The layout uses the drawing area
read during preflight. Read the placed positions from `components_placed` as
before; they differ from earlier releases.

When the parts still cannot fit inside the frame, for example from a position
near its edge, the call returns `plan_blocked` with `operation: "apply_template"`
and writes nothing. The message names the part and the frame edge it would come
too close to. Move the template away from that edge; for the right or bottom
edge, a larger page or a sheet of its own also helps. When the drawing area
cannot be read, for example on a `User` page size, placement stays one column as
before, and the new `drawing_area_unavailable` field gives the reason (the same
reason `check_schematic_page_fit` reports).

The bundled `usb_c_5v_sink` and `buck_converter` maps now wire every part.
`usb_c_5v_sink` uses `Power_Protection:PRTR5V0U2X` for its ESD protection
instead of a 2-pin `Device:D_TVS` and wires it and the VBUS capacitor.
`buck_converter` wires EN, the input, output and bootstrap capacitors and the
feedback divider; on a sheet with no conflicting labels it reports no
`connections_unresolved` entries. Its switch node keeps the name it had.
