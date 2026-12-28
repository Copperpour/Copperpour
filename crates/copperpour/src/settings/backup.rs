//! A copy of the KiCad plugin's `settings.json` outside the plugin folder.
//!
//! When KiCad cannot replace a running `copperpour.exe`, it deletes the plugin
//! folder's other files, settings included, whatever `keep_on_update` says
//! (#1993). The copy brings them back once the update succeeds.

use anyhow::{Context, Result};
use copperpour_core::app_dirs;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq)]
struct Backup {
    plugin_dir: PathBuf,
    /// The Copperpour version that last saw these settings in place.
    version: String,
    /// Restored, and Copperpour Settings has not said so yet.
    restored: bool,
    /// The file's own text, so a restore gives back exactly what was there.
    settings: String,
}

/// Back up the running plugin's settings, or restore them when they are gone.
/// Does nothing outside a KiCad plugin folder.
///
/// Returns whether to tell the user about a restore: one made by this call or,
/// `for_settings`, also one a server made since Settings was last opened.
pub(crate) fn sync(for_settings: bool) -> Result<bool> {
    let exe = std::env::current_exe()?;
    let Some(plugin_dir) = exe.parent().and_then(Path::parent) else {
        return Ok(false);
    };
    let store = app_dirs::user_state_dir()
        .context(app_dirs::NO_USER_DIR)?
        .join("plugin-settings");
    sync_in(plugin_dir, &store, env!("CARGO_PKG_VERSION"), for_settings)
}

fn sync_in(plugin_dir: &Path, store: &Path, version: &str, for_settings: bool) -> Result<bool> {
    // A failed update can leave only the executable, which still starts. The
    // missing settings are then no reset, so the backup waits for the retry.
    if !plugin_dir.join("plugin.json").is_file() {
        return Ok(false);
    }
    let settings = plugin_dir.join("settings.json");
    let copy = store.join(file_name(&plugin_dir.canonicalize()?));
    // Read before the settings: a restore writes them first and the backup
    // last, so a server starting beside it never takes the gap for a reset.
    let backup = read(&copy)?;
    match fs::read_to_string(&settings) {
        Ok(source) => {
            if serde_json::from_str::<Map<String, Value>>(&source).is_err() {
                return Ok(false);
            }
            let restored = backup.as_ref().is_some_and(|backup| backup.restored);
            let current = Backup {
                plugin_dir: plugin_dir.to_owned(),
                version: version.to_owned(),
                restored: restored && !for_settings,
                settings: source,
            };
            if backup.as_ref() != Some(&current) {
                fs::create_dir_all(store)?;
                save(&copy, &current, &settings)
                    .with_context(|| format!("could not back up {}", settings.display()))?;
            }
            Ok(restored && for_settings)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // KiCad may have deleted both files since the check above.
            if !plugin_dir.join("plugin.json").is_file() {
                return Ok(false);
            }
            let Some(mut backup) = backup else {
                return Ok(false);
            };
            if backup.version == version {
                // This version already had them, so the user removed them.
                fs::remove_file(&copy)?;
                return Ok(false);
            }
            if !restore(&settings, &backup, &copy)
                .with_context(|| format!("could not restore {}", settings.display()))?
            {
                return Ok(false);
            }
            backup.version = version.to_owned();
            backup.restored = !for_settings;
            save(&copy, &backup, &settings)?;
            Ok(true)
        }
        Err(error) => Err(error).with_context(|| format!("could not read {}", settings.display())),
    }
}

/// One backup for each plugin folder, so KiCad versions stay apart.
fn file_name(plugin_dir: &Path) -> String {
    let digest = Sha256::digest(plugin_dir.as_os_str().as_encoded_bytes());
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hex}.json")
}

/// A backup that does not parse is as good as none: the next one replaces it.
fn read(copy: &Path) -> io::Result<Option<Backup>> {
    match fs::read(copy) {
        Ok(source) => Ok(serde_json::from_slice(&source).ok()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save(copy: &Path, backup: &Backup, settings: &Path) -> Result<()> {
    let content = serde_json::to_string_pretty(backup)?;
    staged(copy, &content, settings)?.persist(copy)?;
    Ok(())
}

/// Put the settings back unless a file is there again. Returns whether it did.
fn restore(settings: &Path, backup: &Backup, copy: &Path) -> io::Result<bool> {
    match staged(settings, &backup.settings, copy)?.persist_noclobber(settings) {
        Ok(_) => Ok(true),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.error),
    }
}

/// `content` in a new file beside `path`, readable by nobody who cannot read
/// `like`: the settings can hold a password. Unix creates it for the owner only.
fn staged(path: &Path, content: &str, like: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix(".copperpour-")
        .tempfile_in(copperpour_sexp::writer::parent_directory(path))?;
    #[cfg(windows)]
    copy_access(like, file.path())?;
    #[cfg(not(windows))]
    let _ = like;
    file.write_all(content.as_bytes())?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Give `to` the access list of `from`, which the user may have tightened.
#[cfg(windows)]
fn copy_access(from: &Path, to: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, SetFileSecurityW,
    };

    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    let mut size = 0;
    // SAFETY: both paths end in NUL, and the buffer has the size Windows asked
    // for, aligned for the structures it holds.
    unsafe {
        let access = DACL_SECURITY_INFORMATION;
        GetFileSecurityW(from.as_ptr(), access, null_mut(), 0, &mut size);
        let mut list = vec![0_usize; (size as usize).div_ceil(size_of::<usize>())];
        let list = list.as_mut_ptr().cast();
        if GetFileSecurityW(from.as_ptr(), access, list, size, &mut size) == 0
            || SetFileSecurityW(to.as_ptr(), access, list) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = "{\"log_level\": \"debug\",\r\n \"future\": 1}\n";

    /// A plugin folder as KiCad installs it, and where its backup goes.
    fn install(root: &Path, kicad: &str) -> (PathBuf, PathBuf) {
        let plugin = root.join(kicad).join("com_github_copperpour_copperpour");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("plugin.json"), "{}").unwrap();
        (plugin, root.join("store"))
    }

    /// One server start of this version.
    fn start(plugin: &Path, store: &Path, version: &str) -> bool {
        sync_in(plugin, store, version, false).unwrap()
    }

    fn settings(plugin: &Path) -> Option<String> {
        fs::read_to_string(plugin.join("settings.json")).ok()
    }

    /// The sequence of #1993: the update fails, the client starts the old
    /// executable that is left, and only then does the retry succeed.
    #[test]
    fn settings_return_once_a_failed_update_is_retried() {
        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        fs::write(plugin.join("settings.json"), SAVED).unwrap();
        assert!(!start(&plugin, &store, "0.21.0"));

        fs::remove_file(plugin.join("settings.json")).unwrap();
        fs::remove_file(plugin.join("plugin.json")).unwrap();
        assert!(!start(&plugin, &store, "0.21.0"));
        assert_eq!(settings(&plugin), None);

        fs::write(plugin.join("plugin.json"), "{}").unwrap();
        assert!(start(&plugin, &store, "0.21.1"));
        assert_eq!(settings(&plugin).as_deref(), Some(SAVED));

        // The next server start is quiet, and Settings still says it, once.
        assert!(!start(&plugin, &store, "0.21.1"));
        assert!(sync_in(&plugin, &store, "0.21.1", true).unwrap());
        assert!(!sync_in(&plugin, &store, "0.21.1", true).unwrap());
    }

    #[test]
    fn settings_outside_a_plugin_folder_are_not_backed_up() {
        let root = tempfile::tempdir().unwrap();
        let (folder, store) = install(root.path(), "10.0");
        fs::remove_file(folder.join("plugin.json")).unwrap();
        fs::write(folder.join("settings.json"), SAVED).unwrap();
        assert!(!start(&folder, &store, "0.21.0"));
        assert!(!store.exists());
    }

    #[test]
    fn settings_removed_under_the_same_version_stay_removed() {
        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        fs::write(plugin.join("settings.json"), SAVED).unwrap();
        start(&plugin, &store, "0.21.0");
        // An update that worked: the backup now belongs to the new version.
        start(&plugin, &store, "0.21.1");

        fs::remove_file(plugin.join("settings.json")).unwrap();
        assert!(!start(&plugin, &store, "0.21.1"));
        assert_eq!(settings(&plugin), None);
        assert_eq!(fs::read_dir(&store).unwrap().count(), 0);
        assert!(!start(&plugin, &store, "0.21.2"));
    }

    #[test]
    fn damaged_settings_never_replace_a_good_backup() {
        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        fs::write(plugin.join("settings.json"), SAVED).unwrap();
        start(&plugin, &store, "0.21.0");

        // Cut off, and not even text, which is an error instead of a skip.
        for damaged in [&SAVED.as_bytes()[..12], b"{\xff}"] {
            fs::write(plugin.join("settings.json"), damaged).unwrap();
            assert!(!sync_in(&plugin, &store, "0.21.0", false).unwrap_or(false));
            assert_eq!(fs::read(plugin.join("settings.json")).unwrap(), damaged);
        }

        fs::remove_file(plugin.join("settings.json")).unwrap();
        assert!(start(&plugin, &store, "0.21.1"));
        assert_eq!(settings(&plugin).as_deref(), Some(SAVED));
    }

    /// Another server can restore, or the user save, after this one looked.
    #[test]
    fn a_restore_never_overwrites_a_settings_file() {
        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        let path = plugin.join("settings.json");
        fs::write(&path, SAVED).unwrap();
        start(&plugin, &store, "0.21.0");
        let copy = store.join(file_name(&plugin.canonicalize().unwrap()));
        let backup = read(&copy).unwrap().unwrap();

        fs::write(&path, "{}").unwrap();
        assert!(!restore(&path, &backup, &copy).unwrap());
        assert_eq!(settings(&plugin).as_deref(), Some("{}"));
    }

    #[test]
    fn two_plugin_folders_keep_their_own_settings() {
        let root = tempfile::tempdir().unwrap();
        let (ten, store) = install(root.path(), "10.0");
        let (eleven, _) = install(root.path(), "11.0");
        fs::write(ten.join("settings.json"), r#"{"log_level":"debug"}"#).unwrap();
        fs::write(eleven.join("settings.json"), r#"{"log_level":"trace"}"#).unwrap();
        for plugin in [&ten, &eleven] {
            start(plugin, &store, "0.21.0");
            fs::remove_file(plugin.join("settings.json")).unwrap();
        }
        for (plugin, level) in [(&ten, "debug"), (&eleven, "trace")] {
            assert!(start(plugin, &store, "0.21.1"));
            assert!(settings(plugin).unwrap().contains(level));
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_copies() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        let path = plugin.join("settings.json");
        fs::write(&path, SAVED).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        start(&plugin, &store, "0.21.0");
        let copy = store.join(file_name(&plugin.canonicalize().unwrap()));
        assert_eq!(mode(&copy), 0o600);

        fs::remove_file(&path).unwrap();
        assert!(start(&plugin, &store, "0.21.1"));
        assert_eq!(mode(&path), 0o600);
    }

    /// The user left only themselves on the access list of `settings.json`.
    #[cfg(windows)]
    #[test]
    fn a_tightened_access_list_holds_for_the_copies() {
        let icacls = |path: &Path, args: &[&str]| -> Vec<String> {
            let mut command = std::process::Command::new("icacls");
            let output = command.arg(path).args(args).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8_lossy(&output.stdout)
                .replace(path.to_str().unwrap(), "")
                .lines()
                .map(|line| line.trim().to_owned())
                .filter(|line| line.contains(":("))
                .collect()
        };
        let root = tempfile::tempdir().unwrap();
        let (plugin, store) = install(root.path(), "10.0");
        let path = plugin.join("settings.json");
        fs::write(&path, SAVED).unwrap();
        assert!(icacls(&path, &[]).len() > 1);
        let only_me = format!("{}:F", std::env::var("USERNAME").unwrap());
        // SYSTEM and Administrators can have entries of their own to remove.
        let others = ["/remove", "*S-1-5-18", "*S-1-5-32-544"];
        icacls(&path, &["/inheritance:r", "/grant:r", &only_me]);
        icacls(&path, &others);
        let tightened = icacls(&path, &[]);
        assert_eq!(tightened.len(), 1, "{tightened:?}");

        start(&plugin, &store, "0.21.0");
        let copy = store.join(file_name(&plugin.canonicalize().unwrap()));
        assert_eq!(icacls(&copy, &[]), tightened);

        fs::remove_file(&path).unwrap();
        assert!(start(&plugin, &store, "0.21.1"));
        assert_eq!(icacls(&path, &[]), tightened);
    }
}
