# EasyEDA lead artwork and marking footprints, saved by KiCad

Two footprints `import_jlcpcb_part` wrote with layer-100 lead artwork and a
layer-101 marking circle, each saved again by KiCad. They check that the
artwork on `User.4` and `User.5` reads back from KiCad's own output as the
importer wrote it (#1167).

## Provenance

The served test `served_import_preserves_lead_artwork_and_markings_on_user_layers`
imported each reduced EasyEDA bundle through `tools/call`: the package fixture
for the part with the records from `easyeda-lead-marking-artwork.json` added.
It wrapped the bundle in the test's offline mock part, so the footprint is
named `MOCK-PKG-40P`. Each written `.kicad_mod` was placed alone in a `.pretty`
directory and saved with `kicad-cli fp upgrade --force -o <out>.pretty
<in>.pretty` (KiCad 10.0.8 on Linux, format 20260206). KiCad on Linux writes
LF line endings.

| Fixture | Source bundles | Artwork | SHA-256 (first 16) |
|---|---|---|---|
| `easyeda_artwork_c2834716_kicad10.kicad_mod` | `easyeda-c2834716-holes.json`, `easyeda-lead-marking-artwork.json` (20-pin SMT connector) | 20 lead polygons, 1 marking circle at (11, 4) | `af45af431c549824` |
| `easyeda_artwork_c6186_kicad10.kicad_mod` | `easyeda-c6186-body.json`, `easyeda-lead-marking-artwork.json` (AMS1117-3.3, SOT-223) | 4 lead polygons, 1 marking circle at (3.4, 3.25) | `92e101eca8192bd5` |

## What they show

- KiCad keeps each lead region as a filled `fp_poly` on `User.4` with a zero
  stroke, at the source vertices, and each marking as an unfilled
  `fp_circle` on `User.5` with the source radius and stroke.
- KiCad writes the fill as `yes` and `no` where the importer writes `solid`
  and `none`. The served test treats both spellings of each as the same fill.
- The four C6186 `cutout` regions are not in the footprint.
- C2834716 also keeps its top silkscreen circle on `F.SilkS`.

## Regenerating

Run the served test with a temporary copy of the written footprint, or call
`import_jlcpcb_part` with the same mock bundle. Then run
`kicad-cli fp upgrade --force -o <out>.pretty <in>.pretty` for each footprint
in its own directory.
