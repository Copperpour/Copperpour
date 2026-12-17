### The Specctra round trip accepts slots, offset copper and shared drills (minor release)

`export_specctra_dsn` no longer refuses a through-hole pad with an oval drill (a slot):
`unsupported through-hole pad <reference>-<number>: oval drill`. The pad's copper is
written as for any other through-hole pad, as KiCad's own Specctra exporter writes it; the
DSN has no drill, round or oval, so the router sees the copper alone. This holds for every
`native_bridge_mode`, and `plan_specctra_ses_import` and `apply_specctra_ses` read such a
board.

- **Offset copper.** A pad whose copper is shifted off its hole (KiCad files the offset
  inside the drill, for a surface-mount pad too) is exported with the copper shifted, as
  KiCad's exporter writes it, and pads that differ only by the offset have padstacks of
  their own. Before, the copper was centred on the hole: export again a board with offset
  pads, and do not route from a DSN written earlier. Native adoption compares the shifted
  copper. A drill, or a slot, that does not lie strictly inside the shifted copper, judged
  against its shape (a circle, an oval, a rounded rectangle or a rectangle; a custom pad
  by its anchor), is refused as one as wide as its copper is: `pad <reference>-<number>
  drill <d> um with its copper offset <x> x <y> um does not lie inside its copper` (`slot
  <x> x <y> um` for a slot).
- **Pads of one copper with different drills.** KiCad names a padstack by its copper, so
  its DSN has one padstack for them; the Rust writer now does the same, and the native
  bridge no longer refuses such a board with `KiCad native DSN gives one padstack '...'
  to pads that the Rust export keeps apart: ...`. This includes custom-shape pads of one
  copper with different drills, which were refused before. The reverse manifest records
  each pad's drill on its pin (`drill_um`: the drill's diameter, or a slot's shorter side;
  nothing in the import reads it) and no longer on a pad's padstack, where only a via's
  remains. A native padstack name that two manifest entries of different geometry would
  share is still refused at adoption.
- **Non-plated slots.** A non-plated oval drill is a keep-out of its oval in the DSN
  image, a `path` as wide as the shorter side plus twice the board's hole clearance, as a
  non-plated round hole is a keep-out circle. KiCad's own DSN covers a slot only as a
  circle of the drill's x size on a circular pad, so native adoption refuses a board with
  one: `KiCad's native DSN has no keep-out for the non-plated slot of <reference>; export
  it with the Rust writer`. `require` is blocked with `plan_blocked`, and `prefer` falls
  back to the Rust writer. The manifest's hole carries `drill_length_um` and
  `drill_direction_degrees` for a slot, and the import checks them against the board.
  Still not covered: a round non-plated hole on a pad that is not circular is adopted with
  no keep-out in KiCad's DSN, as before this change.

The reverse manifest moves to schema 9: `drill_um` on each pin, `offset_x_nm` and
`offset_y_nm` on a padstack, `drill_length_um` and `drill_direction_degrees` on a hole. A
Copperpour release from before this change refuses a schema 9 manifest: export and import
with the same release. A manifest of an earlier schema still imports.

A slot's clearance to other copper is checked by the candidate DRC of `apply_specctra_ses`
under the project's rules, as a round hole's is.
