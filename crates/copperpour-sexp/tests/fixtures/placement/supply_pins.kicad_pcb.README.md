# MCU supply pins

Saved by KiCad PCB Editor 10.0.8 on Linux. In a blank project, use Copperpour
0.20.0 over IPC to draw a rectangular outline from (90, 90) to (110, 110) mm
with `add_board_outline`. Use `place_component` on F.Cu at zero rotation,
`edit_component` for values, `set_pad_net` for the nets below, then `save_project`.
No schematic or tracks are needed.

| Reference | Stock footprint | Value | Position (mm) | Pads |
|---|---|---|---|---|
| U1 | `Package_QFP:LQFP-32_7x7mm_P0.8mm` | STM32F030K6Tx | 100, 100 | VDD 1 and 17 on +3V3, VDDA 5 on +3V3_A, VSS 16 and 32 on GND |
| C1 | `Capacitor_SMD:C_0402_1005Metric` | 100nF | 93.345, 97.2 | 2 on +3V3, 1 on GND |
| C2 | `Capacitor_SMD:C_0402_1005Metric` | 100nF | 106.655, 102.8 | 1 on +3V3, 2 on GND |
| J1 | `TestPoint:TestPoint_Pad_D1.0mm` | Contact | 91, 97.2 | 1 on +3V3 |
| TP1 to TP5 | `TestPoint:TestPoint_Pad_D1.0mm` | Library default | 94 to 106 in 3 mm steps, 108 | 1 on +3V3 |

That gives +3V3 nine references, one above the automatic pairing limit.
KiCad 10.0.9 `kicad-cli pcb drc --format json` lists the unrouted endpoints
in `unconnected_items`: C1.2 (93.825, 97.2) and U1.1 (95.825, 97.2);
C2.1 (106.175, 102.8) and U1.17 (104.175, 102.8). Each pair is 2 mm apart.
The other VDD pin is 10.35 mm across and 5.6 mm along, or 11.768 mm away.
