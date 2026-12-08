# `rule_areas_esp07_kicad10.kicad_mod`

KiCad 10.0.8's stock `RF_Module:ESP-07`, byte for byte. Its antenna keepout,
a rule area on every copper layer, spans x -23..23 mm and y -25.6..-6 mm,
past the footprint's ±9.1 × ±10.85 mm courtyard. The sync test
`an_added_footprint_is_staged_clear_of_the_board_with_its_rule_areas` stages
it beside a board and requires the keepout to stay clear of it (#1244).

| | |
|---|---|
| KiCad | 10.0.8 (Linux package, Ubuntu 24.04) |
| Source | `/usr/share/kicad/footprints/RF_Module.pretty/ESP-07.kicad_mod` |
| SHA-256 | `57718ea6e30ba692b558ffe6285e6c76717f56af44372003f8eb6c32da757c1c` |
| Bytes | 9733 |

Redaction: none needed. The printable strings are UUIDs, the stock
description, keywords and datasheet URL, the keepout notes on `Cmts.User`,
and the stock 3D model path `${KICAD10_3DMODEL_DIR}/...`.
