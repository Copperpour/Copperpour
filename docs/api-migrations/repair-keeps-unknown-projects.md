### `repair_instance_metadata` keeps records that may be a live project's (minor release)

A project can place a sheet from another folder, such as
`../shared/channel_strip.kicad_sch`. The repair looks for project files only beside the
sheet and above it. It dropped the records of every project it did not find there, and
with them the references that project shows. The dry run reported `ready`.

A record of a project not found there is now dropped only when its path

- is one the owning project gives the sheet, as after a rename, and no other record at
  that path holds another reference, or
- starts at the uuid of the sheet itself, or of another child sheet of the owning project,
  and that sheet has no project file of its own beside it.

Any other such record is listed in `keep`, with all other records of the same project.
The dry run reports `blocked`, and applying it is refused with `plan_blocked`. This also
holds when no project owns the sheet. For a blocked repair, `stale_after` describes the
sheet as it is.

- New optional argument `drop_projects`: the names of projects whose records should go
  although they may be in use. Pass the same list to the dry run and to the apply. Naming
  a project that owns the sheet returns `invalid_argument`.
- Each `drop` entry has a new `lost_references`: the references the record holds that the
  repaired sheet no longer has at that path. It is empty when they are kept, as after a
  rename.
- Each `keep` entry has a new `references`: the references the record holds.

If a repair that used to be `ready` is now `blocked`, check whether the projects in `keep`
still use the sheet. Name those that don't in `drop_projects`.
