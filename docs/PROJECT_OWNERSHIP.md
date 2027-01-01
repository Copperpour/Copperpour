# Schematic project ownership

Copperpour resolves saved schematic ownership by parsing candidate projects' sheet
trees. Directory ancestry alone does not establish ownership. The shared
resolver serves symbol placement, library resolution, and ERC root detection.
Relative target paths are anchored at the process working directory before
walking ancestors, so the same saved hierarchy remains discoverable.

## Behavior

| Observed saved state | Result |
| --- | --- |
| Library table beside the target | Library lookup uses that directory before consulting ancestor projects. |
| Exactly one project hierarchy contains the target, and candidate traversal is complete | Use the proven project's directory and hierarchy paths. |
| The project lists top-level sheets in `schematic.top_level_sheets` | Each listed sheet is a root, its paths starting at its entry's uuid unless that is nil, and the target's paths are those every top-level sheet places it at. A project that lists none, or whose project file cannot be read or parsed, has `<project>.kicad_sch` alone; a file it does not list is no root. |
| No ancestor project candidate | Allow the loose schematic and keep its own directory as the library context. |
| Candidates exist but no hierarchy contains the target | Return the existing structured `conflict`. |
| A candidate root is missing, unreadable, malformed, or lacks its root UUID | Retain that candidate in the conflict evidence. |
| Hierarchies of several projects in one folder contain the target | An edit within the sheet applies to all of them, as described in [Sheets shared by projects](#sheets-shared-by-projects). An operation on one project's hierarchy returns `conflict`. |
| Hierarchies of projects in different folders contain the target | Return `conflict`; never choose by directory enumeration order. |
| A competing root or intermediate sheet cannot be inspected, or traversal reaches its depth limit | Return `conflict` naming the project whose hierarchy could not be read, even if another path to the target was found; incomplete observation does not prove uniqueness. |
| An ancestor directory cannot be enumerated | Return a `file_not_found` refusal naming that directory; do not report the schematic as projectless. |

Conflict `error.paths` contains the schematic directory and every candidate root
schematic, including roots that could not be read. Candidates are listed in
stable project-path order. A successful owner is derived from saved sheet references;
it is not inferred from the requested filename or a sibling project file.

Symbol-loading handlers resolve their library context before mutation. Batch
placement does so once before processing any entries, so ownership conflicts
cannot leave partially placed components. A local library table establishes
library authority, not proof of hierarchy membership for placement metadata.

## Placement instance validation

Single component, batch component, and power-symbol placement share the same
saved hierarchy context. A document-wide placement into a reused child writes
every observed project/path entry, then reloads the committed target and derives
the successful response from that symbol.

| Observed saved state | Placement result |
| --- | --- |
| Unique child with matching saved symbol metadata | Write its exact hierarchy path. |
| Reused child with matching metadata | Write every hierarchy path; preserve existing symbols and other documents. |
| Loose schematic with no candidate project and matching local instance metadata | Use its own project name and root UUID. |
| Missing, foreign, duplicate, malformed, or obsolete symbol paths, references, or units | Return `stale_target` before writing; never silently repair or pick one entry. References must retain the symbol's designator identity, at least one hierarchy entry must match the symbol Reference, and every saved unit must match the placed unit. |
| Unproven or ambiguous project ownership | Preserve the ownership `conflict` refusal before writing. |
| Readback has the wrong document, missing symbol/fields, or inconsistent instance metadata | Return `stale_target` instead of success; the placement may already have been written. |

The saved root sheet tree supplies expected paths. Existing symbol instance
entries supply preflight evidence. Reloaded symbol fields supply the UUID,
library identity, reference, value, coordinates, rotation, unit, project and
paths in the response. Correct the root links and saved symbol metadata together
before retrying a stale preflight. After a readback failure, inspect the file
first to avoid adding the same symbol twice.

A stale refusal is bounded rather than per-symbol. `error.reason` names the
expected instance identity once, counts how many of the sheet's placed symbols
are stale, and groups them by diagnosis, naming a few symbols and a few distinct
diagnoses before counting the rest. Symbols that disagree with each other keep
separate entries, and the instance lists are always given in full — those are
what a repair has to write back. Read it as prose, not as a parsed list: to
enumerate every affected symbol, inspect the file.

## Sheets shared by projects

KiCad lets several projects in one folder place the same sheet file. Each project
reads its own `(project ...)` record from every symbol
([#2021](https://github.com/Copperpour/Copperpour/issues/2021)).

- Placing a component, power symbol or template writes a record for every owning
  project. A component's reference must be free in all of them. Power symbols are
  numbered within each project.
- The reply's `project` and `instance_paths` are the first project's, by root
  schematic path. `shared_with` lists the others.
- Editing, moving or rotating a symbol needs each project it records to be a proven
  owner. A record of any other project returns `ambiguous_target`.
- Every write is refused while KiCad has any owning project's root schematic open.
- A table's `${R1:VALUE}` is stored as a KIID path only when it names the same symbol in
  every project, because KiCad shows the KIID of a symbol a project lacks as unresolved.
- A symbol placed in KiCad has no record of the other projects until they are opened
  and saved. Writes that place symbols return `stale_target` until then.
  `repair_instance_metadata` adds the missing records.
- `annotate_schematic` with file scope takes `project` to choose whose records to
  number, and reads that project's other sheets.
- A sheet added or duplicated inside the shared one gets a page record in every owning
  project, on a page that is free there. The symbols below an added, duplicated or
  repointed sheet get paths in each project. Deleting a sheet removes its paths for all
  of them, except from the files
  [`delete_sheet`](../tool-directory.md#delete_sheet) leaves alone.
- `rename_schematic_net_label` checks the rename in every project that places a sheet it
  edits, also when it starts from one project's root. From a root, it also checks
  projects in a renamed sheet's folder and above it even in different folders; starting
  from such a shared sheet itself still returns `conflict`. A net the rename would join
  or split in any checked project is refused unless `allow_merge` or `allow_split` is
  set.
- `move_schematic_objects_between_sheets` and `apply_schematic_split` plan, check with
  `kicad-cli`, and update both sheets and each project's same-named PCB together when
  every owning project in the folder places both sheets once; moving when only one sheet
  is shared stays refused with `plan_blocked`.
- Tools that return `text_ratios` use the projects' ratios when all of them agree, and
  otherwise report KiCad's defaults as `assumed_defaults`. `check_schematic_page_fit`,
  `preview_block_order` and `exchange_schematic_wires_and_labels` need a sheet with one
  project.
- `renumber_sheet_pages` is refused, because pages follow one project's whole tree. Call
  it on each root schematic.

## Hierarchy annotation

`annotate_schematic` with `schematic_scope: "hierarchy"`
([#42](https://github.com/Copperpour/Copperpour/issues/42)) walks the saved
sheet tree of the proven root and checks every file's instance records before
it plans anything. A record is the project's when its path starts at the root,
as eeschema saves it, and carries the project's name or none.

| Observed saved state | Annotation result |
| --- | --- |
| The target is the proven root, and the project lists no other top-level sheet | Annotate every sheet instance; commit every changed file in one transaction. |
| The target is a child sheet, or no project owns it | Return `invalid_argument` naming the root or asking for `schematic_scope: "file"`; never annotate the file alone. |
| Unproven or ambiguous project ownership | Preserve the ownership `conflict` refusal before writing. |
| The project lists another top-level sheet, or gives the root another uuid | Return `invalid_argument`: eeschema annotates every top-level sheet as one hierarchy, and keys the root by the uuid listed. File-scope annotation and `rename_schematic_net_label`, which read one top-level sheet's hierarchy as the design, refuse a project that lists another top-level sheet the same way. |
| A placed symbol lacks a record for a sheet instance of its file, records one twice, records a project path that is not one, records one under another project's name, or records a path under another root under this project's name (eeschema prunes those on load); or two symbols of one file share a uuid | Return `stale_target` before writing; nothing is pruned or created. |
| Records under another root, under another project's name or none | Leave them untouched. |

## Repairing an ownership conflict

A schematic that once inherited an unrelated ancestor project's libraries, or
fell back to projectless operation despite an unproven candidate, now returns
`conflict`. Reloading alone does not repair it: inspect `error.paths` and the
message, then repair the saved root-to-child sheet references, restore
unreadable project schematics, or move a genuinely independent document out of
the unrelated project. An explicit library table beside a schematic still
selects its library context.

## Repairing stale instance records

`repair_instance_metadata` drops the owning project's paths that its sheet tree
no longer gives the file, and adds its missing paths. It does so for every
project when several in one folder share the sheet.

Candidates are only the project files beside the sheet and above it, so a project
in another folder that places the sheet through `../` is not seen. A record of a
project no candidate defines is dropped only when its path is one the owning
project gives the sheet, as after a rename, and no other record there holds another
reference, or when it starts at the uuid of the sheet itself or of another child
sheet of that project, and that sheet has no `.kicad_pro` of its own beside it. Any
other record, and any record of another candidate project, is kept with the rest of
its project's and the repair refused with `plan_blocked`, also when no project owns
the sheet. If the kept project no longer uses the sheet, name it in `drop_projects`.
The dry run lists the references each record holds.

## Evidence and limits

The `project_ownership` test fixture is copied from KiCad's complex-hierarchy
demo. Tests exercise its two references to one child, relocation into nested
directories, unrelated candidates, and explicit corruptions of temporary copies.

Resolution observes saved files, not unsaved editor state. Traversal is
cycle-safe and bounded by `MAX_HIERARCHY_DEPTH`; it does not establish ownership
through an untraversable hierarchy. Placement tests use this same KiCad-authored
fixture for unique/reused children, real multi-unit symbols, all three placement
handlers, stale path/reference/unit and ambiguous no-write refusals, and
committed-file readback.
This does not implement live-editor navigation.

Ownership evidence is read during preflight; it is not an atomic snapshot of
every project file. Target-file writes retain their existing revision checks.
