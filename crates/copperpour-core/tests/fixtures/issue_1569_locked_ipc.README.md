# `issue_1569_locked_{before,after}_*.ipc.bin`

Four `kiapi.board.types.FootprintInstance` messages, serialised verbatim as
KiCad 10.0.8's IPC API returned them, before and after a live
`update_footprints_from_library` commit on a 2-layer board containing two
locked footprints (`#1569`).

## Provenance

| | |
|---|---|
| KiCad | 10.0.8 (`kicad-cli --version` -> `10.0.8`), `pcbnew` under headless Weston (`KICAD_CONFIG_HOME` isolated) |
| Source board | Scratch 2-layer board built with `pcbnew` Python from committed KiCad 10.0.8 fixtures: `C1` (`Capacitor_SMD:C_0603_1608Metric` from `c_0603_1608metric_kicad10.kicad_mod`, `SetLocked(True)`, pad `1` on `VCC`, pad `2` on `GND`) and `Q1` (`OptoDevice:Osram_SFH2201` from `custom_pads_sfh2201_kicad10.kicad_mod`, `SetLocked(True)`). |
| Library change for `after` | Replaced `(descr ...)` on `C_0603_1608Metric.kicad_mod` with `(descr "Updated C_0603 description (#1569)")` and on `Osram_SFH2201.kicad_mod` with `(descr "Updated SFH2201 description (#1569)")`, then ran `update_footprints_from_library` (`UpdateItems` committed in KiCad). |
| Transport | `GetItems(KOT_PCB_FOOTPRINT)` over the isolated `api.sock` before and after `UpdateItems`, followed by `save_project` and `kicad-cli pcb drc --format json --severity-all`. |
| Captured | 2026-12-19 |

## Observed KiCad 10.0.8 lock behavior and DRC oracle

| Check / field | `before` (`GetItems`) | `after` (`GetItems`) | Saved `.kicad_pcb` / `kicad-cli` oracle |
|---|---|---|---|
| `FootprintInstance.locked` (`C1`, `Q1`) | `LS_LOCKED` (`2`) | `LS_LOCKED` (`2`) | `(locked yes)` on both footprints (lines 91, 238) |
| Every `Pad.locked` (`C1` pads `1`, `2`; `Q1` paste pads and custom pads `1`, `2`) | `LS_LOCKED` (`2`) | `LS_LOCKED` (`2`) | Zero per-pad `(locked yes)` clauses in saved `.kicad_pcb` |
| Child `BoardGraphicShape`, `BoardText`, custom `Field.text`, `custom_shapes[*]` | `LS_UNLOCKED` (`1`) | `LS_UNLOCKED` (`1`) | Zero child `(locked yes)` clauses |
| `kicad-cli pcb drc --format json --severity-all` (`lib_footprint_mismatch`) | — | — | `0` `lib_footprint_mismatch` violations |

## Files

| File | Bytes | SHA-256 (first 16) |
|---|---:|---|
| `issue_1569_locked_before_C1.ipc.bin` | 2990 | `e8bdf13efd2a5a24` |
| `issue_1569_locked_before_Q1.ipc.bin` | 7054 | `a2b60c8bed46d2ee` |
| `issue_1569_locked_after_C1.ipc.bin` | 2792 | `cf4f551b92658e9c` |
| `issue_1569_locked_after_Q1.ipc.bin` | 6788 | `8617420d4d9a2de1` |

The library sources (`c_0603_1608metric_kicad10.kicad_mod` and
`custom_pads_sfh2201_kicad10.kicad_mod`) are already committed in this
directory.

## Validation debt

Inherited `Pad.locked = LS_LOCKED` on locked footprints was observed directly
on KiCad 10.0.8 (Linux). KiCad 10.0.9 and Windows remain unobserved.

## Redaction

Nothing was removed. The captures contain only stock KiCad library strings,
net names `VCC` and `GND`, protobuf type URLs, and KIIDs. No board path,
username, or hostname appears.
