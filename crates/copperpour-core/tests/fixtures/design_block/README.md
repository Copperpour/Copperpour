# `design_block` fixtures

Boards for `save_pcb_design_block` and `apply_pcb_design_block`, written by KiCad
10.0.9's `pcbnew` with `generate.py`:

    python3 -I generate.py <new out folder>

- `board.kicad_pcb`: a four-layer board. The group "Filter" holds R1, C1, their tracks,
  an arc, a blind via to In1.Cu, a through via, a filled zone, a silkscreen line and a
  text. J1 and one track feed it from outside. R2 and C2 are a second filter's
  footprints, on the same symbols of another sheet, and one track feeds R2.
- `carried.kicad_pcb`: the group's items but its footprints, on the second filter's nets,
  turned by 30 degrees and moved so that R1 lands on R2, with `pcbnew`'s own `Rotate` and
  `Move`. `MULTICHANNEL_TOOL::copyRuleAreaContents` makes the same calls.

The footprints are drawn by the script, so nothing from KiCad's libraries is in them.

SHA-256:

| File | SHA-256 |
| --- | --- |
| `board.kicad_pcb` | `fc8f7e7904f957491ccdcd0c493a268db95e5a4b0d834bc19d5a7a5ae0ce69ca` |
| `carried.kicad_pcb` | `37177ed7f45f46ec4fc2871af11a6d20ebb0463642538b97c74660e06b935934` |
