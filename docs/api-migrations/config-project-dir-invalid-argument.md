### Project config tools return `invalid_argument` for invalid `project_dir` and refuse broken symlinks (minor release)

`save_project_config`, `load_project_config`, and `add_design_rule` (when `scope` is
not `"user"`, after validating the required `rule` argument) used to return a generic
`handler_error` when `project_dir` was omitted and no default `project_dir` was
configured on the server. They now return `invalid_argument` with `error.field` set
to `"project_dir"`, before reading or writing any project config file.

`save_project_config`, `load_project_config`, `add_design_rule` (when `scope` is not
`"user"`), `get_effective_config`, and `list_design_rules` also now refuse a blank or
whitespace-only `project_dir` (and, on direct handler calls, a non-string or `null`
`project_dir`) with `invalid_argument` on `project_dir` instead of resolving relative
to the server's working directory or falling back to the server default. On
`get_effective_config` and `list_design_rules`, this validation runs before resolving
the per-user config path, so a blank `project_dir` returns `invalid_argument` even
when the per-user path cannot be resolved. When `project_dir` is omitted on
`get_effective_config` and `list_design_rules` with no server default, they still
resolve and read the user configuration and, on success, report `"not_configured"`
for the project half.

A broken symbolic link at the user or project configuration path (`load_user_config`,
`save_user_config`, `load_project_config`, `save_project_config`,
`get_effective_config`, `add_design_rule`, `list_design_rules`) is now refused with
`invalid_configuration` (`unreadable: broken symbolic link (...)`) before writing,
instead of being treated as absent on read or returning a `conflict` on save.

Pass a non-empty `project_dir`, or omit `project_dir` when relying on a configured
server default, and branch on `error.kind == "invalid_argument"` with
`error.field == "project_dir"`. For `invalid_configuration`, repair or move the
config file or broken symbolic link before retrying.
