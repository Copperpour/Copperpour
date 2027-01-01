//! KiCad installation discovery.
//!
//! Keep executable and bundled-library discovery behind this module so every
//! caller sees the same installations in the same order.  Discovery is
//! intentionally read-only: Windows and KiCad already persist install state,
//! while an explicit Copperpour configuration remains the durable override.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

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
/// `3dmodels` directories: the installation holding the running `kicad-cli`,
/// then the known ones, newest supported KiCad first.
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

    if let Some(running) = running_share_root() {
        put_first(&mut roots, running);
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

pub fn find_on_path(filename: &Path) -> Option<PathBuf> {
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

/// The bundled-library root of the installation holding `cli`: `share/kicad`
/// beside `bin`, or `SharedSupport` beside the macOS bundle's `MacOS`. A linked
/// `cli`, such as Homebrew's, belongs to the installation it points into.
fn share_root_from_cli(cli: &Path) -> Option<PathBuf> {
    // Canonicalizing on Windows would return a `\\?\` path.
    let cli = if cfg!(target_os = "windows") {
        cli.to_path_buf()
    } else {
        std::fs::canonicalize(cli).ok()?
    };
    if let Some(root) = installation_root_from_binary(&cli) {
        return Some(root.join("share").join("kicad"));
    }
    let dir = cli.parent()?;
    (dir.file_name()? == "MacOS").then(|| dir.with_file_name("SharedSupport"))
}

/// Put `running` first when it exists. A known root that is the same folder moves
/// there under its known name: `/snap/kicad/current`, not the revision behind it.
fn put_first(roots: &mut Vec<PathBuf>, running: PathBuf) {
    let Ok(folder) = std::fs::canonicalize(&running) else {
        return;
    };
    let known = roots
        .iter()
        .position(|root| std::fs::canonicalize(root).is_ok_and(|root| root == folder));
    let first = known.map_or(running, |index| roots.remove(index));
    roots.insert(0, first);
}

fn push_existing_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_dir() && !paths.contains(&path) {
        paths.push(path);
    }
}

/// How long `kicad-cli --version` may take, and how long a failure to learn the
/// version stands before it is asked again. Giving up on a slow first start would
/// send a global registration to the wrong folder, so the limit is generous.
pub(crate) const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const VERSION_RETRY: Duration = Duration::from_secs(60);

/// How long a resolved executable stands before `PATH` is searched again. The
/// version is asked for once per library row, too often to search each time.
const RESOLVE_AGAIN: Duration = Duration::from_secs(1);

/// The `kicad-cli` whose version [`running_version`] reports and whose
/// installation comes first in [`share_roots`].
static RUNNING: Mutex<Option<RunningCli>> = Mutex::new(None);

struct RunningCli {
    configured: String,
    probe: Option<VersionProbe>,
}

/// What one executable answered; it stands while the file is unchanged.
struct VersionProbe {
    /// The path as resolved, which `ask_version` runs.
    path: PathBuf,
    /// The canonicalized path, so a symlink retargeted to a different
    /// executable is noticed even when every file has the same mtime (the
    /// Nix store gives all of them mtime 1).
    canonical: PathBuf,
    modified: Option<SystemTime>,
    version: Option<(u32, u32)>,
    asked: Instant,
    resolved: Instant,
}

/// Name the `kicad_cli` this server process runs. Only a server sets it: until
/// then [`running_version`] is unknown, and nothing is executed.
pub fn set_running_cli(configured: &str) {
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(RunningCli {
        configured: configured.to_owned(),
        probe: None,
    });
}

/// The `(major, minor)` of the KiCad this server runs against, as its
/// `kicad-cli` reports it. The answer is kept until the executable changes —
/// a replaced file, or a symlink retargeted to a different executable — so a
/// KiCad upgrade under a running server is followed. A blank `kicad_cli`
/// leaves the version unknown.
pub fn running_version() -> Option<(u32, u32)> {
    RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()?
        .version()
}

/// [`share_root_from_cli`] of the `kicad-cli` this server runs, without executing
/// it. `None` until a server names one, and for a blank one, which has no path.
fn running_share_root() -> Option<PathBuf> {
    let cli = RUNNING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|running| running.recent_path().unwrap_or_else(|| running.resolve()))?;
    share_root_from_cli(&cli)
}

impl RunningCli {
    /// The executable the version was last asked of, while it still stands.
    fn recent_path(&self) -> Option<PathBuf> {
        self.probe
            .as_ref()
            .filter(|probe| probe.resolved.elapsed() < RESOLVE_AGAIN)
            .map(|probe| probe.path.clone())
    }

    fn version(&mut self) -> Option<(u32, u32)> {
        // A blank `kicad_cli` means no CLI: the version stays unknown and the
        // newest settings folder is used, as elsewhere blank disables the CLI.
        if self.configured.trim().is_empty() {
            return None;
        }
        let recent = self.recent_path();
        let resolved_again = recent.is_none();
        let path = recent.unwrap_or_else(|| self.resolve());
        // Read before the version, so a file replaced meanwhile is asked again.
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        // The canonical path notices a symlink retargeted to a different
        // executable even when the target's mtime does not change.
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(probe) = &mut self.probe
            && probe.path == path
            && probe.canonical == canonical
            && probe.modified == modified
            && (probe.version.is_some() || probe.asked.elapsed() < VERSION_RETRY)
        {
            if resolved_again {
                probe.resolved = Instant::now();
            }
            return probe.version;
        }
        let version = ask_version(&path, VERSION_TIMEOUT);
        if version.is_none() {
            tracing::warn!(
                target: "copperpour::kicad_install",
                "kicad-cli '{}' did not report a KiCad version; using the newest KiCad settings folder",
                path.display()
            );
        }
        self.probe = Some(VersionProbe {
            path,
            canonical,
            modified,
            version,
            asked: Instant::now(),
            resolved: Instant::now(),
        });
        version
    }

    /// As the tools resolve it: a wrong explicit path is not replaced by
    /// another KiCad. A blank setting is handled in [`RunningCli::version`]
    /// before this is called.
    fn resolve(&self) -> PathBuf {
        crate::tools::cli::resolve_cli_executable(&self.configured)
    }
}

/// Give a `kicad-cli` that is only asked for its version a throwaway settings
/// folder, which lasts as long as the returned guard. `kicad-cli` saves default
/// settings even then, and a KiCad that finds settings of its own version no
/// longer offers to import those of an older one. Without a temporary folder the
/// command stays as it is, since the version matters more.
pub fn use_throwaway_settings(command: &mut std::process::Command) -> Option<tempfile::TempDir> {
    let settings = tempfile::tempdir().ok()?;
    command.env("KICAD_CONFIG_HOME", settings.path());
    Some(settings)
}

/// Run `cli --version`, for at most `timeout`. The callers are synchronous and
/// run inside the server's runtime, so `tools::cli`'s async runner can't serve them.
pub(crate) fn ask_version(cli: &Path, timeout: Duration) -> Option<(u32, u32)> {
    use std::process::{Command, Stdio};

    let deadline = Instant::now() + timeout;
    let mut command = Command::new(cli);
    let _settings = use_throwaway_settings(&mut command);
    // Stdin is the MCP stream of a stdio server, so the child must not get it.
    let mut child = command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread: a grandchild can hold the pipe open past the deadline.
    let (sender, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::io::Read::read_to_end(&mut stdout, &mut bytes);
        let _ = sender.send(read.map(|_| bytes));
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = output
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
        .ok()?;
    status
        .success()
        .then(|| parse_version_output(&String::from_utf8_lossy(&bytes)))
        .flatten()
}

/// The version line of `kicad-cli --version`: `10.0.8`, or `KiCad 10.0.8`.
fn parse_version_output(output: &str) -> Option<(u32, u32)> {
    output
        .lines()
        .map(|line| {
            let line = line.trim();
            line.strip_prefix("KiCad ").unwrap_or(line)
        })
        .filter(|line| !line.contains(char::is_whitespace))
        .find_map(parse_kicad_release_version)
}

/// A release version such as `10.0.3`, `10.0.0-rc1` or `10.99.0-123-gabc` as `(major, minor)`.
pub fn parse_kicad_release_version(version: &str) -> Option<(u32, u32)> {
    let (major, rest) = version.trim().split_once('.')?;
    let minor_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(major) || minor_len == 0 {
        return None;
    }
    Some((major.parse().ok()?, rest[..minor_len].parse().ok()?))
}

/// A version directory name, exactly `MAJOR.MINOR` such as `10.99`, as `(major, minor)`.
pub fn parse_kicad_version_dir(name: &str) -> Option<(u32, u32)> {
    let (major, minor) = name.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then_some((major.parse().ok()?, minor.parse().ok()?))
}

/// Subdirectories of `base` named `MAJOR.MINOR` (10.99 nightlies included), newest first.
pub fn version_subdirs_newest_first(base: &Path) -> Vec<((u32, u32), PathBuf)> {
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
    use winreg::RegKey;
    use winreg::enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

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

    /// With a relative `HOME`, no per-user KiCad root or `kicad-cli`
    /// is found below the working directory, even one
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
        for path in found {
            assert!(path.is_absolute(), "{path:?}");
        }
    }

    /// With `kicad_cli` in a stable install, a newer install in a known place
    /// comes after it (#1752). Run in a child process, since the environment and
    /// the running `kicad-cli` are process-wide.
    #[test]
    fn the_running_clis_installation_comes_first() {
        const CHILD: &str = "COPPERPOUR_TEST_KICAD_INSTALL_ROOTS_CHILD";
        let listed = if cfg!(target_os = "windows") {
            "Programs/KiCad/10.99/share/kicad"
        } else if cfg!(target_os = "macos") {
            "Applications/KiCad/KiCad.app/Contents/SharedSupport"
        } else {
            ".local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad"
        };
        let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) else {
            let temp = tempfile::tempdir().unwrap();
            // macOS links its temporary folder; Windows would add a `\\?\` prefix.
            let home = if cfg!(target_os = "windows") {
                temp.path().to_path_buf()
            } else {
                temp.path().canonicalize().unwrap()
            };
            let stable = home.join("Programs/KiCad/10.0");
            std::fs::create_dir_all(home.join(listed)).unwrap();
            for install in [stable, home.join("custom")] {
                std::fs::create_dir_all(install.join("share/kicad")).unwrap();
                std::fs::create_dir(install.join("bin")).unwrap();
                std::fs::write(install.join("bin").join(cli_filename()), b"").unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "kicad_install::tests::the_running_clis_installation_comes_first",
                    "--nocapture",
                ])
                .env(CHILD, &home)
                .env(crate::app_dirs::HOME_OVERRIDE, &home)
                .env("LOCALAPPDATA", &home)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        // `custom` is in no known place on any platform.
        for install in ["Programs/KiCad/10.0", "custom"].map(|dir| home.join(dir)) {
            set_running_cli(install.join("bin").join(cli_filename()).to_str().unwrap());
            let roots = share_roots();
            assert_eq!(roots[0], install.join("share/kicad"));
            assert!(roots[1..].contains(&home.join(listed)), "{roots:?}");
        }
    }

    /// As snap's `current` links to the installed revision.
    #[cfg(unix)]
    #[test]
    fn a_known_root_moves_first_under_its_known_name() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other");
        let revision = temp.path().join("revision");
        let current = temp.path().join("current");
        std::fs::create_dir(&other).unwrap();
        std::fs::create_dir(&revision).unwrap();
        std::os::unix::fs::symlink(&revision, &current).unwrap();
        let mut roots = vec![other.clone(), current.clone()];
        put_first(&mut roots, revision);
        assert_eq!(roots, [current, other]);
    }

    /// As Homebrew links the macOS bundle's `kicad-cli` into its own `bin`.
    #[cfg(unix)]
    #[test]
    fn a_linked_cli_belongs_to_the_bundle_it_points_into() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let contents = base.join("KiCad.app/Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir(base.join("bin")).unwrap();
        std::fs::write(contents.join("MacOS/kicad-cli"), b"").unwrap();
        let link = base.join("bin/kicad-cli");
        std::os::unix::fs::symlink(contents.join("MacOS/kicad-cli"), &link).unwrap();
        assert_eq!(
            share_root_from_cli(&link),
            Some(contents.join("SharedSupport"))
        );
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
    fn version_output_is_a_line_of_its_own() {
        for (output, version) in [
            ("10.0.9\n", Some((10, 0))),
            ("KiCad 10.0.5\r\n", Some((10, 0))),
            ("10.99.0-123-gabc\n", Some((10, 99))),
            ("1.2 is a warning\n10.0.9\n", Some((10, 0))),
            ("no version\n", None),
            ("", None),
        ] {
            assert_eq!(parse_version_output(output), version, "{output:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_is_asked_again_only_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("kicad-cli");
        let runs = dir.path().join("runs");
        let install = |version: &str, modified: u64| {
            crate::write_executable_script::write_executable_script(
                &cli,
                format!("#!/bin/sh\necho run >> '{}'\n{version}\n", runs.display()),
            );
            std::fs::File::open(&cli)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(modified))
                .unwrap();
        };
        let run_count = || std::fs::read_to_string(&runs).unwrap().lines().count();
        let mut running = RunningCli {
            configured: cli.display().to_string(),
            probe: None,
        };

        install("echo 10.0.8", 1_000);
        assert_eq!(running.version(), Some((10, 0)));
        assert_eq!(running.version(), Some((10, 0)));
        assert_eq!(run_count(), 1);

        install("echo 10.99.0", 2_000);
        assert_eq!(running.version(), Some((10, 99)));
        assert_eq!(run_count(), 2);

        // A failure is not asked again for each library row.
        install("echo 10.0.8; exit 1", 3_000);
        assert_eq!(running.version(), None);
        assert_eq!(running.version(), None);
        assert_eq!(run_count(), 3);

        // After VERSION_RETRY the failure is asked again.
        running.probe.as_mut().unwrap().asked -= VERSION_RETRY;
        assert_eq!(running.version(), None);
        assert_eq!(run_count(), 4);
    }

    /// A symlink retargeted to a different executable is noticed even when
    /// the target's mtime does not change (every Nix store file has mtime 1).
    #[cfg(unix)]
    #[test]
    fn a_symlink_retargeted_to_a_different_executable_is_asked_again() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("kicad-cli");
        let stable = dir.path().join("stable");
        let nightly = dir.path().join("nightly");
        for (path, version) in [(&stable, "10.0.8"), (&nightly, "11.0.0")] {
            crate::write_executable_script::write_executable_script(
                path,
                format!("#!/bin/sh\necho {version}\n"),
            );
            // Both files get the same mtime, as in the Nix store.
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
        }
        symlink(&stable, &link).unwrap();
        let mut running = RunningCli {
            configured: link.display().to_string(),
            probe: None,
        };
        assert_eq!(running.version(), Some((10, 0)));

        // Retarget the link; the target's mtime is unchanged.
        symlink(&nightly, dir.path().join("next")).unwrap();
        std::fs::rename(dir.path().join("next"), &link).unwrap();
        assert_eq!(running.version(), Some((11, 0)));
    }

    /// A blank `kicad_cli` means no CLI: the version stays unknown and
    /// nothing is executed.
    #[test]
    fn a_blank_cli_leaves_the_version_unknown() {
        let mut running = RunningCli {
            configured: "  ".to_string(),
            probe: None,
        };
        assert_eq!(running.version(), None);
        assert!(running.probe.is_none());
    }

    /// As when another `kicad-cli` appears earlier on `PATH`, which the test
    /// cannot change: it is process-wide.
    #[cfg(unix)]
    #[test]
    fn another_executable_is_followed_while_the_old_one_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let cli = |name: &str, version: &str| {
            let path = dir.path().join(name);
            crate::write_executable_script::write_executable_script(
                &path,
                format!("#!/bin/sh\necho {version}\n"),
            );
            path.display().to_string()
        };
        let mut running = RunningCli {
            configured: cli("stable", "10.0.8"),
            probe: None,
        };
        assert_eq!(running.version(), Some((10, 0)));
        running.configured = cli("nightly", "10.99.0");
        running.probe.as_mut().unwrap().resolved -= RESOLVE_AGAIN;
        assert_eq!(running.version(), Some((10, 99)));
    }

    /// The upgrade lands while the old executable still answers.
    #[cfg(unix)]
    #[test]
    fn an_executable_replaced_during_the_probe_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("kicad-cli");
        let upgrade = dir.path().join("upgrade");
        use crate::write_executable_script::write_executable_script as write;
        write(&upgrade, "#!/bin/sh\necho 10.99.0\n");
        write(
            &cli,
            format!(
                "#!/bin/sh\nmv '{}' '{}'\necho 10.0.8\n",
                upgrade.display(),
                cli.display()
            ),
        );
        std::fs::File::open(&cli)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let mut running = RunningCli {
            configured: cli.display().to_string(),
            probe: None,
        };
        assert_eq!(running.version(), Some((10, 0)));
        assert_eq!(running.version(), Some((10, 99)));
    }

    #[test]
    fn a_missing_explicit_cli_is_not_replaced_by_another_kicad() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("kicad-cli");
        let mut running = RunningCli {
            configured: missing.display().to_string(),
            probe: None,
        };
        assert_eq!(running.version(), None);
        assert_eq!(running.probe.unwrap().path, missing);
    }

    #[cfg(unix)]
    #[test]
    fn a_cli_that_hangs_is_given_up_on() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("kicad-cli");
        // `exec` hangs the child itself; without it, only its pipe stays open.
        for script in ["exec sleep 30", "echo 10.0.8\nsleep 30 &"] {
            crate::write_executable_script::write_executable_script(
                &cli,
                format!("#!/bin/sh\n{script}\n"),
            );
            let started = Instant::now();
            assert_eq!(ask_version(&cli, Duration::from_millis(300)), None);
            assert!(started.elapsed() < Duration::from_secs(10), "{script}");
        }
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
