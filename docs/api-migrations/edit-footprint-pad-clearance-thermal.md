### `edit_footprint_pad` sets a pad's clearance and thermal relief (minor release)

`edit_footprint_pad` accepts `clearance`, `thermal_bridge_width` and
`thermal_gap` (mm) and `thermal_bridge_angle` (degrees), the last pad controls
of [#26](https://github.com/Copperpour/Copperpour/issues/26). With `match_all`
they apply to every matching pad. Calls without them work as before.

- **Lengths:** a number writes the pad's own override, and `0` is an override
  like any other value. `"inherited"` removes it, so the footprint's value or
  the board's rules (clearance) or the zone's value (width and gap) apply.
  Setting the width also replaces a legacy `thermal_width`.
- **Angle:** a number from 0 to 360, rounded to 0.0001. It is never inherited.
  KiCad's default is 45 for a circle pad, or a custom pad with a circle
  anchor, and 90 for any other; in a file of format 20211014 (KiCad 6) or
  older, it is 90 for every custom pad. As KiCad does, the file leaves out an angle
  equal to that default, judged by the shape the call leaves the pad with.
- **Refused** as `invalid_argument` on the argument, with nothing written: a
  negative length, one beyond the largest KiCad keeps, an angle outside the
  range, any other type, and a `clearance` of `0` in a file of format 20240201
  or older, where KiCad reads it as inherited.
- **Answer:** each setting given is reported as
  `{"previous": …, "current": …}`, read as KiCad reads the pad; pads that
  disagree give a list of the distinct pairs.

A pad stack's per-layer settings are unchanged. `create_footprint` does not take
these arguments: create the footprint, then edit its pads.
