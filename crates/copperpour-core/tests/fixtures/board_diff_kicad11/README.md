# `board_diff_kicad11`

Outputs of `LC_ALL=C kicad-cli pcb diff --format json|text|svg` from KiCad 11.0.0-rc1
(package `11.0.0~rc1~ubuntu24.04.1`) for two small boards.

## How they were made

Two 450 x 40 mm boards (wider than the A3 page KiCad's SVG uses) were drafted by a script
and then loaded and saved by KiCad 11 with `kicad-cli pcb upgrade --force`. The newer
board makes these changes:

- moves `R1` from x = 50 mm to 55 mm, turns it 30 degrees, and changes its value from
  `4k7` to `10kΩ`
- widens one track from 0.2 mm to 0.35 mm
- removes one track and adds one at the right end

In the `C` locale, KiCad's text output drops values it cannot write, so `diff.text` omits
the angle and `10kΩ`. `diff.json` keeps both values without units. The source boards are
not committed.

## Files

| File | SHA-256 |
|---|---|
| `diff.json` | `6a3fd3c8a6e70b0435e0d9fd7dc814778bcbb035362655416d0387b99675dac8` |
| `diff.svg` | `2115b2bb7f27c5027afb25e7d7a94fc44f928606ae9b51a0ddfe509532dac74e` |
| `diff.text` | `6eb65e86b0e18a1c11b3085b33becfa596deb4117743868ea0387abbe3e2ed5e` |
