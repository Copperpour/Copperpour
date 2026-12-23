# KiCad 11's page settings over IPC

What KiCad 11.0.0-rc1 answered to `GetPageSettings` (#76), as the bytes of the
reply's `kiapi.common.types.PageSettings` (its `Any.value`), and the `(paper …)`
it then saved for the same page. KiCad 10 answers the command with `AS_UNHANDLED`.

| File | Page | KiCad then saved | Bytes | SHA-256 |
|---|---|---|---|---|
| `page_settings_a3_portrait_kicad11_ipc.bin` | A3, portrait | `(paper "A3" portrait)` | 4 | `8c7aa308bbba50baa900c697974c0d07d1f33219f78f84463ef3e2712ffd14df` |
| `page_settings_us_letter_kicad11_ipc.bin` | US Letter, landscape | `(paper "USLetter")` | 4 | `b3a3aaed4fa1ce04b5731098fac3ff997a48ca469dfac538b607b38a9a22e1f0` |
| `page_settings_user_tall_kicad11_ipc.bin` | Custom, 279.4 by 431.8 mm | `(paper "User" 279.4 431.8)` | 18 | `d056e1161d3efdfc1637a5cb03a640aece94979e3081f0b1bf2c0c947b43572e` |

Captured on 2026-12-23 on Linux from `kicad-cli api-server` of the
`kicad/kicad:11.0.0-rc1` Docker image, with a copy of
`six_layer_power_planes_kicad10.kicad_pcb` open. Each page was set with
`SetPageSettings` and read back before the board was saved. The replies hold no
paths: `drawing_sheet` is empty.
