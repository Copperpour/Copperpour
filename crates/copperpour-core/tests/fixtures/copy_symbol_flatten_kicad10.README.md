# Copy symbol flatten fixture

A library and KiCad's own flattening of its symbols, for `copy_symbol`'s `flatten`
(#835).

## Provenance

1. `copy_symbol_flatten_kicad10.source.kicad_sym`: blocks copied unchanged from KiCad
   10.0.8's stock libraries, each with its parent chain: `Diode_Bridge:KBPC15005T`
   (empty Footprint over its parent's), `Amplifier_Current:INA281A2` (two levels),
   `4xxx_IEEE:40160` (no keywords or footprint filters of its own),
   `Interface_UART:THVD1450D` (custom fields of its own), and the `Diode` chain to
   `1N4934` from `copy_symbol_kicad10.source.kicad_sym`. Added to them is a chain drawn
   for the test, `BASE` <- `MID` <- `LEAF`:
   - `BASE` has non-default attributes;
   - empty mandatory fields;
   - custom fields that replace ones above them;
   - custom fields whose KiCad ordinals tie, ordered by text, x, y and name in turn.

   Resaved with `kicad-cli sym upgrade --force` (which sorted the symbols), line endings
   normalised to LF.
2. `copy_symbol_flatten_kicad10.flattened.kicad_sch`: KiCad 10.0.8's schematic editor
   (Ubuntu 26.04 in WSL, KiCad's PPA build) saved this after Tools > Update Symbols from
   Library on a schematic that placed `Src:LEAF`, `MID`, `BASE`, `1N4934`, `KBPC15005T`,
   `INA281A2`, `40160` and `THVD1450D` with placeholder definitions. Its
   `sym-lib-table` named the source library `Src`. Each `lib_symbols` entry is
   `LIB_SYMBOL::Flatten()` of the library symbol (`DIALOG_CHANGE_SYMBOLS::processSymbols`),
   written by `SCH_IO_KICAD_SEXPR_LIB_CACHE::SaveSymbol`. Save As with Flatten
   (`SYMBOL_SAVE_AS_HANDLER::DoSave`) uses the same two functions.

Both files were made by scripts kept outside this repository: one writes the library
and the schematic, and one presses the dialog's buttons over the accessibility
interface.

Within the entry KiCad writes, only the symbol's name differs from the library block
`copy_symbol` writes: `Src:LEAF` rather than `LEAF`. Unit blocks are named after the
library item in both.

`LEAF` flattens to 16 fields. Above 16, libstdc++'s `std::sort` switches from
insertion sort to introsort, and KiCad on Linux orders tied custom fields differently.
A 17-field version of this chain showed it, and a simulation of libstdc++'s sort
reproduced that order. Windows (MSVC, up to 32) and macOS (libc++, up to 30) stay
stable, which is the order `copy_symbol` writes.

SHA-256:

- source `5f226cf442b11eb2e3e71846ca686b2d0d3889cc948b6364d3167652f7bba17a`
- flattened `1904705e06e94129b3e07b741833cbe722e1c1702e4a4f9af067a2fe98ea5aaa`
