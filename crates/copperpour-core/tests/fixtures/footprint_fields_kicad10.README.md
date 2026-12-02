# Footprint field placement fixtures

Footprints for `field_placements` on `set_footprint_metadata` (#1080). All four
were written by KiCad 10.0.8's own footprint writer through its Python
(`pcbnew.PCB_IO_KICAD_SEXPR().FootprintSave`, Windows build).

## Provenance

1. `footprint_fields_kicad10.source.kicad_mod`: the stock
   `Resistor_SMD:R_0603_1608Metric`, loaded and saved unchanged.
2. `footprint_fields_kicad10.hidden.kicad_mod`: loaded from the source, then:
   - Reference: hidden, layer F.Fab (`SetVisible(False)`, `SetLayer`);
   - Value: moved to (0, 2.5), 0.6 mm wide by 0.8 mm high, 0.12 mm thick;
   - Datasheet: shown on F.Fab at (-1.5, -2), turned 90 degrees.

   Then saved.
3. `footprint_fields_kicad10.styled.kicad_mod`: loaded from the source, then:
   - Reference: turned 90 degrees at (1.2, -1.5), `SetBold(True)` (which also sets
     the stroke to KiCad's bold thickness, 0.2 mm), italic, knockout;
   - Value: hidden;
   - Description: shown on User.1.

   Then saved.
4. `footprint_fields_kicad10.mirrored.kicad_mod` (#1085's follow-up): loaded from a
   resave of the stock footprint, then:
   - Reference: layer B.SilkS, `SetMirrored(True)`, aligned left and top
     (`SetHorizJustify`, `SetVertJustify`);
   - Value: aligned right.

   Then saved. The stock file has no UUIDs, so this resave got new ones; they were mapped
   onto the source fixture's, item by item, so the file differs from the source only
   by those three lines.

KiCad's Python load gives every field a new UUID, even when told to keep them; the
graphics keep theirs. So the generator copied the source's field UUIDs back into
both variants, field by field. That is the only edit to KiCad's output.
`kicad-cli fp upgrade --force` keeps every UUID, and resaves both variants
byte-identically. Line endings were normalised to LF.

SHA-256:

- source `6c0a9c3cb80f0fb2374f80572c91ae98675d933421073f404b8b32b054443622`
- hidden `3e9d4dab5b9fe3d451aa9414c106e25f8b893722ba6ccc22b7f7f44b75c74843`
- mirrored `057f9e3f796d818043335e11395b15ceb2083957c0ecf04f0f4359f2dce99ebe`
- styled `bad1d5e4fee268d76e9c9fc05a5942f489999beca83ffe0b15956266ad254123`
