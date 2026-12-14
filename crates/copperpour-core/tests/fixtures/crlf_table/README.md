# CRLF table fixture

`RoyalBlue54L-NFC-Antenna.kicad_sch` backs the CRLF table test
(`src/tools/crlf_table_tests.rs`, #1513): a root sheet whose every line ends in
CRLF, as KiCad saves it on Windows, with the footer KiCad writes for a root
sheet in its project, `(sheet_instances …)` and a top-level
`(embedded_fonts no)`.

## Provenance

- Installed corpus: KiCad 10.0.9 for Windows
- Demo path: `royalblue54L_feather/nfc_antenna/RoyalBlue54L-NFC-Antenna/RoyalBlue54L-NFC-Antenna.kicad_sch`
- Source file format: `20250114`
- Source generator/version: `eeschema` / `9.0`
- Licence: CERN-OHL-P v2, the demo's `LICENSE`
- SHA-256:
  `5D7439AF95848717C4A8397643806859F3EA15550D5BC5D837BED6E2516E5372`

It is committed byte for byte as installed: 245 lines, every one ending in
CRLF, no bare LF. It holds one symbol, `J1` (`Connector_Generic:Conn_01x02`).

KiCad writes this footer only when it saves the sheet in its project: the root
instance gives `sheet_instances`, and the schematic's first top-level sheet
gets `embedded_fonts` (`SCH_IO_KICAD_SEXPR::Format`,
`eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr.cpp`). `kicad-cli sch upgrade
--force` 10.0.9 on Windows, even with the project file beside the sheet, keeps
CRLF but drops `(embedded_fonts no)`, so a command-line save cannot stand in for
this file.
