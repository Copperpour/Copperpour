### `rename_project` checks the folders it will rename before renaming files (patch release)

`rename_project` used to rename and rewrite the project files first, and only
then rename the `<old>-backups` folder, when there is one, and the project
folder, when `rename_directory` is set and the folder carries the old name.
When `<new>-backups` already existed, it skipped that rename and still returned
`backups_folder: "<new>-backups"`; when the new folder name was taken, it
skipped that rename and returned `directory: null`. A link to a missing path at
either name could fail with `handler_error` after the files had moved.

The destination of each folder it will rename is now checked with the project
files: anything there when the rename starts, including a link to a missing
path, returns `conflict` with the path in `error.paths`, and nothing is
renamed. Move or remove what is at that path, or choose another name, and
retry. A folder rename that still fails after the files have moved returns
`mutation_outcome_uncertain`. Its `reason` names each rename already made,
each file whose project references were rewritten, including child sheets that
keep their names, and the project folder rename when it was not attempted;
inspect those paths before retrying. Arguments and result keys are unchanged.
