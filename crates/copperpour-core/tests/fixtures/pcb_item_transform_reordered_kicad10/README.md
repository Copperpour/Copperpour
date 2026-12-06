# `pcb_item_transform_reordered_kicad10` fixture

Minimal KiCad 10.0.8 (`10.0.8-1.fc44`) board pair capturing KiCad's own
reordering of footprint `fp_line` children when a footprint is rotated by 90
degrees (#1061).

## Provenance

1. `led_0805_before.kicad_pcb`: created with `pcbnew` Python (`KiCad 10.0.8`) by
   loading stock footprint `LED_SMD:LED_0805_2012Metric` (`D1`, UUID
   `24768968-3854-4b7c-9e97-93aaa75fefc8`) at `(100, 100)` mm and calling
   `pcbnew.SaveBoard`.
2. `led_0805_after_90.kicad_pcb`: opened `led_0805_before.kicad_pcb` in headless
   `pcbnew` (`KiCad 10.0.8`), rotated `D1` by 90 degrees about `(100, 100)` mm
   via `transform_pcb_items`, and saved the board through KiCad IPC
   (`save_project`).

## Resave check and SHA-256

Both boards resave byte-identical on KiCad 10.0.8:

```bash
kicad-cli pcb upgrade --force led_0805_before.kicad_pcb
kicad-cli pcb upgrade --force led_0805_after_90.kicad_pcb
```

```text
6ef2b5d506b47ab6c4ffc5c9cedba20353cc2b8ec4a23b3b325fb5774dd8c6c8  led_0805_before.kicad_pcb
8632c8b1cf7ea5e10d85b89dd96ad7e83518e9c6589d0c9ff4a91471835d73d6  led_0805_after_90.kicad_pcb
```

## Observed `fp_line` UUID order in `D1`

| Layer | Before 90° | After 90° |
|---|---|---|
| `F.SilkS` (3 lines) | `cc99f117…`, `23724a3b…`, `7d0d61a6…` | `7d0d61a6…`, `cc99f117…`, `23724a3b…` |
| `F.Fab` (5 lines) | `46bf5791…`, `dbe55a9b…`, `1c3d0844…`, `0b716254…`, `2526bb6e…` | `0b716254…`, `1c3d0844…`, `46bf5791…`, `2526bb6e…`, `dbe55a9b…` |
