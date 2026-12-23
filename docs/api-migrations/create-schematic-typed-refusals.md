### `create_schematic` refuses an unusable `path` with specific error kinds (minor release)

Issue #1778. These expected failures of `create_schematic` used to return a reportable
`handler_error`, and some returned a `conflict` that blamed KiCad's editor lock. They now
return a specific `error.kind` with the cause and what to do, write nothing, and are not
captured as issue reports:

| Cause | `error.kind` |
|---|---|
| A file already exists at `path` | `conflict`, with the path in `paths` |
| `path` is a folder, is empty, or ends with a path separator, `.` or `..` | `invalid_argument`, field `path` |
| The folder of `path` does not exist or is not a folder | `invalid_argument`, field `path` |
| The system does not allow the file name or a path that long, the name leaves no room for KiCad's lock file, or the folder cannot be written | `invalid_argument`, field `path` |

A `path` that ended with a separator could create the file and still report an uncertain
outcome; it is now refused first. When the file was created but could not be read back,
the result is `mutation_outcome_uncertain`. A failure that none of these explain is still
a `handler_error`. Callers that matched `handler_error` for these causes should branch on
`error.kind`.
