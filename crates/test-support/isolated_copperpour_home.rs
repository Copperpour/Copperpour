use std::path::Path;
use std::process::Command;

/// Points the server's `COPPERPOUR_HOME` at `home`, so its startup guidance
/// check never updates the skills installed in the account's home (#1483).
///
/// On macOS and Linux, Copperpour also looks for KiCad's config under that
/// home (`kicad_config_base` in `copperpour-core`'s `tools/mod.rs`). So
/// `KICAD_CONFIG_HOME` keeps that lookup where the server would have found it,
/// unless this process already has an absolute one, which the server uses as
/// it is. A test's own `KICAD_CONFIG_HOME`, set on `command` afterwards, still
/// wins. KiCad reads the same variable as its whole config base
/// (`PATHS::CalculateUserSettingsPath` in `common/paths.cpp`). A KiCad
/// installed under the account's home (`~/Applications` on macOS, a per-user
/// flatpak on Linux) is no longer found through it, so name `kicad_cli` in the
/// config. On Windows, Copperpour finds KiCad's config through `APPDATA`,
/// which `COPPERPOUR_HOME` leaves alone.
pub(crate) fn isolate_copperpour_home(command: &mut Command, home: &Path) {
    let inherited =
        std::env::var_os("KICAD_CONFIG_HOME").is_some_and(|value| Path::new(&value).is_absolute());
    if !cfg!(windows) && !inherited {
        if let Some(account) = copperpour_core::app_dirs::home_dir() {
            let base = if cfg!(target_os = "macos") {
                account.join("Library/Preferences/kicad")
            } else {
                account.join(".config/kicad")
            };
            command.env("KICAD_CONFIG_HOME", base);
        }
    }
    command.env("COPPERPOUR_HOME", home);
}
