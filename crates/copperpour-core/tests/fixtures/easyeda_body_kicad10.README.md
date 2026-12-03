# EasyEDA component-body footprints, saved by KiCad

Two footprints `import_jlcpcb_part` wrote from the layer-99 body fixtures,
each saved again by KiCad. They check that the body rectangle, the pads, and
the generated courtyard read back from KiCad's own output as the importer
wrote them (#1157).

## Provenance

The served test `served_import_uses_source_body_in_place_of_the_generated_fab_outline`
imported each reduced EasyEDA bundle through `tools/call`. It wrapped the
bundle in the test's offline mock part, so the footprint is named
`MOCK-PKG-40P`. Each written `.kicad_mod` was placed alone in a `.pretty`
directory and saved with `kicad-cli fp upgrade --force -o <out>.pretty
<in>.pretty` (KiCad 10.0.8 on Linux, format 20260206). KiCad on Linux writes
LF line endings.

| Fixture | Source bundle | Body on `F.Fab` (mm) | SHA-256 (first 16) |
|---|---|---|---|
| `easyeda_body_c6186_kicad10.kicad_mod` | `easyeda-c6186-body.json` (AMS1117-3.3, SOT-223) | x −1.85…1.65, y −3.25…3.25 | `a0e0371d9301397e` |
| `easyeda_body_c2834716_kicad10.kicad_mod` | `easyeda-c2834716-holes.json` (20-pin SMT connector) | x −11…11, y −2.5…2.5 | `57b344a3e1f5ce45` |

## What they show

- KiCad keeps each body as one unfilled `fp_poly` on `F.Fab` with stroke
  0.1 mm, at the source position. The corner nearest pad 1 is chamfered:
  (1.65, 3.25) for C6186 and (11, 2.5) for C2834716.
- The two bodies differ in size. For C6186 the body is 3.5 × 6.5 mm, while
  the pad-derived outline it replaces spans the pads instead.
- Pads and the `F.CrtYd` rectangle read back unchanged.
- The courtyard stays pad-derived, as #1157 requires. It does not include the
  body: for C6186 it spans y −3.1…3.1, inside the body's −3.25…3.25. A change
  that grows the courtyard around the body regenerates both fixtures.

## Regenerating

Run the served test with a temporary copy of the written footprint, or call
`import_jlcpcb_part` with the same mock bundle. Then run
`kicad-cli fp upgrade --force -o <out>.pretty <in>.pretty` for each footprint
in its own directory.
