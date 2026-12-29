# DRC reports before and after a ring of tracks cuts a GND pour

kicad-cli 10.0.8's DRC reports on two boards, byte for byte:

- `zone_stitching_kicad10.drc.json`: `zone_stitching_kicad10.kicad_pcb` as committed.
- `zone_stitching_ring_kicad10.drc.json`: that board with four SIG tracks, 0.25 mm wide on
  F.Cu, drawn as a square from (108, 58) to (112, 62) round the GND via at (110, 60).

The F.Cu pour inside the ring no longer meets the pour outside it, so the via and the
B.Cu piece it joins are cut off. GND goes from two unconnected items to three, the new
one `Zone 'gnd_back' [GND] on B.Cu, priority 0` and `Via [GND] on F.Cu - B.Cu`. The ring
touches no copper of its own net, so SIG goes from four to five.

## How they were made

The four tracks were written into a copy of the board, before its closing parenthesis:

```text
(segment (start 108 58) (end 112 58) (width 0.25) (layer "F.Cu") (net "SIG") (uuid …))
(segment (start 112 58) (end 112 62) (width 0.25) (layer "F.Cu") (net "SIG") (uuid …))
(segment (start 112 62) (end 108 62) (width 0.25) (layer "F.Cu") (net "SIG") (uuid …))
(segment (start 108 62) (end 108 58) (width 0.25) (layer "F.Cu") (net "SIG") (uuid …))
```

The board and the copy, as `before.kicad_pcb` and `after.kicad_pcb`, each went through

```text
kicad-cli pcb drc --refill-zones --format json -o <name>.json <name>.kicad_pcb
```

## Tests using these fixtures

- `crates/copperpour-tools-pcb/src/tools/pcb_copper_apply.rs`,
  `a_ring_that_cuts_a_pour_opens_the_pours_net` and
  `nets_opened_is_not_complete_when_kicad_stopped_at_its_limit`: the first report is read
  as the board's and the second as the copy's with a plan on SIG, and only GND is named.
