### KiCad version checks no longer block first-run settings import (patch release)

Version-only `kicad-cli` checks (at server startup, in `get_installation_info`, during
settings-folder lookup, and in `add_drc_exclusion` / `remove_drc_exclusion`) now point
`KICAD_CONFIG_HOME` at a temporary folder that is removed afterward. They no longer write
a default `kicad_common.json` that skips KiCad's first-run settings-import offer.

Callers need to do nothing. Work commands such as ERC, DRC, and exports still use the
user's KiCad settings folder for library tables and path variables, so running one before
opening a new KiCad still loses the offer.
