//! KiCad installation discovery.
//!
//! Keep executable and bundled-library discovery behind this module so every
//! caller sees the same installations in the same order.  Discovery is
//! intentionally read-only: Windows and KiCad already persist install state,
//! while an explicit Copperpour configuration remains the durable override.

use std::path::{Path, PathBuf};

/// Install dirs probed when absent from disk listings; found version dirs come first.
#[cfg(target_os = "windows")]
const SUPPORTED_VERSIONS: [&str; 3] = ["10.0", "9.0", "8.0"];

/// Find `kicad-cli`, honoring an explicit configured value first.
pub fn find_cli(configured: &str) -> Option<PathBuf> {
    resolve_configured(configured)
        .or_else(|| cli_candidates().into_iter().find(|path| path.is_file()))
}

/// Find the KiCad project-manager executable.
///
/// An explicit GUI path wins. If the configured CLI resolves to a binary under
/// `<root>/bin`, its sibling GUI is next so a selected KiCad version cannot be
/// mixed with a different installation's libraries or UI.
pub fn find_gui(configured_binary: &str, configured_cli: &str) -> Option<PathBuf> {
    resolve_explicit_path(configured_binary)
        .or_else(|| {
            resolve_configured(configured_cli)
                .and_then(|cli| installation_root_from_binary(&cli))
                .map(|root| root.join("bin").join(gui_filename()))
                .filter(|path| path.is_file())
        })
        .or_else(|| find_bare_name(configured_binary))
        .or_else(|| gui_candidates().into_iter().find(|path| path.is_file()))
}

/// [`find_gui`], else the bare `kicad` name for the OS to look up on `PATH`.
pub fn gui_or_default(configured_binary: &str, configured_cli: &str) -> String {
    find_gui(configured_binary, configured_cli)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            if cfg!(target_os = "windows") {
                "kicad.exe".to_string()
            } else {
                "kicad".to_string()
            }
        })
}

/// KiCad's standalone PCB editor of the installation [`find_gui`] resolves,
/// else one on `PATH`, else the bare name for the OS to look up.
pub fn pcb_editor_or_default(configured_binary: &str, configured_cli: &str) -> String {
    find_gui(configured_binary, configured_cli)
        .and_then(|gui| pcb_editor_beside(&gui))
        .or_else(|| find_on_path(Path::new(pcb_editor_filename())))
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| pcb_editor_filename().to_string())
}

/// `pcbnew` in the GUI's own directory, as on Linux and Windows, or in the
/// macOS bundle's `Contents/Applications/pcbnew.app` beside `Contents/MacOS`
/// (#87's process listing).
fn pcb_editor_beside(gui: &Path) -> Option<PathBuf> {
    let dir = gui.parent()?;
    let sibling = dir.join(pcb_editor_filename());
    if sibling.is_file() {
        return Some(sibling);
    }
    let bundled = dir
        .parent()?
        .join("Applications/pcbnew.app/Contents/MacOS/pcbnew");
    bundled.is_file().then_some(bundled)
}

fn pcb_editor_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "pcbnew.exe"
    } else {
        "pcbnew"
    }
}

fn cli_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        installation_roots()
            .into_iter()
            .map(|root| root.join("bin").join(cli_filename()))
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        let mut paths = vec![
            PathBuf::from("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"),
            PathBuf::from("/usr/local/bin/kicad-cli"),
        ];
        if let Some(home) = crate::app_dirs::home_dir() {
            paths.push(home.join("Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"));
        }
        paths
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/bin/kicad-cli"),
            PathBuf::from("/usr/local/bin/kicad-cli"),
            PathBuf::from("/snap/kicad/current/usr/bin/kicad-cli"),
        ]
    }
}

fn gui_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        installation_roots()
            .into_iter()
            .map(|root| root.join("bin").join(gui_filename()))
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        vec![PathBuf::from(
            "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad",
        )]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // The fixed paths cover a server started with a reduced `PATH`.
        find_on_path(Path::new("kicad"))
            .into_iter()
            .chain(["/usr/bin/kicad", "/usr/local/bin/kicad"].map(PathBuf::from))
            .collect()
    }
}

/// Existing roots that directly contain KiCad's `symbols`, `footprints`, and
/// `3dmodels` directories, newest supported KiCad first.
pub fn share_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    #[cfg(target_os = "windows")]
    for install in installation_roots() {
        push_existing_unique(&mut roots, install.join("share").join("kicad"));
    }

    #[cfg(target_os = "macos")]
    {
        push_existing_unique(
            &mut roots,
            PathBuf::from("/Applications/KiCad/KiCad.app/Contents/SharedSupport"),
        );
        push_existing_unique(&mut roots, PathBuf::from("/usr/local/share/kicad"));
        push_existing_unique(&mut roots, PathBuf::from("/opt/homebrew/share/kicad"));
        if let Some(home) = crate::app_dirs::home_dir() {
            push_existing_unique(
                &mut roots,
                home.join("Applications/KiCad/KiCad.app/Contents/SharedSupport"),
            );
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for root in [
            PathBuf::from("/usr/share/kicad"),
            PathBuf::from("/usr/local/share/kicad"),
            PathBuf::from("/opt/kicad/share/kicad"),
            PathBuf::from("/var/lib/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad"),
            PathBuf::from("/snap/kicad/current/usr/share/kicad"),
        ] {
            push_existing_unique(&mut roots, root);
        }
        if let Some(home) = crate::app_dirs::home_dir() {
            push_existing_unique(
                &mut roots,
                home.join(
                    ".local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad",
                ),
            );
        }
    }

    if roots.is_empty() {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        WARNED.get_or_init(|| {
            tracing::warn!(
                target: "copperpour::kicad_install",
                "no KiCad bundled-library root was resolved; stock symbols, footprints, and 3D models may be unavailable; configure kicad_cli or the KICAD<major>_*_DIR variables"
            );
        });
    }

    roots
}

#[cfg(target_os = "windows")]
fn installation_roots() -> Vec<PathBuf> {
    static ROOTS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    ROOTS.get_or_init(discover_installation_roots).clone()
}

#[cfg(target_os = "windows")]
fn discover_installation_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for root in windows_registry_install_roots() {
        push_existing_unique(&mut roots, root);
    }
    let fallbacks = WINDOWS_FALLBACK_BASES.map(Path::new);
    for root in windows_well_known_install_roots(
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("ProgramFiles").as_deref(),
        std::env::var_os("ProgramFiles(x86)").as_deref(),
        &fallbacks,
    ) {
        push_existing_unique(&mut roots, root);
    }
    roots
}

fn resolve_configured(configured: &str) -> Option<PathBuf> {
    resolve_explicit_path(configured).or_else(|| find_bare_name(configured))
}

/// A bare name is looked up on `PATH` only, so a same-named file in the working
/// directory cannot stand in for it (#182).
fn find_bare_name(configured: &str) -> Option<PathBuf> {
    let path = Path::new(configured.trim());
    (path.components().count() == 1)
        .then(|| find_on_path(path))
        .flatten()
}

fn resolve_explicit_path(configured: &str) -> Option<PathBuf> {
    let path = PathBuf::from(configured.trim());
    (path.components().count() > 1 && path.is_file()).then_some(path)
}

pub(crate) fn find_on_path(filename: &Path) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    // An empty or relative entry would search the working directory again.
    std::env::split_paths(&paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(filename))
        .find(|path| path.is_file())
}

fn installation_root_from_binary(binary: &Path) -> Option<PathBuf> {
    let bin_dir = binary.parent()?;
    if !bin_dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        return None;
    }
    bin_dir.parent().map(Path::to_path_buf)
}

fn push_existing_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_dir() && !paths.contains(&path) {
        paths.push(path);
    }
}

/// A release version such as `10.0.3`, `10.0.0-rc1` or `10.99.0-123-gabc` as `(major, minor)`.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_kicad_release_version(version: &str) -> Option<(u32, u32)> {
    let (major, rest) = version.trim().split_once('.')?;
    let minor_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(major) || minor_len == 0 {
        return None;
    }
    Some((major.parse().ok()?, rest[..minor_len].parse().ok()?))
}

/// A version directory name, exactly `MAJOR.MINOR` such as `10.99`, as `(major, minor)`.
pub(crate) fn parse_kicad_version_dir(name: &str) -> Option<(u32, u32)> {
    let (major, minor) = name.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then_some((major.parse().ok()?, minor.parse().ok()?))
}

/// Subdirectories of `base` named `MAJOR.MINOR` (10.99 nightlies included), newest first.
pub(crate) fn version_subdirs_newest_first(base: &Path) -> Vec<((u32, u32), PathBuf)> {
    let mut dirs: Vec<_> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name();
            Some((parse_kicad_version_dir(name.to_str()?)?, entry.path()))
        })
        .collect();
    dirs.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    dirs
}

#[cfg(any(target_os = "windows", test))]
fn cli_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "kicad-cli.exe"
    } else {
        "kicad-cli"
    }
}

fn gui_filename() -> &'static str {
    if cfg!(target_os = "windows") {
        "kicad.exe"
    } else {
        "kicad"
    }
}

/// The KiCad folders searched on Windows beside the ones the environment
/// names, for an install outside `%LOCALAPPDATA%` and `%ProgramFiles%`.
#[cfg(target_os = "windows")]
const WINDOWS_FALLBACK_BASES: [&str; 4] = [
    r"C:\Program Files\KiCad",
    r"C:\KiCad",
    r"D:\KiCad",
    r"D:\Program Files\KiCad",
];

/// The install roots to try on Windows, from the per-user and machine-wide
/// program folders and then `fallbacks`: every version folder on disk first,
/// newest across all of them, then each supported version below each base,
/// then the bases themselves. The tests pass their own `fallbacks`, so the
/// machine's real installs do not change the result.
#[cfg(target_os = "windows")]
fn windows_well_known_install_roots(
    local_app_data: Option<&std::ffi::OsStr>,
    program_files: Option<&std::ffi::OsStr>,
    program_files_x86: Option<&std::ffi::OsStr>,
    fallbacks: &[&Path],
) -> Vec<PathBuf> {
    // A relative value would be searched below the working directory (#179).
    let absolute =
        |path: Option<&std::ffi::OsStr>| path.map(PathBuf::from).filter(|p| p.is_absolute());
    let mut bases = Vec::new();
    if let Some(path) = absolute(local_app_data) {
        bases.push(path.join("Programs").join("KiCad"));
    }
    if let Some(path) = absolute(program_files) {
        bases.push(path.join("KiCad"));
    }
    if let Some(path) = absolute(program_files_x86) {
        bases.push(path.join("KiCad"));
    }
    for fallback in fallbacks {
        let fallback = fallback.to_path_buf();
        if !bases.contains(&fallback) {
            bases.push(fallback);
        }
    }

    let mut roots = Vec::new();
    // Version dirs on disk first (10.99 nightlies included), newest across all bases.
    let mut found: Vec<_> = bases
        .iter()
        .flat_map(|base| version_subdirs_newest_first(base))
        .collect();
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    roots.extend(found.into_iter().map(|(_, dir)| dir));
    for version in SUPPORTED_VERSIONS {
        for base in &bases {
            let root = base.join(version);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    for base in bases {
        roots.push(base);
    }
    roots
}

#[cfg(target_os = "windows")]
fn windows_registry_install_roots() -> Vec<PathBuf> {
    use winreg::enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };
    use winreg::RegKey;

    const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut found: Vec<((u32, u32), PathBuf)> = Vec::new();

    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let root = RegKey::predef(hive);
            let Ok(uninstall) = root.open_subkey_with_flags(UNINSTALL, KEY_READ | view) else {
                continue;
            };
            for name in uninstall.enum_keys().flatten() {
                let Ok(key) = uninstall.open_subkey_with_flags(&name, KEY_READ | view) else {
                    continue;
                };
                let display_name: String = key.get_value("DisplayName").unwrap_or_default();
                let display_version: String = key.get_value("DisplayVersion").unwrap_or_default();
                if !display_name.to_ascii_lowercase().starts_with("kicad ") {
                    continue;
                }
                // Any release or nightly (e.g. 10.99), ordered newest first below.
                let Some(version) = parse_kicad_release_version(&display_version).or_else(|| {
                    display_name
                        .split_whitespace()
                        .find_map(parse_kicad_release_version)
                }) else {
                    continue;
                };
                let location: String = key.get_value("InstallLocation").unwrap_or_default();
                if !location.trim().is_empty() {
                    found.push((version, PathBuf::from(location.trim())));
                }
            }
        }
    }

    // Older KiCad installers used vendor keys instead of an uninstall entry.
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let root = RegKey::predef(hive);
            let Ok(vendor) = root.open_subkey_with_flags(r"SOFTWARE\KiCad", KEY_READ | view) else {
                continue;
            };
            for name in vendor.enum_keys().flatten() {
                let version = parse_kicad_release_version(&name).unwrap_or((0, 0));
                if version == (0, 0) && name != "KiCad" {
                    continue;
                }
                let Ok(key) = vendor.open_subkey_with_flags(&name, KEY_READ | view) else {
                    continue;
                };
                let location: String = key
                    .get_value("InstallDir")
                    .or_else(|_| key.get_value(""))
                    .unwrap_or_default();
                if !location.trim().is_empty() {
                    found.push((version, PathBuf::from(location.trim())));
                }
            }
        }
    }

    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let mut roots = Vec::new();
    for (_, path) in found {
        if path.is_dir() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With a relative `HOME`, no per-user KiCad root, `kicad-cli` or native
    /// bridge directory is found below the working directory, even one
    /// planted there (#179). Run in a child process, since `HOME` is
    /// process-wide.
    #[cfg(unix)]
    #[test]
    fn a_relative_home_finds_nothing_below_the_working_directory() {
        const CHILD: &str = "COPPERPOUR_TEST_KICAD_INSTALL_HOME_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let cwd = tempfile::tempdir().unwrap();
            for root in [
                "home/.local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad",
                "home/Applications/KiCad/KiCad.app/Contents/SharedSupport",
            ] {
                std::fs::create_dir_all(cwd.path().join(root)).unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "kicad_install::tests::a_relative_home_finds_nothing_below_the_working_directory",
                    "--nocapture",
                ])
                .current_dir(cwd.path())
                .env(CHILD, "1")
                .env("HOME", "home")
                .env_remove(crate::app_dirs::HOME_OVERRIDE)
                .env("XDG_DATA_HOME", "")
                .env("COPPERPOUR_BRIDGE_DIR", "")
                .env("KONNECT_BRIDGE_DIR", "")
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
        let found = share_roots().into_iter().chain(cli_candidates());
        #[cfg(feature = "native-bridge")]
        let found = found.chain(crate::native_specctra_bridge::registration_root());
        for path in found {
            assert!(path.is_absolute(), "{path:?}");
        }
    }

    #[test]
    fn version_names_parse_releases_and_nightlies() {
        assert_eq!(parse_kicad_release_version("10.99"), Some((10, 99)));
        assert_eq!(parse_kicad_release_version("10.0.3"), Some((10, 0)));
        assert_eq!(parse_kicad_release_version("10.0.0-rc1"), Some((10, 0)));
        assert_eq!(
            parse_kicad_release_version("10.99.0-123-gabc"),
            Some((10, 99))
        );
        let display_name = "KiCad 10.0.0-rc1";
        let from_name = display_name
            .split_whitespace()
            .find_map(parse_kicad_release_version);
        assert_eq!(from_name, Some((10, 0)));
        assert_eq!(parse_kicad_release_version("10"), None);
        assert_eq!(parse_kicad_release_version("10.x"), None);
        assert_eq!(parse_kicad_release_version("v10.0"), None);
        assert_eq!(parse_kicad_version_dir("10.99"), Some((10, 99)));
        assert_eq!(parse_kicad_version_dir("10.99.1"), None);
        assert_eq!(parse_kicad_version_dir("10.99-foo"), None);
        assert_eq!(parse_kicad_version_dir("10.0.0-rc1"), None);
    }

    #[test]
    fn version_subdirs_list_nightlies_newest_first() {
        let base = tempfile::tempdir().unwrap();
        for dir in ["8.0", "10.0", "10.99", "9.0", "10.0.1", "share"] {
            std::fs::create_dir_all(base.path().join(dir)).unwrap();
        }
        let names: Vec<_> = version_subdirs_newest_first(base.path())
            .into_iter()
            .map(|(_, dir)| dir.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["10.99", "10.0", "9.0", "8.0"]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn an_installed_nightly_root_comes_first() {
        let local = tempfile::tempdir().unwrap();
        for version in ["10.0", "10.99"] {
            std::fs::create_dir_all(local.path().join("Programs/KiCad").join(version)).unwrap();
        }
        let roots =
            windows_well_known_install_roots(Some(local.path().as_os_str()), None, None, &[]);
        assert_eq!(roots[0], local.path().join("Programs/KiCad/10.99"));
        assert_eq!(roots[1], local.path().join("Programs/KiCad/10.0"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn derives_install_root_from_cli() {
        let cli = Path::new(r"C:\Users\casey\AppData\Local\Programs\KiCad\10.0\bin\kicad-cli.exe");
        assert_eq!(
            installation_root_from_binary(cli),
            Some(PathBuf::from(
                r"C:\Users\casey\AppData\Local\Programs\KiCad\10.0"
            ))
        );
    }

    /// The version folders on disk come first, newest across every base; at
    /// one version the per-user install comes before the machine-wide one.
    /// Each supported version below each base follows, also where no folder
    /// is on disk. The fallback bases are the test's own (#1214), so a KiCad
    /// installed on the machine running the test does not change the order.
    #[cfg(target_os = "windows")]
    #[test]
    fn per_user_roots_are_newest_first() {
        let local = tempfile::tempdir().unwrap();
        let program_files = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let per_user = local.path().join("Programs").join("KiCad");
        let machine = program_files.path().join("KiCad");
        for dir in [
            per_user.join("10.0"),
            per_user.join("9.0"),
            machine.join("10.0"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let roots = windows_well_known_install_roots(
            Some(local.path().as_os_str()),
            Some(program_files.path().as_os_str()),
            None,
            &[fallback.path()],
        );
        assert_eq!(
            roots[..3],
            [
                per_user.join("10.0"),
                machine.join("10.0"),
                per_user.join("9.0")
            ]
        );
        assert!(roots.contains(&machine.join("9.0")), "{roots:?}");
        assert!(roots.contains(&fallback.path().join("10.0")), "{roots:?}");
        assert!(
            roots
                .iter()
                .all(|root| [&per_user, &machine, &fallback.path().to_path_buf()]
                    .iter()
                    .any(|base| root.starts_with(base))),
            "only the given bases: {roots:?}"
        );
    }

    /// A fallback base is searched on disk too: a newer version there comes
    /// before an older per-user one (#1176).
    #[cfg(target_os = "windows")]
    #[test]
    fn a_newer_version_in_a_fallback_base_comes_first() {
        let local = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(local.path().join("Programs/KiCad/10.0")).unwrap();
        std::fs::create_dir_all(fallback.path().join("10.99")).unwrap();
        let roots = windows_well_known_install_roots(
            Some(local.path().as_os_str()),
            None,
            None,
            &[fallback.path()],
        );
        assert_eq!(roots[0], fallback.path().join("10.99"));
        assert_eq!(roots[1], local.path().join("Programs/KiCad/10.0"));
    }

    /// A relative `LOCALAPPDATA` or `ProgramFiles` is not searched below the
    /// working directory (#179).
    #[cfg(target_os = "windows")]
    #[test]
    fn a_relative_base_is_not_searched() {
        use std::ffi::OsStr;

        let roots = windows_well_known_install_roots(
            Some(OsStr::new("relative")),
            Some(OsStr::new("Program Files")),
            Some(OsStr::new(r"C:\Program Files (x86)")),
            &[],
        );
        assert!(roots.iter().all(|root| root.is_absolute()), "{roots:?}");
        assert!(roots.contains(&PathBuf::from(r"C:\Program Files (x86)\KiCad\10.0")));
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a complete KiCad installation"]
    fn live_install_exposes_all_bundled_library_kinds() {
        let cli = find_cli("").expect("KiCad installation was not discovered");
        let install = installation_root_from_binary(&cli).expect("CLI was not under <root>/bin");
        let share = install.join("share").join("kicad");

        for kind in ["symbols", "footprints", "3dmodels"] {
            assert!(share.join(kind).is_dir(), "missing KiCad {kind} directory");
        }
        assert!(share_roots().contains(&share));
    }

    #[test]
    fn explicit_cli_and_sibling_gui_win() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let cli = bin.join(cli_filename());
        let gui = bin.join(gui_filename());
        std::fs::write(&cli, b"").unwrap();
        std::fs::write(&gui, b"").unwrap();

        assert_eq!(find_cli(cli.to_str().unwrap()), Some(cli.clone()));
        assert_eq!(find_gui(gui_filename(), cli.to_str().unwrap()), Some(gui));
    }

    /// Beside the GUI, or in the macOS bundle's own `pcbnew.app`.
    #[test]
    fn the_pcb_editor_is_the_resolved_installations() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let gui = bin.join(gui_filename());
        let editor = bin.join(pcb_editor_filename());
        std::fs::write(&gui, b"").unwrap();
        std::fs::write(&editor, b"").unwrap();
        assert_eq!(
            pcb_editor_or_default(gui.to_str().unwrap(), ""),
            editor.to_string_lossy()
        );

        let contents = temp.path().join("KiCad.app/Contents");
        let gui = contents.join("MacOS/kicad");
        let editor = contents.join("Applications/pcbnew.app/Contents/MacOS/pcbnew");
        std::fs::create_dir_all(gui.parent().unwrap()).unwrap();
        std::fs::create_dir_all(editor.parent().unwrap()).unwrap();
        std::fs::write(&gui, b"").unwrap();
        std::fs::write(&editor, b"").unwrap();
        assert_eq!(pcb_editor_beside(&gui), Some(editor));
    }

    /// Tests run in the package root, where `Cargo.toml` is a same-named file
    /// a bare name must not resolve to (#182).
    #[test]
    fn a_bare_name_never_resolves_to_the_working_directory() {
        assert!(Path::new("Cargo.toml").is_file());
        let not_relative = |found: Option<PathBuf>| found.is_none_or(|path| path.is_absolute());

        assert!(not_relative(find_cli("Cargo.toml")));
        assert!(not_relative(find_gui("Cargo.toml", "")));
        // A directory component makes it a path, which is taken as given.
        let explicit = Some(PathBuf::from("./Cargo.toml"));
        assert_eq!(find_cli("./Cargo.toml"), explicit);
        assert_eq!(find_gui("./Cargo.toml", ""), explicit);
    }
}
