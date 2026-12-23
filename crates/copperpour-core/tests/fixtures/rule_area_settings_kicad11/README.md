# `rule_area_settings_kicad11`

One board as KiCad 11.0.0-rc1 saved it before and after two live edits (#1775).
KiCad's API does not carry the copper zone settings of a rule area
(`ZONE::Serialize`), so KiCad resets them to its defaults in every rule area an
update sends back. A rule area does not use them.

| Item | What it is |
|---|---|
| `Y1` | the stock `Oscillator_SMD_SeikoEpson_TG2520SMN-xxx-xxxxxx-4Pin_2.5x2.0mm`, which owns a rule area |
| `Y2` | the same footprint, its rule area locked |
| `5ea120d7…` | a rule area of the board |

## What KiCad changed

`after_transform_45.kicad_pcb` is `before.kicad_pcb` after `transform_pcb_items`
turned all three by 45° about 100/100 mm. `after_teardrops.kicad_pcb` is
`before.kicad_pcb` after `set_teardrop_settings` enabled teardrops on `Y1`.

| Rule area | Setting | Before | After |
|---|---|---|---|
| `Y1`, `Y2` | `min_thickness` | 0.254 | 0.25 |
| `Y1`, `Y2` | `thermal_gap`, `thermal_bridge_width` | 0.508 | 0.5 |
| `Y2` | `locked` | yes | gone |
| board | `min_thickness` | 0.4 | 0.25 |
| board | `thermal_gap` | 0.7 | 0.5 |
| board | `thermal_bridge_width` | 0.6 | 0.5 |

The lost lock is a real loss, and Copperpour reports it. So is the angle of
`Y1`'s `${REFERENCE}` text in `after_teardrops.kicad_pcb`, 90° before and 0°
after: a KiCad 11.0.0-rc1 bug (kicad#26164), fixed after it in `b29b6329`.

## Provenance

KiCad 10.0.9's `pcbnew` Python built the board from the stock footprint on
2026-12-23. `kicad-cli api-server` of the `kicad/kicad:11.0.0-rc1` Docker image
opened it, and `save_project` wrote each file. The edits were made by Copperpour
at `b574f178`, before the fix. Each file resaves byte-identical there:

```bash
kicad-cli pcb upgrade --force before.kicad_pcb
```

```text
78055c5d30d3c039c4a3428547c658a99413aee9248bce3130cdfe0d0961137c  before.kicad_pcb
eee62704a97e1725e1fca26d3faa0d008645c15f4514fd193a863fb7fcac271a  after_transform_45.kicad_pcb
003cd4da9c336bff14cd39281d50d331fd655178e239406c5a8547e6ff90ab06  after_teardrops.kicad_pcb
```
