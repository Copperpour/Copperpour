# A footprint file with KiCad 11's root

`footprint_lib_root_kicad11.kicad_mod` is a library footprint as KiCad 11 saves it: the
`(footprint …)` is nested in a `(kicad_footprint_lib …)` root, which holds the file's
format version (#1760).

## Provenance

`c_0603_1608metric_kicad10.kicad_mod`, the stock `Capacitor_SMD:C_0603_1608Metric` of
format 20260206, was copied to `in.pretty/C_0603_1608Metric.kicad_mod` and converted by
KiCad 11.0.0-rc1's own writer (`kicad/kicad:11.0.0-rc1` Docker image, Linux):

```bash
kicad-cli fp upgrade --output out.pretty in.pretty
```

Nothing was edited by hand.

SHA-256: `1c0cae5e4df0003710fa22acae7f42ce6a94c55e8f9bcb58a6cefd50b3e79b2f`

## What it shows

| Case | In the file |
|---|---|
| The root | `(kicad_footprint_lib …)` around one `(footprint …)` |
| The format version | `(version 20261031)` on the root; the footprint has none |
| The rest of the footprint | the items KiCad 10 writes, with UUIDs |

KiCad 11 reads the footprint by the root's version (`PCB_IO_KICAD_SEXPR_PARSER`, the
`T_kicad_footprint_lib` case). KiCad 10.0.9's `kicad-cli fp upgrade` answers
`Unable to load library` for this form.
