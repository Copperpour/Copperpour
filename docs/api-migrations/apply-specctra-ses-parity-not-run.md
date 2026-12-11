### `apply_specctra_ses` reports schematic parity that did not run as `null` and not clean (minor release)

When the candidate DRC reported that kicad-cli did not run the schematic parity
test, for example because kicad-cli found no root schematic for the board it
checked, `apply_specctra_ses` still reported
`drc.schematic_parity_violations: 0` and could report `drc.clean: true`.

Now `drc.schematic_parity_violations` is `null` in that case, the new
`drc.schematic_parity_diagnostic` says why when the reason is known (it is
`null` when parity ran), and `drc.clean` is `false`. `drc.clean` is `true` only
when there are no DRC errors or reported unconnected items and parity reported
zero findings. Parity that did not run does not on its own fail the import:
`success` stays `true` and the routes and the candidate are kept.

Without symbolic links (Windows), the candidate DRC checks the candidate on its
own, and KiCad finds a root schematic only if one with the candidate's name sits
beside it. Imports there therefore usually report parity as not run and
`drc.clean: false`.

Callers that read `drc.schematic_parity_violations` as a number must accept
`null`.
