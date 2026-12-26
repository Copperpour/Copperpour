# Bare `hide` fixture

`bare_hide.kicad_sch` is an excerpt of a sheet saved before KiCad 8. It hides its fields
with a bare `hide` in `(effects …)`, as KiCad 6 and 7 wrote it (`EDA_TEXT::Format`,
`common/eda_text.cpp`); KiCad 8 and later write `(hide yes)` and still read it.

## Provenance and licence

- Source: `demos/vme-wren/front-panel-io.kicad_sch` in
  [KiCad's repository](https://gitlab.com/kicad/code/kicad), as added by commit
  `5ca7abf2c1fcfa148d6fb39571fe8205cdaa890c`; by CERN, Paul Peronnard, as its title block
  says
- Source file format: `20230819`, a KiCad 7.99 development build's
- Source SHA-256, with LF line endings:
  `0e7b55b9ebe23670147f7a70bef1500fcd8ac112ab6110923fe45673edc5d429`
- Licence: [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), as KiCad's
  `LICENSE.README` gives for `demos/*`. The excerpt remains under that licence and is not
  relicensed as Copperpour code.

Changed from the source: everything but the sheet's header up to `lib_symbols`, the
library entry of `R129` and its placed symbol was left out. Those three are verbatim.

## KiCad's own answer

`kicad-cli` 10.0.8 loads the sheet: `sch erc` finds two unconnected pins and the two
libraries it does not have. `sch upgrade --force` on a copy writes `(hide yes)` for
every field of `R129` but `Reference`, `Tolerance` and `Val`.
