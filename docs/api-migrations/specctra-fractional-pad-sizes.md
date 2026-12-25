### `export_specctra_dsn` keeps fractional micrometres in pad sizes (patch release)

Issue #1916. Pad sizes were rounded to whole micrometres, so KiCad's own DSN of a board
with a rectangular, oval or circular pad of, say, 0.9004 x 0.9506 mm was refused with
`native DSN changed pad geometry ...` or `DSN circle diameter is not a supported integer`,
as was one with two pads whose sizes round to the same micrometre
(`native DSN maps one pad geometry to inconsistent padstacks`). Sizes are now kept to the
nanometre:

- `native_bridge_mode: "require"` exports such a board instead of refusing it as
  `plan_blocked`, and `"prefer"` uses KiCad's DSN instead of falling back to the Rust
  writer.
- The Rust writer's DSN has the exact sizes, to six figures as KiCad 10 prints them. Pads
  whose sizes differ by less than a micrometre get separate padstacks, so
  `copperpour_pad_*` numbers can shift. Whole-micrometre pads are written as before.
- A plated pad's drill is compared with its copper to the nanometre, and a refusal names
  the exact size, for example `drill 1200.4 um`. A pad up to a micrometre wider than its
  drill, refused before when both rounded to one size, is accepted; one whose hole only
  rounding kept inside its copper is refused.

- A native DSN that lists a via of fractional size which no net's class uses is still
  refused, now with `native DSN via '<name>' is not a round through via`.

The manifest's `size_x_um` and `size_y_um` are still rounded to whole micrometres and its
schema is unchanged. No change to calls is needed; sessions of earlier exports still
import with their own manifests, unless the board now has a pad refused as above.
