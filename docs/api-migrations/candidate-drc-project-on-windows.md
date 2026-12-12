### `update_pcb_from_schematic` and `apply_specctra_ses` check the new board under the project's rules and schematic on Windows (minor release)

On Windows, the DRC that `update_pcb_from_schematic` runs after an acknowledged
apply, and the candidate DRC of `apply_specctra_ses`, checked the new board on
its own. The project's rules did not apply (`drc.project_rules_applied: false`),
`skip_creepage` had no effect, and KiCad did not compare the board with the
project's schematic. An acknowledged apply there was therefore always
`isError: true` with `outcome.status: "partial"`.

Now kicad-cli checks a copy of the board in a temporary directory that also
holds copies of the project's `.kicad_pro` and `.kicad_dru` when they exist,
and of its root schematic with every sheet file where KiCad looks for it, as it
does on Linux and macOS through symbolic links. `drc.project_rules_applied` is
`true`, the project's netclasses and custom rules apply, `skip_creepage` leaves
out the project's creepage constraints, and parity runs against the project's
schematic. An acknowledged apply with nothing else wrong no longer reports an
error and its `outcome.status` is `"complete"`. The check writes nothing in the
project directory, and the temporary directory is removed when it ends.

When the schematic hierarchy cannot be copied as KiCad loads it, the schematic
is left out and parity is reported as not run, with a diagnostic that names the
reason. This covers missing, unreadable, or invalid schematic files, unresolved
text variables such as `${KIPRJMOD}`, relative sheet paths outside the project,
and formats older than KiCad 7. A sheet named by an absolute path is read where
it is. The copy holds no footprint library table, so KiCad's library checks
there still use only the global libraries, as before.
