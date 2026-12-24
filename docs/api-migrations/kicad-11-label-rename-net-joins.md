### `rename_schematic_net_label` joins nets as the running KiCad does (minor release)

A wire can carry several names, of which KiCad chooses one. KiCad 10 can join wires by a
name one of them carries but did not choose, and KiCad 11 no longer does in two cases:

- a global label on one sheet does not reach a local label of its name on another sheet;
- a sheet pin does not join a label of its name on its own sheet unless a wire connects
  them.

When the server's `kicad-cli` is KiCad 11 (or a 10.99 nightly), the merge and split check
now follows these rules. A rename that merges or splits nets only on KiCad 10 is no longer
refused with `plan_blocked`, nor listed in `merged` or `split`. A rename that joins two
nets KiCad 10 had already joined this way is now a merge, refused unless `allow_merge`. On
KiCad 10, or when the version is unknown, the check is unchanged.

Arguments and response keys are unchanged. When a project is also opened in KiCad 10,
check the rename against a server that runs KiCad 10, where the same labels can still
join nets.
