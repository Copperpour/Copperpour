### `add_layer` adds inner copper in pairs and refuses an odd copper count (minor release)

`add_layer` added inner copper one layer at a time, so `In1.Cu` on a two-layer board left
three copper layers (#1426). KiCad 10.0.8 loads that board once and saves all three into
its copper run, and then cannot load what it saved: "3 is not a valid layer count". A call
that adds copper is now refused as `invalid_argument` on `layer_name` (or `layer_names`)
when the board would be left with an odd copper count. The message names the count and,
when one inner layer is all that is missing, that layer. Nothing is written.

The new `layer_names` argument, used instead of `layer_name`, adds several layers in one
write, for example `["In1.Cu", "In2.Cu"]` to go from two copper layers to four. Each name
gets the checks `layer_name` has, `layer_type` applies to each, and they are written
together or not at all. Its answer is `added_layers`, with each layer's `name`, `id` and
`type`. `layer_name`'s answer is unchanged; giving both arguments is refused. The schema
now requires only `board`, since either argument names the layers; a call with neither is
refused as before. A pair takes one `layer_type`, so two inner layers of different types,
such as `In1.Cu` as `power` and `In2.Cu` as `signal`, can no longer be added.

Inner copper must also be `In1.Cu`..`In<N-2>.Cu` without a gap. `In3.Cu` and `In4.Cu` on a
two-layer board are refused: KiCad loads them, but its Board Setup enables `In1.Cu` and
`In2.Cu` in their place when it applies the layers.

New copper is written into the leading copper run before `B.Cu`, where KiCad writes it;
before, it went after the last layer of the table. On a board an earlier `add_layer`
left with three copper layers, adding the missing layer repairs it, and its appended inner
layer moves into the run. A call that adds no copper is checked and written as before,
after the last entry, whatever copper the board has. A call that adds copper to a board
whose table names a copper layer twice is refused as `malformed_file`, and nothing is
written: in the copper run KiCad counts both entries. KiCad loads a repeat past the run,
but saves a repeat in the run once, into a file it cannot open again.

As a last check before it writes copper, `add_layer` reads the copper run of the layer
table it is about to write as KiCad 10.0.8 reads it, by type: the leading entries of a
type KiCad counts as copper. The run must be every copper layer of the table, each once
with a copper type, an even count, `F.Cu`, `In1.Cu`..`In<N-2>.Cu`, `B.Cu`, and must hold
every layer the call adds. A table that fails it is refused as `plan_blocked` and nothing
is written: for example one whose `In1.Cu` is typed `user`, which KiCad cannot load at
all. Other entries of the table are not checked here.