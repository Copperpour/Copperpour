### `export_specctra_dsn` exports footprint rule-area keep-out zones (minor release)

`export_specctra_dsn` previously refused every board containing a `(zone …)` inside a
footprint (`plan_blocked: "unsupported routing profile: footprint <ref> contains a
zone"`), which blocked autorouting boards using KiCad's stock
`RF_Module:ESP32-S3-WROOM-1` and other footprints carrying antenna keep-out zones.

Footprint rule-area zones (`keepout` / `placement`) are now exported into the Specctra
DSN `(structure (keepout …))` section and recorded in the manifest's `rule_areas`
inventory for SES route validation, across both KiCad 10 board-coordinate boards
(`version < 20260616`) and KiCad 10.99/11 footprint-frame boards (`version >=
20260616`). Canonical copper layers listed on a footprint rule area (such as the 32
copper layers on `ESP32-S3-WROOM-1`) are intersected with the board's enabled copper
stack, while non-copper layers, footprint copper zones, nets, placement rooms, arcs,
cutouts, and off-grid vertices remain refused. Callers need no input changes.

Footprint keep-outs export through the Rust writer (`native_bridge_mode: "disable"` or
`"prefer"` fallback); KiCad's native DSN writes them in the component `library` image
rather than `structure`, so native adoption fails closed (`plan_blocked` under
`require`, fallback to the Rust writer under `prefer`).
