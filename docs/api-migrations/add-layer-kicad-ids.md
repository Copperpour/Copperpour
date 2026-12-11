### `add_layer` writes the id and type KiCad gives the layer (patch release)

`add_layer` wrote every layer under the first id from 1 to 30 the board left free, and
typed it `signal` unless told otherwise: on a two-layer KiCad 10 board, `User.1` became
`(4 "User.1" signal)`, where KiCad writes `(39 "User.1" user)`. It now writes the id KiCad
10 gives the name, and `layer_type` defaults to `signal` on copper and `user` on any other
layer. The response's `id` and `type` are what was written.

A type KiCad does not write for the layer is refused as `invalid_argument` on
`layer_type`: copper takes `signal`, `power`, `mixed` or `jumper`, `User.1`..`User.45`
take `user`, `front` or `back`, and the other layers `user`. A layer already in the table
is refused as `invalid_argument` on `layer_name`; it used to be written a second time. So
is `Rescue`, which KiCad loads and drops at its next save. The `plan_blocked` refusal for
ids 1 to 30 all in use is gone.

KiCad does not read the ids in the table, so a board written before loads as it did, and
KiCad's next save gives its layers their ids.
