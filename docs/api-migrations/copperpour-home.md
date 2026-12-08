### `COPPERPOUR_HOME` overrides the home directory (minor release)

The new environment variable `COPPERPOUR_HOME` names the home directory Copperpour
uses in place of the account's, on every platform (#1217). Client profiles such as
`~/.claude`, their install records, the per-user configuration and state on Linux,
and the KiCad files looked for under the home directory on macOS and Linux then come
from there. On Windows it is the only way to redirect the home directory, since
`HOME` is ignored there. A relative value gives no home directory, so per-user paths
report it as unknown, instead of falling back to the account's. Issue reports scrub the
account's own home as well as the override. Unset or empty, nothing changes. See
[Override the home directory](../CONFIGURATION.md#override-the-home-directory).
