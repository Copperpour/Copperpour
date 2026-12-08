### `rename_project` refuses a dangling link at the new name (patch release)

`rename_project` used to rename a project file onto a symbolic link that points
at nothing, replacing the link, and report success. It now returns the same
`conflict` it returns for any other file at the new name, with the link in
`error.paths`, and nothing is renamed. Remove or rename the link and retry.
Arguments and result keys are unchanged.
