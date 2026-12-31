### `run_erc` can check the open schematic (minor release)

Issue #1883. With `live_schematic: true`, `run_erc` runs KiCad 11's own ERC on the
schematic open in the Schematic Editor, every sheet and unsaved changes included, and
saves nothing. `source` is then `ipc`, `sources` is an object whose `schematic` and `erc`
are `ipc`, and `source_evidence` is included. KiCad's API gives each finding item as a
UUID only, so its `description` is Copperpour's wording from the open sheets as read
after the check, such as "symbol R1 pin 2", or says the item was not found there (which
also applies to a field named by a finding, rather than its symbol or sheet); only the
first item has `x` and `y`, giving the position of KiCad's ERC marker. Excluded and
ignored findings are left out, as `kicad-cli` does. `severity` and `output` work the same
in both modes. The editor's ERC markers are replaced by those of this run, as a run from
KiCad's ERC dialog does. Observed on KiCad 11.0.0-rc1, right after a save in the same
KiCad session, a `kicad-cli` ERC of the saved file can report extra `lib_symbol_mismatch`
findings compared to the live check until the schematic is reopened in KiCad. `schematic`
still names the project's root `.kicad_sch` file; if the connected KiCad's Schematic
Editor has no schematic open or has a different one open, `run_erc` answers
`wrong_document` and runs no ERC. KiCad 10 answers `unsupported_capability`.

Without `live_schematic`, `run_erc` works as before and omits those source keys. No
existing call needs to change.
