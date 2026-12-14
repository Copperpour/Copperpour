# `easyeda_mapped_graphics_kicad10.kicad_mod`

KiCad 10.0.8's resave of the footprint that `import_jlcpcb_part` writes for
the offline mock bundle in
`served_import_writes_source_footprint_graphics_on_each_layer`
(`crates/copperpour-tools-design/src/tools/easyeda.rs`, issue #1155).

The mock package has two SMD pads and these EasyEDA records, with the package
origin at (100, 100) in EasyEDA units (10 mil):

```text
TRACK~1~3~~95 95 110 95~gge1~0
TRACK~1~3~~110 120 110 120 130 140~gge30~0
TRACK~2~4~~110 90 130 80~gge31~0
CIRCLE~140~150~5~1~12~gge32~0
TRACK~1~1
```

Layer 3 maps to F.SilkS, layer 4 to B.SilkS, and layer 12 to F.Fab. Layer 1
(top copper) is not mapped, so the truncated `TRACK~1~1` is ignored. The
second track's repeated first point gives one line. Source silk replaces the
generated F.SilkS outline and pin-one marker. The generated F.CrtYd rectangle
and F.Fab body outline stay.

## Provenance

1. The test wrote the footprint into a temporary project with Copperpour at
   commit `cfe924da` plus this fix.
2. The footprint was copied into `in.pretty/MOCK-PKG-40P.kicad_mod`, and
   KiCad resaved it:

   ```bash
   kicad-cli --version   # 10.0.8
   kicad-cli fp upgrade --force -o out.pretty in.pretty
   ```

3. `out.pretty/MOCK-PKG-40P.kicad_mod` was committed unchanged.

KiCad loaded every graphic, pad and the courtyard with the coordinates,
sizes, strokes and layers Copperpour wrote. The resave only reformatted the
file, added UUIDs, wrote `(fill no)` for `(fill none)`, and reordered the
graphics.

## Test

`served_import_writes_source_footprint_graphics_on_each_layer` runs the same
import. It then checks that the imported graphics, pads and courtyard match
this fixture, ignoring UUIDs, order and the spelling of an empty fill.

## sha256

```text
da1f97f7b573e1a2feb9a57d448cb2b3a571905076f67aa0ae275a1ae851db4d  easyeda_mapped_graphics_kicad10.kicad_mod
```
