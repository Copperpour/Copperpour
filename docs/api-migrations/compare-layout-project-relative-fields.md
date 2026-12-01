### `compare_schematic_layout` can compare unchanged project-relative fields (patch release)

The saved-sheet comparison can accept an unchanged `${KIPRJMOD}/…` symbol
field when both snapshots are provably revisions of the same owning project
and have the same saved text-variable context. A renamed snapshot beside the
current sheet can qualify if its sheet UUID and saved instance records match
the verified owner and it has no conflicting owner. A second `.kicad_pro` in
the same folder can prevent the proof if it claims either sheet or is named
for one of the snapshots and supplies different text variables.

Changed field text and other unresolved expressions can still block.
If distinct snapshots contain `${KIPRJMOD}` and the project context cannot
be proven, even byte-identical or drawing-only comparisons can now block.
The extra check also refuses exported dependencies it cannot verify in that
context, including Netclass lookups. Pass the current saved sheet as
`schematic` and the earlier revision as `baseline`. The tool reads saved
project context for this proof and does not write either input.
