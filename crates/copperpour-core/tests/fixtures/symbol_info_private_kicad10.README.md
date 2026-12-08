# Private symbol field fixture

`symbol_info_private_kicad10.kicad_sym` is a library holding KiCad 10.0.8's stock
`Device:Crystal_GND24`, whose fields `KLC_S3.3` and `KLC_S4.1` are private:
`(property private "KLC_S3.3" "…")`. `get_symbol_info` must report them under their own
names (#1295).

## Provenance

1. The `Crystal_GND24` block of KiCad 10.0.8's `share/kicad/symbols/Device.kicad_sym`,
   copied unchanged under the stock library's header, line endings LF.
2. `kicad-cli sym upgrade --force` (kicad-cli 10.0.8). The resave was byte-identical to
   the copy apart from line endings, which were normalised to LF.

SHA-256: `84b419f45f564b391ab81579eb3c84f301ffad816f7488f98a13129a16073b3b`.
