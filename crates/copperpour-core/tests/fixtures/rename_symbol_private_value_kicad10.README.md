# rename_symbol private Value fixtures

A library holding KiCad 10.0.8's stock `Device:R` with its Value field marked private,
`(property private "Value" "R" …)`, and KiCad's resave of it after `rename_symbol`
renames `R` to `A_Resistor`. A private Value is still the Value, so it follows the
name when it equalled the old name, and it stays private (#1299).

## Provenance

1. The `R` block of `rename_symbol_source_kicad10.kicad_sym` under that file's header,
   line endings LF, with `private` written before the Value's name, as KiCad writes a
   private field.
2. `kicad-cli sym upgrade --force` (kicad-cli 10.0.8, Linux). The resave was
   byte-identical: KiCad keeps a private Value as written. This is
   `rename_symbol_private_value_kicad10.kicad_sym`.
3. The same library with `R`, its unit blocks and its Value renamed to `A_Resistor`,
   resaved by `kicad-cli sym upgrade --force` (kicad-cli 10.0.8). The resave was
   byte-identical, and is byte for byte the file `rename_symbol` writes for that
   rename. This is `rename_symbol_private_value_renamed_kicad10.kicad_sym`.

KiCad saves a mandatory field under its canonical name: a resave of the source with the
private field named `value` writes `(property private "Value" "R"`, so the lowercase
case is tested on an edited copy of the source.

| Fixture | SHA-256 (first 16) |
|---|---|
| `rename_symbol_private_value_kicad10.kicad_sym` | `701897b31a74bd98` |
| `rename_symbol_private_value_renamed_kicad10.kicad_sym` | `a5690cbc1f24041e` |
