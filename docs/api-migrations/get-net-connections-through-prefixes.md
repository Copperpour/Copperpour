### `get_net_connections` traces a signal through its series parts (minor release)

With `scope: "project"`, the new optional `through_prefixes` lists reference prefixes,
such as `["R", "FB"]`, and the answer goes on from the named net through the parts that
have them. A prefix is all the letters before the number, so `R` does not take in `RN1`.
Only fitted parts with two pins on the sheets are passed: not one marked Do Not Populate
or excluded from the board, in the default variant. A stacked pin such as `[1,2]` counts
as two. There is no default list, as whether a capacitor passes a signal depends on the
circuit. What a part is for is not looked at: with `R` listed, a termination resistor
leads from one half of a pair to the other.

`far_ends` lists each pin reached on another net, as `pins` does, with its `net` and, in
`through`, the ordered references of the parts on the path. Each pin has one path, one
with the fewest parts. A fitted two-pin part with a listed prefix is never a far end; the
pins of every other part are, and that is how a part that was not passed shows. On the
named net itself it shows only in `pins`.

`stopped_at` lists each part the trace did not go on from: in `through` the parts up to
and including it, the `net` it leads to, and the `reason`:

| `reason` | The net |
| --- | --- |
| `power_symbol` | has a power symbol or a `PWR_FLAG` |
| `power_pin` | has a power input or output pin, and no symbol |
| `already_reached` | is also reached another way, as by a parallel part |
| `open` | has no other part |

A `power_pin` net can be a switch node or a reference. The named net is always walked
from, so to go past such a stop, name the stop's `net` in a second call.

A supply with neither a symbol nor a power pin is walked like a signal. So can be one with
no power pin whose symbol or `PWR_FLAG` is joined to none of its parts on the sheet that
draws it, or, in KiCad 11, is joined only by a contact without a junction dot.

Both lists run nearest first and hold up to `limit` rows (new optional argument, 50 if
left out, 0 for counts only). `far_ends_count` and `stopped_at_count` are full totals, and
`far_ends_truncated` and `stopped_at_truncated` say whether rows are left out. `pins` is
never cut.

`invalid_argument` refuses `through_prefixes` without `scope: "project"`, `limit` without
`through_prefixes`, and a prefix no part of the project has. Without the new arguments,
the answer is as before.
