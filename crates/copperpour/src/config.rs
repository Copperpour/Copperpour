use copperpour_core::config_resolution::{ConfigResolution, ConfigSource};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// Where a configuration file load originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLoadOrigin {
    ExplicitPath,
    SearchPath,
}

impl ConfigLoadOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitPath => "explicit_path",
            Self::SearchPath => "search_path",
        }
    }
}

/// Structured classification for startup configuration load failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigLoadError {
    #[error("configuration path must not be empty ({})", .origin.as_str())]
    EmptyPath { origin: ConfigLoadOrigin },
    #[error("configuration file '{}' ({}) was not found: {detail}", .path.display(), .origin.as_str())]
    NotFound {
        origin: ConfigLoadOrigin,
        path: PathBuf,
        detail: String,
    },
    #[error("configuration file '{}' ({}) could not be read: {detail}", .path.display(), .origin.as_str())]
    Unreadable {
        origin: ConfigLoadOrigin,
        path: PathBuf,
        detail: String,
    },
    #[error("configuration file '{}' ({}) is not valid JSON: {detail}", .path.display(), .origin.as_str())]
    MalformedJson {
        origin: ConfigLoadOrigin,
        path: PathBuf,
        detail: String,
    },
    #[error("configuration file '{}' ({}) is not valid TOML: {detail}", .path.display(), .origin.as_str())]
    MalformedToml {
        origin: ConfigLoadOrigin,
        path: PathBuf,
        detail: String,
    },
    #[error("configuration file '{}' ({}) has an invalid setting: {detail}", .path.display(), .origin.as_str())]
    InvalidSetting {
        origin: ConfigLoadOrigin,
        path: PathBuf,
        detail: String,
    },
}

/// Log which configuration file configured the running process.
///
/// Shared by both the standalone binary and the embedded plugin entry point so
/// startup provenance is reported identically before the first tool call.
pub fn log_config_resolution(config_resolution: &ConfigResolution) {
    match (
        config_resolution.source(),
        config_resolution.selected_path(),
    ) {
        // An explicit path bypasses discovery, so a count of "later
        // candidates" would claim a search ran that never did.
        (ConfigSource::ExplicitPath, Some(path)) => info!(
            "configuration: explicit_path from {} (search list not consulted)",
            path.display(),
        ),
        (_, Some(path)) => info!(
            skipped_existing_paths = ?config_resolution.skipped_existing_paths(),
            "configuration: {} from {} ({} later candidate(s) exist and were not merged)",
            config_resolution.source().as_str(),
            path.display(),
            config_resolution.skipped_existing_paths().len(),
        ),
        (_, None) => info!(
            "configuration: {} (no configuration file was loaded)",
            config_resolution.source().as_str(),
        ),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Path to the kicad-cli binary
    #[serde(default = "default_kicad_cli")]
    pub kicad_cli: String,

    /// Path to the KiCAD binary (for launching the UI)
    #[serde(default = "default_kicad_binary")]
    pub kicad_binary: String,

    /// Default project directory
    #[serde(default)]
    pub project_dir: Option<PathBuf>,

    /// KiCad IPC socket path (NNG). When empty, resolved at startup from the
    /// KICAD_API_SOCKET env var, then from the platform's default socket path.
    #[serde(default)]
    #[serde(alias = "ipc_socket_path")]
    pub ipc_address: String,

    /// MCP server transport mode
    #[serde(default)]
    pub transport: TransportMode,

    /// HTTP server bind address (used when transport includes HTTP)
    #[serde(default = "default_http_address")]
    pub http_address: String,

    /// JLCPCB database cache path
    #[serde(default)]
    pub jlcpcb_db_path: Option<PathBuf>,

    /// Log level (error, warn, info, debug, trace)
    #[serde(default = "default_log_level")]
    pub log_level: String,

    /// Auto-load a tool's toolset on call instead of returning
    /// `toolset_not_loaded`. Off by default: toolsets accumulate monotonically
    /// once loaded, so auto-load trades one recoverable error for permanent
    /// context growth -- opt in only if that trade is worth it for your client.
    #[serde(default)]
    pub auto_load_toolsets: bool,

    /// Pre-load every toolset at startup so the very first `tools/list` of an
    /// MCP `2025-06-18` client is complete. Off by default: a full listing is
    /// about 506 KB, roughly 127K tokens, which is the whole reason the router
    /// exists. `startup_tools` is the setting for MCP `2026-07-28` clients.
    ///
    /// Turn it on for an MCP client that caches the initial tool list and does
    /// not act on `notifications/tools/list_changed`. For those clients a tool
    /// missing from the first listing can never be called at all --
    /// `load_toolset` reports the names it loaded but returns no schemas, so
    /// there is nothing for the client to invoke, and `auto_load_toolsets`
    /// cannot help because it only fires once a call is actually attempted.
    #[serde(default)]
    pub eager_toolsets: bool,

    /// Let the `call_tool` meta-tool run every tool, not only the reviewed
    /// read-only ones. Off by default. An MCP client asks for approval per
    /// tool name, and a call through `call_tool` carries the name `call_tool`:
    /// with this on, a client that has allowed `call_tool` runs mutating tools
    /// without the approval prompt each of them has under its own name. Turn it
    /// on only for a client that cannot call those tools directly and whose
    /// user accepts that. `call_tool` and `reload_server` stay refused.
    #[serde(default)]
    pub call_tool_allow_writes: bool,

    /// The tool list of MCP `2026-07-28` clients, which is fixed while the
    /// server runs, since they have no `load_toolset`. Unset lists every tool.
    /// Otherwise it is the starter kit plus the tools or whole toolsets named
    /// here, so an empty list is the starter kit alone. An unknown name stops
    /// the server at startup. `eager_toolsets` does not affect these clients.
    #[serde(default)]
    pub startup_tools: Option<Vec<String>>,

    /// Timeout, in seconds, of long kicad-cli operations (DRC, ERC, exports). A full DRC of a
    /// large board with creepage rules can take more than the default 600 s, all the more on a
    /// loaded machine. A timed-out kicad-cli is killed. Zero is read as one second, since zero
    /// would fail every call before kicad-cli could answer.
    #[serde(default = "default_kicad_cli_timeout_seconds")]
    pub kicad_cli_timeout_seconds: u64,

    /// By the nickname of a KiCad database library, the SQLite file to read
    /// instead of the one its `.kicad_dbl` names: a path, or an ODBC connection
    /// string, which can hold a password (#139).
    #[serde(default, deserialize_with = "dblib_sources")]
    pub dblib_sources: HashMap<String, String>,

    /// Sentry issue reporting and local crash/error capture settings (#824).
    #[serde(default)]
    pub issue_reporting: copperpour_core::issue_reporting::IssueReportingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransportMode {
    #[default]
    Stdio,
    Http,
    Both,
}

#[cfg(feature = "issue-reporting")]
impl TransportMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Both => "both",
        }
    }
}

/// Where the effective `ipc_address` came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcAddressSource {
    /// Set explicitly in a config file.
    Config,
    /// Taken from `KICAD_API_SOCKET` (set for plugins KiCad launches itself).
    Environment,
    /// Probed from the platform's default KiCad socket path.
    Detected,
    /// Several candidates qualify. Live tools will resolve them on demand.
    Ambiguous(Vec<String>),
    /// Nothing found — IPC tools will report the socket as unconfigured, and
    /// the ones with a file path will quietly use it.
    Unresolved,
}

impl IpcAddressSource {
    /// Whether the address may be looked for again while the server runs:
    /// only one that was detected or not found. A configured or environment
    /// address is the user's choice and is never replaced (#32).
    pub fn rediscovers(&self) -> bool {
        matches!(self, Self::Detected | Self::Ambiguous(_) | Self::Unresolved)
    }

    /// Report the resolution once tracing is initialized.
    pub fn log(&self, address: &str) {
        if let Some(message) = self.resolved_log_message(address) {
            info!("{message}");
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Environment => "KICAD_API_SOCKET",
            Self::Detected => "auto-detection",
            Self::Ambiguous(_) => "ambiguous",
            Self::Unresolved => "unresolved",
        }
    }

    pub fn start_prerequisite_checks(
        self,
        address: &str,
        handler: &copperpour_core::mcp::handler::McpHandler,
    ) {
        use copperpour_core::tools::IpcEndpoint;
        let source = self.as_str();
        let endpoint = match self {
            Self::Ambiguous(candidates) => IpcEndpoint::Ambiguous(candidates),
            _ => IpcEndpoint::Address(address.to_owned()),
        };
        handler.start_prerequisite_checks(source, endpoint);
    }

    fn resolved_log_message(&self, address: &str) -> Option<String> {
        if address.is_empty() {
            return None;
        }
        let source = self.as_str();
        Some(format!(
            "KiCad IPC address from {source}: {}",
            copperpour_ipc::redact_endpoint(address)
        ))
    }
}

impl Config {
    /// Apply the process-wide settings (the kicad-cli timeout, and which kicad-cli's
    /// version picks KiCad's settings folder) and build the server's
    /// configuration. Both entry points, the binary and the plugin FFI, start the server
    /// through this, so neither can leave a setting unapplied.
    pub fn apply_to_process(&self) -> copperpour_core::tools::ServerConfig {
        copperpour_core::tools::cli::set_long_timeout(self.kicad_cli_timeout_seconds);
        copperpour_core::kicad_install::set_running_cli(&self.kicad_cli);
        copperpour_core::tools::ServerConfig {
            kicad_cli: self.kicad_cli.clone(),
            kicad_binary: self.kicad_binary.clone(),
            ipc_address: self.ipc_address.clone(),
            project_dir: self.project_dir.clone(),
            jlcpcb_db_path: self.jlcpcb_db_path.clone(),
            auto_load_toolsets: self.auto_load_toolsets,
            eager_toolsets: self.eager_toolsets,
        }
    }

    /// Resolve the per-call JSONL log path for a real server process, logging a
    /// warning when no valid log directory is available. Both entry points
    /// (`main` and `ffi`) call this; in-process tests stay in-memory only
    /// (#1401).
    pub fn resolve_calls_log_path() -> Option<PathBuf> {
        let log_path = copperpour_core::observability::default_calls_log_path();
        if log_path.is_none() {
            if copperpour_core::app_dirs::env_var("STATE_DIR").is_some() {
                warn!("no call log: COPPERPOUR_STATE_DIR must be an absolute path");
            } else {
                warn!("no call log: {}", copperpour_core::app_dirs::NO_USER_DIR);
            }
        }
        log_path
    }
}

impl Config {
    /// Build the issue reporter for this process and, in non-test builds,
    /// register it globally and install the process-wide panic hook.
    ///
    /// Under `#[cfg(test)]`, returns an in-memory reporter without touching the
    /// host pending-reports directory, global reporter slot, or process panic
    /// hook, so unit-test panics in the same test binary never leak to Sentry
    /// (#1345).
    #[cfg(feature = "issue-reporting")]
    pub fn install_process_issue_reporting(
        &self,
        selected_config_path: Option<&Path>,
    ) -> std::sync::Arc<copperpour_core::issue_reporting::IssueReporter> {
        #[cfg(not(test))]
        {
            let reporter =
                std::sync::Arc::new(copperpour_core::issue_reporting::IssueReporter::new(
                    self.issue_reporting.clone(),
                    selected_config_path.map(Path::to_path_buf),
                    self.transport.as_str().to_string(),
                    self.project_dir.clone(),
                ));
            copperpour_core::issue_reporting::register_global_reporter(reporter.clone());
            copperpour_core::issue_reporting::install_panic_hook();
            reporter
        }
        #[cfg(test)]
        {
            let _ = selected_config_path;
            std::sync::Arc::new(copperpour_core::issue_reporting::IssueReporter::in_memory(
                self.issue_reporting.clone(),
                self.transport.as_str().to_string(),
                self.project_dir.clone(),
            ))
        }
    }

    /// Apply the settings that live on the handler, not in `ServerConfig`.
    /// Both entry points call this on the handler they built, as they call
    /// `apply_to_process` before building it.
    pub fn apply_to_handler(
        &self,
        handler: &mut copperpour_core::mcp::handler::McpHandler,
    ) -> anyhow::Result<()> {
        if let Some(names) = &self.startup_tools {
            handler.set_startup_tools(names)?;
        }
        handler.set_dblib_sources(self.dblib_sources.clone());
        if self.call_tool_allow_writes {
            handler.allow_call_tool_writes();
            warn!(
                "call_tool_allow_writes is on: a client that has allowed call_tool runs \
                 mutating tools without their individual approval prompts"
            );
        }
        #[cfg(feature = "issue-reporting")]
        {
            let reporter = self.install_process_issue_reporting(handler.selected_config_path());
            handler.set_issue_reporter(reporter);
        }
        Ok(())
    }
}

/// The error for a value of the wrong type would quote it, and it can be a
/// connection string.
fn dblib_sources<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<HashMap<String, String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value).map_err(|_| {
        serde::de::Error::custom(
            "dblib_sources must be a table that gives each library's nickname a path or a \
             connection string",
        )
    })
}

/// What is wrong with the TOML `content`, and where. The error's own text shows
/// the line, which can hold a password.
fn toml_error(content: &str, error: &toml::de::Error) -> String {
    let before = error.span().and_then(|span| content.get(..span.start));
    match before {
        Some(before) => format!("line {}: {}", before.split('\n').count(), error.message()),
        None => error.message().to_owned(),
    }
}

fn default_kicad_cli_timeout_seconds() -> u64 {
    copperpour_core::tools::cli::DEFAULT_LONG_TIMEOUT_SECS
}

fn default_kicad_cli() -> String {
    if cfg!(target_os = "windows") {
        "kicad-cli.exe".to_string()
    } else {
        "kicad-cli".to_string()
    }
}

fn default_kicad_binary() -> String {
    if cfg!(target_os = "windows") {
        "kicad.exe".to_string()
    } else {
        "kicad".to_string()
    }
}

/// KiCad's socket as a server started without `KICAD_API_SOCKET` finds it.
pub fn detected_ipc_endpoint() -> copperpour_ipc::IpcDetection {
    copperpour_ipc::socket::unprobed_candidate_endpoint(&copperpour_ipc::candidate_endpoints())
}

fn default_http_address() -> String {
    "127.0.0.1:3000".to_string()
}

fn default_log_level() -> String {
    "info".to_string()
}

impl Config {
    /// Load from `path` when given, else from the default search path, with
    /// both the effective `ipc_address` source and configuration-file
    /// provenance resolved either way.
    ///
    /// Every entry point loads through here. Resolution used to be the
    /// caller's job, and each caller that forgot it was a bug: #39 for
    /// `main.rs`, and `ffi.rs` silently ignoring KICAD_API_SOCKET until the
    /// same fix reached it.
    pub fn load_resolved(
        path: Option<&Path>,
    ) -> std::result::Result<(Self, IpcAddressSource, ConfigResolution), ConfigLoadError> {
        match path {
            Some(path) => {
                let mut config = Self::load_from(path)?;
                let ipc_source = config.resolve_ipc_address();
                Ok((config, ipc_source, ConfigResolution::explicit_path(path)))
            }
            None => Self::load(),
        }
    }

    /// Load config from the default search path, reporting which file was
    /// selected and which later existing files it shadowed, so
    /// `get_installation_info` can say what configured the process instead of
    /// leaving the user to guess (#419).
    ///
    /// Behaviour is unchanged: the first existing candidate wins, a malformed
    /// selected file is an error rather than permission to fall through to a
    /// later one, no candidates means defaults, and the environment fallback is
    /// applied after file or default resolution.
    fn load() -> std::result::Result<(Self, IpcAddressSource, ConfigResolution), ConfigLoadError> {
        let (selected, skipped) = select_config_candidate(&default_config_paths());

        let (mut config, resolution) = match selected {
            Some(path) => {
                let config = Self::load_from_with_origin(&path, ConfigLoadOrigin::SearchPath)?;
                (config, ConfigResolution::search_path(&path, &skipped))
            }
            None => (Self::default(), ConfigResolution::defaults()),
        };

        let ipc_source = config.resolve_ipc_address();
        Ok((config, ipc_source, resolution))
    }

    /// Fill in a blank `ipc_address`: env var first, then the platform default
    /// KiCad listens on. Must run on every load path — including
    /// `--config <file>`, which is how KiCad itself launches the server (with
    /// KICAD_API_SOCKET in the environment).
    ///
    /// Returns where the address came from so the caller can log it once
    /// tracing is up; a session that will silently fall back to file editing
    /// says so at startup rather than at the first confusing tool result.
    pub fn resolve_ipc_address(&mut self) -> IpcAddressSource {
        self.resolve_ipc_address_with(detected_ipc_endpoint)
    }

    fn resolve_ipc_address_with(
        &mut self,
        detect_ipc_endpoint: impl FnOnce() -> copperpour_ipc::IpcDetection,
    ) -> IpcAddressSource {
        let trimmed = self.ipc_address.trim().to_string();
        if !trimmed.is_empty() {
            self.ipc_address = trimmed;
            return IpcAddressSource::Config;
        }
        self.ipc_address.clear();
        if let Ok(sock) = std::env::var("KICAD_API_SOCKET") {
            let sock = sock.trim();
            if !sock.is_empty() {
                self.ipc_address = sock.to_string();
                return IpcAddressSource::Environment;
            }
        }
        self.adopt_ipc_endpoint(detect_ipc_endpoint())
    }

    /// Use what [`detected_ipc_endpoint`] found.
    pub fn adopt_ipc_endpoint(
        &mut self,
        detection: copperpour_ipc::IpcDetection,
    ) -> IpcAddressSource {
        match detection {
            copperpour_ipc::IpcDetection::Found(address) => {
                self.ipc_address = address;
                IpcAddressSource::Detected
            }
            copperpour_ipc::IpcDetection::Ambiguous(candidates) => {
                IpcAddressSource::Ambiguous(candidates)
            }
            copperpour_ipc::IpcDetection::NotFound => IpcAddressSource::Unresolved,
        }
    }

    /// Load config from a specific file path. Auto-detects JSON vs TOML by extension.
    pub fn load_from(path: &Path) -> std::result::Result<Self, ConfigLoadError> {
        Self::load_from_with_origin(path, ConfigLoadOrigin::ExplicitPath)
    }

    fn load_from_with_origin(
        path: &Path,
        origin: ConfigLoadOrigin,
    ) -> std::result::Result<Self, ConfigLoadError> {
        if path.as_os_str().is_empty() {
            return Err(ConfigLoadError::EmptyPath { origin });
        }

        let content = std::fs::read_to_string(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ConfigLoadError::NotFound {
                    origin,
                    path: path.to_path_buf(),
                    detail: err.to_string(),
                }
            } else {
                ConfigLoadError::Unreadable {
                    origin,
                    path: path.to_path_buf(),
                    detail: err.to_string(),
                }
            }
        })?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

        let config: Self = match ext {
            "json" => {
                serde_json::from_str(&content).map_err(|err| ConfigLoadError::MalformedJson {
                    origin,
                    path: path.to_path_buf(),
                    detail: err.to_string(),
                })
            }
            _ => toml::from_str(&content).map_err(|err| ConfigLoadError::MalformedToml {
                origin,
                path: path.to_path_buf(),
                detail: toml_error(&content, &err),
            }),
        }?;
        if let Some(names) = &config.startup_tools {
            copperpour_core::router::ToolRouter::new()
                .check_startup_tools(names)
                .map_err(|err| ConfigLoadError::InvalidSetting {
                    origin,
                    path: path.to_path_buf(),
                    detail: err.to_string(),
                })?;
        }
        Ok(config)
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            kicad_cli: default_kicad_cli(),
            kicad_binary: default_kicad_binary(),
            project_dir: None,
            // Blank until `resolve_ipc_address` fills it in.
            ipc_address: String::new(),
            transport: TransportMode::default(),
            http_address: default_http_address(),
            jlcpcb_db_path: None,
            log_level: default_log_level(),
            auto_load_toolsets: false,
            eager_toolsets: false,
            call_tool_allow_writes: false,
            startup_tools: None,
            kicad_cli_timeout_seconds: default_kicad_cli_timeout_seconds(),
            dblib_sources: HashMap::new(),
            issue_reporting: copperpour_core::issue_reporting::IssueReportingConfig::default(),
        }
    }
}

/// The configuration search list, in precedence order. Only the first existing
/// entry is loaded; the rest are shadowed, never merged.
fn default_config_paths() -> Vec<PathBuf> {
    let mut config_paths = vec![
        PathBuf::from("copperpour.toml"),
        PathBuf::from("settings.json"),
    ];
    config_paths.extend(exe_relative_settings_paths());
    config_paths.extend(dirs_config_path());
    config_paths
}

/// Pick the first existing candidate, and report the later ones that exist and
/// are therefore shadowed by it.
///
/// Split out from `Config::load` so precedence is testable against a supplied
/// list: the real list depends on the process working directory and
/// `current_exe()`, neither of which a test can change without affecting the
/// whole process.
fn select_config_candidate(candidates: &[PathBuf]) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut selected: Option<PathBuf> = None;
    let mut skipped = Vec::new();

    for path in candidates {
        if !path.exists() {
            continue;
        }
        if selected.is_none() {
            selected = Some(path.clone());
        } else {
            skipped.push(path.clone());
        }
    }

    (selected, skipped)
}

/// settings.json next to the binary, and one dir up (covers <plugin_dir>/bin/copperpour).
fn exe_relative_settings_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        paths.push(exe_dir.join("settings.json"));
        if let Some(parent_dir) = exe_dir.parent() {
            paths.push(parent_dir.join("settings.json"));
        }
    }
    paths
}

/// The per-user `config.toml`, or `None` when the user's home directory is
/// unknown.
fn dirs_config_path() -> Option<PathBuf> {
    use copperpour_core::app_dirs;
    // Linux keeps it in `~/.config/copperpour`, not the state directory.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let dir = app_dirs::home_dir().map(|home| app_dirs::user_dir(&home.join(".config"), false));
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let dir = app_dirs::user_state_dir();
    dir.map(|dir| dir.join("config.toml"))
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_temp(ext: &str, content: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::Builder::new()
            .suffix(&format!(".{ext}"))
            .tempfile()
            .unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f.flush().unwrap();
        f
    }

    // Malformed input must produce Err, never a panic (the class of bug
    // PR #9 found in the config *tools*; this pins the server config too).

    #[test]
    fn json_non_object_root_is_err_not_panic() {
        for bad in ["[1, 2, 3]", "42", "\"just a string\"", "null", "true"] {
            let f = write_temp("json", bad);
            assert!(Config::load_from(f.path()).is_err(), "input: {bad}");
        }
    }

    #[test]
    fn json_wrong_field_types_are_err() {
        for bad in [
            r#"{"transport": 42}"#,
            r#"{"transport": "carrier-pigeon"}"#,
            r#"{"kicad_cli": ["a", "b"]}"#,
            r#"{"log_level": {"nested": true}}"#,
        ] {
            let f = write_temp("json", bad);
            assert!(Config::load_from(f.path()).is_err(), "input: {bad}");
        }
    }

    #[test]
    fn toml_garbage_is_err_not_panic() {
        for bad in ["= = =", "[unclosed", "transport = ", "\u{0000}\u{FFFF}"] {
            let f = write_temp("toml", bad);
            assert!(Config::load_from(f.path()).is_err(), "input: {bad:?}");
        }
    }

    #[test]
    fn missing_file_is_err() {
        assert!(Config::load_from(std::path::Path::new("does/not/exist.toml")).is_err());
    }

    // Partial configs fill in defaults for everything omitted.

    #[test]
    fn empty_json_object_yields_defaults() {
        let f = write_temp("json", "{}");
        let c = Config::load_from(f.path()).unwrap();
        let d = Config::default();
        assert_eq!(c.kicad_cli, d.kicad_cli);
        assert_eq!(c.http_address, d.http_address);
        assert_eq!(c.log_level, d.log_level);
        assert!(matches!(c.transport, TransportMode::Stdio));
    }

    #[test]
    fn empty_toml_yields_defaults() {
        let f = write_temp("toml", "");
        let c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.log_level, "info");
    }

    #[test]
    fn kicad_cli_timeout_defaults_to_600_seconds() {
        let f = write_temp("toml", "");
        let c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.kicad_cli_timeout_seconds, 600);
        assert_eq!(Config::default().kicad_cli_timeout_seconds, 600);
    }

    /// `call_tool` stays read-only unless the configuration file says
    /// otherwise, and the handler learns it only through `apply_to_handler`.
    #[tokio::test]
    async fn call_tool_allow_writes_is_off_unless_configured() {
        let off = Config::load_from(write_temp("toml", "").path()).unwrap();
        assert!(!off.call_tool_allow_writes);
        assert!(!Config::default().call_tool_allow_writes);
        let toml = write_temp("toml", "call_tool_allow_writes = true\n");
        let json = write_temp("json", r#"{"call_tool_allow_writes": true}"#);
        for (config, expected) in [
            (off, false),
            (Config::load_from(toml.path()).unwrap(), true),
            (Config::load_from(json.path()).unwrap(), true),
        ] {
            assert_eq!(config.call_tool_allow_writes, expected);
            let mut handler = copperpour_core::mcp::handler::McpHandler::new(
                copperpour_core::tools::ServerConfig {
                    kicad_cli: config.kicad_cli.clone(),
                    kicad_binary: config.kicad_binary.clone(),
                    ipc_address: String::new(),
                    project_dir: None,
                    jlcpcb_db_path: None,
                    auto_load_toolsets: false,
                    eager_toolsets: false,
                },
            )
            .await
            .unwrap();
            assert!(!handler.call_tool_writes_allowed());
            config.apply_to_handler(&mut handler).unwrap();
            assert_eq!(handler.call_tool_writes_allowed(), expected);
        }
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn apply_to_handler_does_not_install_live_panic_hook_or_disk_reporter_in_tests() {
        let config = Config {
            issue_reporting: copperpour_core::issue_reporting::IssueReportingConfig {
                enabled: true,
                capture: false,
                automatic: false,
            },
            ..Config::default()
        };
        let mut handler =
            copperpour_core::mcp::handler::McpHandler::new(copperpour_core::tools::ServerConfig {
                kicad_cli: config.kicad_cli.clone(),
                kicad_binary: config.kicad_binary.clone(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            })
            .await
            .unwrap();

        let direct = config.install_process_issue_reporting(None);
        assert!(
            direct.store().is_none(),
            "unit tests must not construct a host-disk pending-reports store"
        );

        config.apply_to_handler(&mut handler).unwrap();

        assert!(
            handler.issue_reporter().store().is_none(),
            "unit tests must not attach a host-disk pending-reports store"
        );
        assert_eq!(
            handler.issue_reporter().effective_config(),
            config.issue_reporting.effective(),
            "apply_to_handler must still wire effective issue-reporting config onto the handler"
        );
        assert!(
            !copperpour_core::issue_reporting::has_global_reporter(),
            "unit tests must not register a process-global issue reporter"
        );
        assert!(
            !copperpour_core::issue_reporting::is_panic_hook_installed(),
            "unit tests must not install the process-global Sentry panic hook"
        );
    }

    /// The only test in this crate that touches the process-wide kicad-cli timeout.
    #[test]
    fn applying_the_config_sets_the_kicad_cli_timeout() {
        use copperpour_core::tools::cli::{DEFAULT_LONG_TIMEOUT_SECS, long_timeout};
        use std::time::Duration;

        let f = write_temp("toml", "kicad_cli_timeout_seconds = 1800\n");
        Config::load_from(f.path()).unwrap().apply_to_process();
        assert_eq!(long_timeout(), Duration::from_secs(1800));

        let f = write_temp("toml", "kicad_cli_timeout_seconds = 0\n");
        Config::load_from(f.path()).unwrap().apply_to_process();
        assert_eq!(long_timeout(), Duration::from_secs(1), "0 is read as 1 s");

        Config::default().apply_to_process();
        assert_eq!(
            long_timeout(),
            Duration::from_secs(DEFAULT_LONG_TIMEOUT_SECS)
        );
    }

    /// Any line can hold a password, so an error in one gives its number and the
    /// reason only, whatever the setting.
    #[test]
    fn malformed_toml_names_the_line_without_printing_it() {
        for (content, line, reason) in [
            (
                "\n[dblib_sources]\na = \"Pwd=secret\n",
                "line 3: ",
                "string",
            ),
            (
                "log_level = \"info\"\nkicad_cli = secret\n",
                "line 2: ",
                "string",
            ),
            (
                "\n\n\nauto_load_toolsets = 1 # secret\n",
                "line 4: ",
                "expected a boolean",
            ),
        ] {
            let error = Config::load_from(write_temp("toml", content).path()).unwrap_err();
            let error = error.to_string();
            let (_, detail) = error.split_once("is not valid TOML: ").unwrap();
            assert!(detail.starts_with(line), "{error}");
            assert!(detail.contains(reason), "{error}");
            assert!(!error.contains("secret"), "{error}");
        }
    }

    /// Its values can hold a password, so an error quotes none.
    #[test]
    fn dblib_sources_is_read_and_never_quoted() {
        let source = "Driver=SQLite3;Database=/a.sqlite;Pwd=secret";
        for (ext, content) in [
            (
                "toml",
                format!("[dblib_sources]\n\"KC dblib\" = \"{source}\"\n"),
            ),
            (
                "json",
                format!("{{\"dblib_sources\": {{\"KC dblib\": \"{source}\"}}}}"),
            ),
        ] {
            let c = Config::load_from(write_temp(ext, &content).path()).unwrap();
            assert_eq!(c.dblib_sources["KC dblib"], source);
        }
        for (ext, content, reason) in [
            (
                "toml",
                format!("dblib_sources = \"{source}\""),
                "must be a table",
            ),
            (
                "json",
                format!("{{\"dblib_sources\": \"{source}\"}}"),
                "must be a table",
            ),
            (
                "json",
                format!("{{\"dblib_sources\": {{\"KC dblib\": [\"{source}\"]}}}}"),
                "must be a table",
            ),
            // The file cannot be read at all: where, as for any setting.
            (
                "json",
                "{\"dblib_sources\": {\"KC dblib\": \"C:\\secret\"}}".to_owned(),
                "invalid escape at line 1 column",
            ),
        ] {
            let error = Config::load_from(write_temp(ext, &content).path()).unwrap_err();
            let error = format!("{error} {error:?}");
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn kicad_cli_timeout_is_read_from_toml() {
        let f = write_temp("toml", "kicad_cli_timeout_seconds = 1800\n");
        let c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.kicad_cli_timeout_seconds, 1800);
    }

    #[test]
    fn partial_toml_overrides_only_named_fields() {
        let f = write_temp(
            "toml",
            "transport = \"http\"\nhttp_address = \"127.0.0.1:9999\"\n",
        );
        let c = Config::load_from(f.path()).unwrap();
        assert!(matches!(
            c.transport,
            TransportMode::Both | TransportMode::Http
        ));
        assert!(matches!(c.transport, TransportMode::Http));
        assert_eq!(c.http_address, "127.0.0.1:9999");
        assert_eq!(c.log_level, "info"); // untouched default
    }

    // Mutates the process-wide env var, so these two run serially.
    static ENV_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn empty_ipc_address_falls_back_to_env_var_when_no_config_found() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::set_var("KICAD_API_SOCKET", "ipc://env-fallback.sock") };
        let mut c = Config::default();
        assert_eq!(c.resolve_ipc_address(), IpcAddressSource::Environment);
        assert_eq!(c.ipc_address, "ipc://env-fallback.sock");
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };
    }

    #[test]
    fn blank_env_value_falls_back_to_detection() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::set_var("KICAD_API_SOCKET", " \t ") };

        let mut c = Config::default();
        let source = c.resolve_ipc_address_with(|| {
            copperpour_ipc::IpcDetection::Found("ipc:///tmp/kicad/api.sock".to_string())
        });

        assert_eq!(source, IpcAddressSource::Detected);
        assert_eq!(c.ipc_address, "ipc:///tmp/kicad/api.sock");
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };
    }

    #[test]
    fn resolved_log_message_redacts_endpoint_secrets() {
        let message = IpcAddressSource::Environment
            .resolved_log_message("tcp://user:secret@127.0.0.1:9000?token=hidden#detail")
            .unwrap();

        assert_eq!(
            message,
            "KiCad IPC address from KICAD_API_SOCKET: \
             tcp://[redacted]@127.0.0.1:9000 [query/fragment redacted]"
        );
        assert!(!message.contains("secret"));
        assert!(!message.contains("hidden"));
    }

    #[test]
    fn explicit_empty_ipc_address_in_config_file_does_not_block_env_var() {
        // A present-but-blank field must not out-rank the env var the way
        // a merely-missing field would (#39).
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::set_var("KICAD_API_SOCKET", "ipc://env-wins.sock") };

        let f = write_temp("json", r#"{"ipc_socket_path": ""}"#);
        let mut c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.ipc_address, "", "sanity: file's blank value loaded as-is");

        c.resolve_ipc_address();
        assert_eq!(c.ipc_address, "ipc://env-wins.sock");

        // But an explicit file value must out-rank the env var.
        let f = write_temp("json", r#"{"ipc_socket_path": "ipc://file-wins.sock"}"#);
        let mut c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.resolve_ipc_address(), IpcAddressSource::Config);
        assert_eq!(c.ipc_address, "ipc://file-wins.sock");

        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };
    }

    #[test]
    fn whitespace_only_ipc_address_in_config_file_does_not_block_env_or_detection() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };

        let f = write_temp("json", r#"{"ipc_socket_path": "   "}"#);
        let mut c = Config::load_from(f.path()).unwrap();
        let source = c.resolve_ipc_address_with(|| {
            copperpour_ipc::IpcDetection::Found("ipc:///tmp/kicad/api.sock".to_string())
        });
        assert_eq!(source, IpcAddressSource::Detected);
        assert_eq!(c.ipc_address, "ipc:///tmp/kicad/api.sock");
    }

    // Auto-detection: only reached when neither the file nor the env var
    // names an address.

    #[test]
    fn blank_address_and_no_env_var_falls_back_to_the_detected_socket() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };

        let mut c = Config::default();
        let source = c.resolve_ipc_address_with(|| {
            copperpour_ipc::IpcDetection::Found("ipc:///tmp/kicad/api.sock".to_string())
        });
        assert_eq!(source, IpcAddressSource::Detected);
        assert_eq!(c.ipc_address, "ipc:///tmp/kicad/api.sock");
    }

    #[test]
    fn env_var_out_ranks_the_detected_socket() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::set_var("KICAD_API_SOCKET", "ipc://env-wins.sock") };

        let mut c = Config::default();
        let source = c.resolve_ipc_address_with(|| {
            copperpour_ipc::IpcDetection::Found("ipc:///tmp/kicad/api.sock".to_string())
        });
        assert_eq!(source, IpcAddressSource::Environment);
        assert_eq!(c.ipc_address, "ipc://env-wins.sock");

        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };
    }

    #[test]
    fn config_value_out_ranks_the_detected_socket_and_is_not_probed() {
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };

        let f = write_temp("json", r#"{"ipc_socket_path": "ipc://file-wins.sock"}"#);
        let mut c = Config::load_from(f.path()).unwrap();
        let source = c.resolve_ipc_address_with(|| panic!("must not probe a configured address"));
        assert_eq!(source, IpcAddressSource::Config);
        assert_eq!(c.ipc_address, "ipc://file-wins.sock");
    }

    #[test]
    fn nothing_found_leaves_the_address_empty() {
        // Empty keeps the "socket path not configured" guidance in the tools'
        // errors instead of a dial failure against a guessed address.
        let _guard = ENV_GUARD.lock().unwrap();
        // SAFETY: serialized by `ENV_GUARD` for the duration of this test.
        unsafe { std::env::remove_var("KICAD_API_SOCKET") };

        let mut c = Config::default();
        let source = c.resolve_ipc_address_with(|| copperpour_ipc::IpcDetection::NotFound);
        assert_eq!(source, IpcAddressSource::Unresolved);
        assert_eq!(c.ipc_address, "");
    }

    #[test]
    fn legacy_ipc_socket_path_alias_still_works() {
        // settings.json written by the KiCAD plugin dialog uses the alias.
        let f = write_temp("json", r#"{"ipc_socket_path": "ipc://test.sock"}"#);
        let c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.ipc_address, "ipc://test.sock");
    }

    #[test]
    fn unknown_extension_parses_as_toml() {
        let f = write_temp("conf", "log_level = \"debug\"\n");
        let c = Config::load_from(f.path()).unwrap();
        assert_eq!(c.log_level, "debug");
    }

    // ─── Config provenance (#419) ─────────────────────────────────────────
    //
    // The candidate list is supplied rather than discovered so precedence is
    // testable: the real list depends on the working directory and
    // `current_exe()`, and changing either is process-wide.

    fn touch(dir: &std::path::Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "").expect("write candidate");
        path
    }

    #[test]
    fn no_candidate_exists_selects_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let candidates = vec![
            dir.path().join("copperpour.toml"),
            dir.path().join("a.json"),
        ];

        let (selected, skipped) = select_config_candidate(&candidates);

        assert!(selected.is_none(), "nothing exists, so nothing is selected");
        assert!(skipped.is_empty());
    }

    #[test]
    fn first_missing_second_existing_selects_the_second() {
        let dir = tempfile::tempdir().unwrap();
        let second = touch(dir.path(), "settings.json");
        let candidates = vec![dir.path().join("copperpour.toml"), second.clone()];

        let (selected, skipped) = select_config_candidate(&candidates);

        assert_eq!(selected.as_ref(), Some(&second));
        assert!(skipped.is_empty(), "nothing exists after the selected file");
    }

    #[test]
    fn first_wins_and_a_later_existing_file_is_reported_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let first = touch(dir.path(), "copperpour.toml");
        let missing = dir.path().join("settings.json");
        let third = touch(dir.path(), "config.toml");
        let candidates = vec![first.clone(), missing, third.clone()];

        let (selected, skipped) = select_config_candidate(&candidates);

        assert_eq!(selected.as_ref(), Some(&first), "first existing wins");
        assert_eq!(
            skipped,
            vec![third],
            "the shadowed file is named, not merged"
        );
    }

    #[test]
    fn a_malformed_selected_file_is_an_error_not_a_fall_through() {
        // The behaviour most worth pinning: a broken file must not silently hand
        // over to a later valid one, which would load settings the user never
        // pointed at while their real file sat unreported.
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("copperpour.toml");
        std::fs::write(&broken, "this is not = valid toml [[[").unwrap();
        let valid = dir.path().join("settings.json");
        std::fs::write(&valid, "{}").unwrap();

        let (selected, _) = select_config_candidate(&[broken.clone(), valid]);
        assert_eq!(selected.as_ref(), Some(&broken));
        assert!(
            Config::load_from(&broken).is_err(),
            "the selected file is malformed, so loading it must fail"
        );
    }

    #[test]
    fn defaults_resolution_reports_no_path() {
        let resolution = ConfigResolution::defaults();
        assert_eq!(resolution.source().as_str(), "defaults");
        assert!(resolution.selected_path().is_none());
    }

    #[test]
    fn an_explicit_config_does_not_report_the_automatic_list_as_skipped() {
        // --config bypasses discovery, so reporting search candidates as
        // "skipped" would claim they took part in a search that never ran.
        let dir = tempfile::tempdir().unwrap();
        let explicit = touch(dir.path(), "explicit.toml");

        let resolution = ConfigResolution::explicit_path(&explicit);

        assert_eq!(resolution.source().as_str(), "explicit_path");
        assert!(resolution.skipped_existing_paths().is_empty());
    }

    /// Only a detected or missing address is looked for again (#32).
    #[test]
    fn only_detected_or_missing_addresses_are_rediscovered() {
        assert!(IpcAddressSource::Detected.rediscovers());
        assert!(IpcAddressSource::Unresolved.rediscovers());
        assert!(!IpcAddressSource::Config.rediscovers());
        assert!(!IpcAddressSource::Environment.rediscovers());
    }

    #[test]
    fn load_from_classifies_empty_missing_unreadable_and_malformed_configs() {
        assert_eq!(
            Config::load_from(Path::new("")).unwrap_err(),
            ConfigLoadError::EmptyPath {
                origin: ConfigLoadOrigin::ExplicitPath
            }
        );

        let missing = Path::new("does/not/exist-structured.toml");
        assert!(matches!(
            Config::load_from(missing).unwrap_err(),
            ConfigLoadError::NotFound {
                origin: ConfigLoadOrigin::ExplicitPath,
                path,
                ..
            } if path == missing
        ));

        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Config::load_from(dir.path()).unwrap_err(),
            ConfigLoadError::Unreadable {
                origin: ConfigLoadOrigin::ExplicitPath,
                ..
            }
        ));

        let bad_json = write_temp("json", "{not json");
        assert!(matches!(
            Config::load_from(bad_json.path()).unwrap_err(),
            ConfigLoadError::MalformedJson {
                origin: ConfigLoadOrigin::ExplicitPath,
                ..
            }
        ));

        let bad_toml = write_temp("toml", "broken = [[[");
        assert!(matches!(
            Config::load_from(bad_toml.path()).unwrap_err(),
            ConfigLoadError::MalformedToml {
                origin: ConfigLoadOrigin::ExplicitPath,
                ..
            }
        ));
    }
}
