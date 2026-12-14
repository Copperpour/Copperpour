//! The names Copperpour's files and environment variables go by.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The directory and executable name.
pub const APP_NAME: &str = "copperpour";

/// The per-project state directory, `<project>/.copperpour`.
pub fn project_state_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".copperpour")
}

/// Why a per-user path could not be resolved, for refusal messages.
pub const NO_USER_DIR: &str = "the user's home directory is unknown (COPPERPOUR_HOME or HOME is \
     relative, or HOME is unset with no account entry; on Windows, APPDATA and the roaming \
     profile folder are unavailable)";

/// The environment variable naming the home directory Copperpour uses in
/// place of the account's (#1217).
pub const HOME_OVERRIDE: &str = "COPPERPOUR_HOME";

/// The user's home directory: `COPPERPOUR_HOME` when it is set, else `HOME`,
/// or the account's own entry when `HOME` is unset or empty. On Windows
/// `dirs::home_dir` asks for the profile folder and ignores `HOME`, so
/// `COPPERPOUR_HOME` is the one way to redirect it there, as the tests do.
/// `None` when the chosen path is not absolute (a relative `COPPERPOUR_HOME`
/// or `HOME` included): a per-user file is never looked up relative to the
/// working directory (#171), and a relative override never falls back to the
/// account's home.
pub fn home_dir() -> Option<PathBuf> {
    match std::env::var_os(HOME_OVERRIDE).filter(|value| !value.is_empty()) {
        Some(home) => Some(PathBuf::from(home)),
        None => dirs::home_dir(),
    }
    .filter(|path| path.is_absolute())
}

/// The account's own home directory, whatever `COPPERPOUR_HOME` says: for
/// redacting it from issue reports, since paths under it can name the user's
/// projects even while Copperpour works in an overridden home (#1217).
pub fn account_home_dir() -> Option<PathBuf> {
    dirs::home_dir().filter(|path| path.is_absolute())
}

/// `%APPDATA%`, else the roaming application-data folder. `None` as for
/// [`home_dir`].
#[cfg(target_os = "windows")]
pub fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(dirs::config_dir)
        .filter(|path| path.is_absolute())
}

/// The platform local-data directory (`~/.local/share`,
/// `~/Library/Application Support`, `%LOCALAPPDATA%`). `None` as for
/// [`home_dir`] (#179).
pub fn local_data_dir() -> Option<PathBuf> {
    dirs::data_local_dir().filter(|path| path.is_absolute())
}

/// The per-user directory for config, logs and run records:
/// `%APPDATA%\copperpour`, `~/Library/Application Support/copperpour`, or
/// `~/.copperpour`.
pub fn user_state_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    return app_data_dir().map(|dir| user_dir(&dir, false));
    #[cfg(target_os = "macos")]
    return home_dir().map(|home| user_dir(&home.join("Library/Application Support"), false));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    return home_dir().map(|home| user_dir(&home, true));
}

/// The per-user directory for templates, the JLCPCB database and the EasyEDA
/// cache: `%APPDATA%\copperpour`, else `~/.copperpour` (macOS included).
pub fn user_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return home_dir().map(|home| user_dir(&home, true));
    #[cfg(not(target_os = "macos"))]
    return user_state_dir();
}

/// `parent/<leaf>` for the app's per-user directory under `parent`: `.copperpour`
/// when `hidden`, as in a home directory, else `copperpour`.
pub fn user_dir(parent: &Path, hidden: bool) -> PathBuf {
    if hidden {
        parent.join(".copperpour")
    } else {
        parent.join(APP_NAME)
    }
}

/// `COPPERPOUR_<name>`. An empty value counts as unset.
pub fn env_var(name: &str) -> Option<OsString> {
    let key = format!("{}_{name}", APP_NAME.to_ascii_uppercase());
    std::env::var_os(key).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_dir_uses_app_name_when_not_hidden() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(user_dir(dir.path(), false), dir.path().join("copperpour"));
        assert_eq!(user_dir(dir.path(), true), dir.path().join(".copperpour"));
    }

    #[test]
    fn nothing_is_created_when_neither_exists() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(
            project_state_dir(dir.path()),
            dir.path().join(".copperpour")
        );
        assert!(!dir.path().join(".copperpour").exists());
    }

    /// A relative `HOME` or `APPDATA` never yields a relative per-user path
    /// (#171, #179). Run in a child process, since the variables are process-wide.
    #[test]
    fn a_relative_home_gives_no_relative_user_directory() {
        const CHILD: &str = "COPPERPOUR_TEST_RELATIVE_HOME_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app_dirs::tests::a_relative_home_gives_no_relative_user_directory",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("HOME", "relative")
                .env_remove(HOME_OVERRIDE)
                .env("APPDATA", "relative")
                .env("XDG_DATA_HOME", "")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        // Windows falls back to the roaming profile; elsewhere there is none.
        #[cfg(target_os = "windows")]
        for path in [
            app_data_dir(),
            local_data_dir(),
            user_state_dir(),
            user_data_dir(),
        ] {
            assert!(path.as_deref().is_some_and(Path::is_absolute), "{path:?}");
        }
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            [
                home_dir(),
                local_data_dir(),
                user_state_dir(),
                user_data_dir()
            ],
            [None, None, None, None]
        );
    }

    /// `COPPERPOUR_HOME` is the home directory on every platform, also on
    /// Windows, where `HOME` is ignored (#1217). A relative one gives no home
    /// rather than the account's, and an empty one counts as unset. Run in
    /// child processes, since the variables are process-wide.
    #[test]
    fn copperpour_home_is_the_home_directory() {
        const CHILD: &str = "COPPERPOUR_TEST_HOME_OVERRIDE_EXPECTED";
        match std::env::var_os(CHILD) {
            None => {
                let home = tempfile::tempdir().unwrap();
                let account = tempfile::tempdir().unwrap();
                for (value, expected) in [
                    (home.path().as_os_str(), home.path().as_os_str()),
                    (
                        std::ffi::OsStr::new("relative"),
                        std::ffi::OsStr::new("none"),
                    ),
                    (std::ffi::OsStr::new(""), std::ffi::OsStr::new("account")),
                ] {
                    let output = std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "app_dirs::tests::copperpour_home_is_the_home_directory",
                            "--nocapture",
                        ])
                        .env(CHILD, expected)
                        .env(HOME_OVERRIDE, value)
                        .env("HOME", account.path())
                        .output()
                        .unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains("1 passed"),
                        "{value:?}: {stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
            Some(expected) if expected == "none" => assert_eq!(home_dir(), None),
            // An empty override leaves the account's home, whatever it is here.
            Some(expected) if expected == "account" => {
                assert_eq!(
                    home_dir(),
                    dirs::home_dir().filter(|path| path.is_absolute())
                );
            }
            Some(expected) => {
                assert_eq!(home_dir(), Some(PathBuf::from(&expected)));
                // The account's own home stays the account's, and issue
                // reports scrub it beside the override.
                assert_ne!(account_home_dir(), Some(PathBuf::from(&expected)));
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                assert_eq!(
                    user_state_dir(),
                    Some(PathBuf::from(&expected).join(".copperpour"))
                );
            }
        }
    }

    #[test]
    fn env_var_treats_empty_as_unset() {
        const CHILD: &str = "COPPERPOUR_TEST_ENV_VAR_CHILD";
        let name = "APP_DIRS_TEST";
        match std::env::var_os(CHILD) {
            None => {
                for (value, expected) in
                    [(None, "unset"), (Some("new"), "new"), (Some(""), "unset")]
                {
                    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
                    cmd.args([
                        "--exact",
                        "app_dirs::tests::env_var_treats_empty_as_unset",
                        "--nocapture",
                    ])
                    .env(CHILD, expected);
                    match value {
                        Some(v) => cmd.env("COPPERPOUR_APP_DIRS_TEST", v),
                        None => cmd.env_remove("COPPERPOUR_APP_DIRS_TEST"),
                    };
                    let output = cmd.output().unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains("1 passed"),
                        "{value:?}: {stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
            Some(expected) if expected == "unset" => {
                assert_eq!(env_var(name), None, "unset or empty counts as unset");
            }
            Some(expected) => {
                assert_eq!(env_var(name), Some(expected));
            }
        }
    }
}
