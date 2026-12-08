# Rotated back-side footprint graphics

The `.ipc.bin` files contain the unchanged `Any.value` bytes of
`FootprintInstance` items from KiCad 10.0.8's `GetItems` response for
`KOT_PCB_FOOTPRINT` on Linux. They cover
[#1001](https://github.com/Copperpour/Copperpour/issues/1001).

| Capture | Placement | KiCad DRC library parity |
| --- | --- | --- |
| `issue_1001_d1_reopened.ipc.bin` | `Diode_SMD:D_SMB`, D1 at (40, 95) mm, back, 37° | Match |
| `issue_1001_c1_reopened.ipc.bin` | `Capacitor_SMD:C_0603_1608Metric`, C1 at (115, 95) mm, back, 37° | Match |
| `issue_1001_h1_reopened.ipc.bin` | `MountingHole:MountingHole_3.2mm_M3`, H1 at (100, 100) mm, back, 33° | Match |
| `issue_1001_u1_reopened.ipc.bin` | `Package_TO_SOT_SMD:ATPAK-2`, U1 at (80, 80) mm, back, 79° | Match |
| `issue_1001_bz3_reopened.ipc.bin` | `Buzzer_Beeper:Buzzer_TDK_PS1240P02BT_D12.2mm_H6.5mm`, BZ3 at (180, 100) mm, back, 33° | Match |
| `issue_1001_d1_edited.ipc.bin` | Same D1 placement with a 0.1 mm edit to one silkscreen segment endpoint | `lib_footprint_mismatch` on D1 |

These source fixtures are byte-for-byte copies from KiCad 10.0.8's stock libraries.

| Fixture | Stock path under the KiCad footprint directory | SHA-256 |
| --- | --- | --- |
| `issue_1001_d_smb_kicad10.kicad_mod` | `Diode_SMD.pretty/D_SMB.kicad_mod` | `e25e9f4acef5b55585afebc48c685e151fd0d2f33a5c3c61f9fdf0389e19ae67` |
| `issue_1001_atpak_2_kicad10.kicad_mod` | `Package_TO_SOT_SMD.pretty/ATPAK-2.kicad_mod` | `7a30fba74c7c1f50f0d56ba1e1092a68b4c3f75d66cffe7bf616ce52a69ed143` |
| `issue_1001_tdk_buzzer_kicad10.kicad_mod` | `Buzzer_Beeper.pretty/Buzzer_TDK_PS1240P02BT_D12.2mm_H6.5mm.kicad_mod` | `34d4627033ab522a0e045c651129f1c4f611c2038b14201900c81fa0cca26238` |

The cases reuse `c_0603_1608metric_kicad10.kicad_mod` and
`issue_254_mountinghole_3.2mm_m3_kicad10.kicad_mod` from earlier captures.

## Regeneration

Use KiCad's `pcbnew` Python bindings to create a two-layer `BOARD` and load
the stock footprints with `FootprintLoad`. Set their library IDs, references
and positions, add them to the board, flip each with `FLIP_DIRECTION_TOP_BOTTOM`
about its position, set its angle with `SetOrientationDegrees`, and write with
`SaveBoard`.
Open with PCB Editor. Run the installed Copperpour 0.18.0 dry run and apply with
its returned revision, then call `save_project`. Open the saved board in a fresh
PCB Editor and capture the cases listed above. These captures span three boards.
D1 and C1 were placed together. H1 and U1 were placed together with another
stock footprint. BZ3 was placed on a separate stock test board.

For the edited capture, repeat board creation and shift the first front-silkscreen
segment's end X by 100,000 nm on D1 before adding, flipping and rotating it.
Write with `SaveBoard`, open it in PCB Editor, and capture D1.

The DRC oracle was `kicad-cli pcb drc --format json --severity-all` on the stock
boards and the edited D1 board. The fixture boards have no outlines.

| Placement | Native IPC coordinate before save | After reopening |
| --- | --- | --- |
| C1, segment start Y | 95491907 nm | 95491906 nm |
| H1, circle radius point Y | 98120995 nm | 98120994 nm |
| U1, polygon vertex X | 82304681 nm | 82304680 nm |
| BZ3, arc midpoint X | 176583733 nm | 176583732 nm |
