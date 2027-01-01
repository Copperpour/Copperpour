//! Freerouting: finding the JAR and its Java runtime, and routing a Specctra
//! DSN through the JAR's headless MCP server ([`mcp`]).
//!
//! The `check_freerouting` and `route_specctra_dsn` tools are registered in
//! the `autorouting` toolset.

pub mod mcp;

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{BoundedList, extension_is, get_path, response_limit};
use anyhow::Context;
use serde_json::json;
use std::path::{Path, PathBuf};

fn is_freerouting_jar(path: &Path) -> bool {
    path.is_file()
        && extension_is(path, "jar")
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().contains("freerouting"))
}

// The macOS package uses an unversioned main JAR. jpackage puts the
// --app-version passed by Freerouting's release script in the launcher config.
fn macos_bundle_version(path: &Path) -> Option<String> {
    if !path.ends_with("freerouting.app/Contents/app/freerouting-executable.jar") {
        return None;
    }
    let config = std::fs::read_to_string(path.with_file_name("freerouting.cfg")).ok()?;
    config
        .lines()
        .find_map(|line| line.strip_prefix("java-options=-Djpackage.app-version="))
        .map(String::from)
}

/// Freerouting introduced stdio MCP in 2.3.0. An unversioned executable
/// might support it, so prefer that to a known pre-MCP release.
fn freerouting_jar_rank(path: &Path) -> (bool, Vec<u64>, bool) {
    let bundle_version = macos_bundle_version(path);
    let stem = bundle_version
        .as_deref()
        .or_else(|| path.file_stem()?.to_str())
        .unwrap_or_default();
    let Some(start) = stem.find(|c: char| c.is_ascii_digit()) else {
        return (true, Vec::new(), false);
    };
    let rest = &stem[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let version: Vec<u64> = rest[..end]
        .split('.')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u64>().unwrap_or(u64::MAX))
        .collect();
    (version.as_slice() >= &[2, 3], version, end == rest.len())
}

fn best_jar(jars: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    // Keep the first search root (or first name) on equal versions.
    jars.min_by_key(|path| std::cmp::Reverse(freerouting_jar_rank(path)))
}

fn find_freerouting_jar_below(root: &Path, remaining_depth: usize) -> Option<PathBuf> {
    if is_freerouting_jar(root) {
        return Some(root.to_path_buf());
    }
    if remaining_depth == 0 || !root.is_dir() {
        return None;
    }

    let mut entries = std::fs::read_dir(root).ok()?.flatten().collect::<Vec<_>>();
    entries.sort_by_cached_key(|entry| entry.file_name());

    best_jar(entries.into_iter().filter_map(|entry| {
        let path = entry.path();
        if entry.file_type().ok()?.is_dir() {
            return find_freerouting_jar_below(&path, remaining_depth - 1);
        }
        is_freerouting_jar(&path).then_some(path)
    }))
}

/// Where Freerouting discovery looks when the caller passes no `jar_path`, in
/// the order it looks. The concrete places come from the tables below, and
/// both the search and the `jar_path` description are built from those tables,
/// so what the schema says and what the search does cannot drift apart. There
/// is no configuration setting: the schema once said "uses config default" for
/// one that never existed (#787).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FreeroutingLocation {
    KicadThirdPartyVariable,
    KicadPluginFolder,
    WorkingDirectory,
    SystemDirectory,
    PathDirectory,
}

/// Keep reporting these standard locations even before KiCad creates them.
const FREEROUTING_KICAD_VERSIONS: [&str; 3] = ["10.0", "9.0", "8.0"];

/// Plugin folders below a home directory: the variable naming the home, the
/// folder below it (`<version>` stands for each version), and whether it is
/// searched on Windows only. A home that is not absolute is skipped.
const FREEROUTING_PLUGIN_FOLDERS: [(&str, &str, bool); 3] = [
    ("HOME", "Documents/KiCad/<version>/3rdparty/plugins", false),
    (
        "HOME",
        ".local/share/kicad/<version>/3rdparty/plugins",
        false,
    ),
    (
        "USERPROFILE",
        "Documents/KiCad/<version>/3rdparty/plugins",
        true,
    ),
];

/// The JAR looked for in the server's working directory.
const FREEROUTING_WORKING_DIRECTORY_JAR: &str = "freerouting.jar";

/// System install directories.
fn system_directories(macos: bool) -> impl Iterator<Item = &'static str> {
    ["/usr/local/lib/freerouting", "/opt/freerouting"]
        .into_iter()
        .chain(macos.then_some("/Applications/freerouting.app/Contents/app"))
}

/// The variable whose directories are searched last.
const FREEROUTING_PATH_VARIABLE: &str = "PATH";

impl FreeroutingLocation {
    /// Every location, in search order.
    const ALL: [Self; 5] = [
        Self::KicadThirdPartyVariable,
        Self::KicadPluginFolder,
        Self::WorkingDirectory,
        Self::SystemDirectory,
        Self::PathDirectory,
    ];

    fn kind(self) -> &'static str {
        match self {
            Self::KicadThirdPartyVariable => "kicad_3rd_party_variable",
            Self::KicadPluginFolder => "kicad_plugin_folder",
            Self::WorkingDirectory => "working_directory",
            Self::SystemDirectory => "system_directory",
            Self::PathDirectory => "path_directory",
        }
    }

    /// How many directory levels below one of these roots are searched.
    fn depth(self) -> usize {
        match self {
            Self::KicadThirdPartyVariable | Self::KicadPluginFolder => 5,
            Self::WorkingDirectory => 0,
            Self::SystemDirectory => 3,
            Self::PathDirectory => 1,
        }
    }

    fn description(self) -> String {
        match self {
            Self::KicadThirdPartyVariable => {
                "every KICAD<N>_3RD_PARTY directory (N is a KiCad major version)".into()
            }
            Self::KicadPluginFolder => format!(
                "KiCad plugin folders for {} and every other installed major.minor version: {}",
                english_list(FREEROUTING_KICAD_VERSIONS.iter().map(|v| v.to_string())),
                english_list(FREEROUTING_PLUGIN_FOLDERS.iter().map(
                    |(home, folder, windows_only)| {
                        let place = format!("${home}/{folder}");
                        if *windows_only {
                            format!("{place} (Windows only)")
                        } else {
                            place
                        }
                    }
                ))
            ),
            Self::WorkingDirectory => {
                format!("{FREEROUTING_WORKING_DIRECTORY_JAR} in the server's working directory")
            }
            Self::SystemDirectory => {
                english_list(system_directories(cfg!(target_os = "macos")).map(String::from))
            }
            Self::PathDirectory => format!("every directory on {FREEROUTING_PATH_VARIABLE}"),
        }
    }
}

/// `a`, `a and b`, or `a, b and c`.
fn english_list(items: impl Iterator<Item = String>) -> String {
    let items: Vec<String> = items.collect();
    match items.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub fn freerouting_jar_path_description() -> String {
    let locations = FreeroutingLocation::ALL
        .iter()
        .map(|location| location.description())
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Path to a Freerouting JAR (optional). When omitted, Copperpour searches, in order: \
         {locations}. Across all locations the highest version (file name or macOS \
         launcher config) from 2.3.0 \
         (stdio MCP) wins, then an unversioned JAR, then the newest older version. \
         Relative paths are taken from the server's \
         working directory. \
         There is no configuration setting for it."
    )
}

/// One place discovery looked, and how many directory levels below it.
#[derive(Debug, Clone, PartialEq)]
struct FreeroutingSearchRoot {
    location: FreeroutingLocation,
    /// Always absolute: a relative `KICAD*_3RD_PARTY` or `PATH` entry is taken
    /// from the server's working directory, which is where the search reads
    /// it. A relative home is skipped instead (#179).
    path: PathBuf,
    depth: usize,
}

impl FreeroutingSearchRoot {
    fn evidence(&self) -> serde_json::Value {
        json!({
            "kind": self.location.kind(),
            "location_path": self.path,
            "max_depth": self.depth,
            "exists": self.path.exists(),
        })
    }
}

fn freerouting_search_roots() -> Vec<FreeroutingSearchRoot> {
    freerouting_search_roots_from(
        std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()),
        // On Unix, `HOME` as everywhere else: the account's home when unset.
        |name| match name {
            "HOME" if cfg!(unix) => crate::app_dirs::home_dir().map(Into::into),
            _ => std::env::var_os(name),
        },
        &std::env::current_dir().unwrap_or_default(),
        cfg!(target_os = "macos"),
    )
}

/// The search roots for a given environment, so a test can supply one without
/// touching the process's own.
fn freerouting_search_roots_from(
    names: impl Iterator<Item = String>,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    working_directory: &Path,
    macos: bool,
) -> Vec<FreeroutingSearchRoot> {
    let mut roots: Vec<FreeroutingSearchRoot> = Vec::new();
    let mut push = |location: FreeroutingLocation, path: PathBuf| {
        let path = if path.is_absolute() {
            path
        } else {
            working_directory.join(path)
        };
        // `HOME` and `USERPROFILE` are often the same directory (Git Bash on
        // Windows sets both), and searching a root twice only repeats it in
        // the evidence.
        if !roots.iter().any(|root| root.path == path) {
            roots.push(FreeroutingSearchRoot {
                location,
                depth: location.depth(),
                path,
            })
        }
    };
    let below = |base: PathBuf, folder: &str| folder.split('/').fold(base, |p, part| p.join(part));

    let mut variables = names
        .filter_map(|name| {
            let key = if cfg!(windows) {
                name.to_ascii_uppercase()
            } else {
                name.clone()
            };
            let major = key.strip_prefix("KICAD")?.strip_suffix("_3RD_PARTY")?;
            Some((major.parse::<u32>().ok()?, name))
        })
        .collect::<Vec<_>>();
    variables.sort_by(|a, b| b.cmp(a));
    for (_, variable) in variables {
        if let Some(path) = var(&variable) {
            push(
                FreeroutingLocation::KicadThirdPartyVariable,
                PathBuf::from(path),
            );
        }
    }

    let mut homes: Vec<&str> = FREEROUTING_PLUGIN_FOLDERS
        .iter()
        .map(|(home, _, _)| *home)
        .collect();
    homes.dedup();
    for home_variable in homes {
        // A relative home is no home, not a folder below the cwd (#179).
        let Some(home) = var(home_variable)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
        else {
            continue;
        };
        for (variable, folder, windows_only) in FREEROUTING_PLUGIN_FOLDERS {
            if variable != home_variable || (windows_only && !cfg!(target_os = "windows")) {
                continue;
            }
            let (base, suffix) = folder.split_once("<version>/").unwrap();
            let base = below(home.clone(), base);
            let installed = std::fs::read_dir(&base)
                .into_iter()
                .flatten()
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok());
            let mut versions = installed
                .chain(FREEROUTING_KICAD_VERSIONS.map(String::from))
                .filter_map(|name| {
                    let (major, minor) = name.split_once('.')?;
                    Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?, name))
                })
                .collect::<Vec<_>>();
            versions.sort_unstable();
            versions.dedup();
            for (_, _, version) in versions.into_iter().rev() {
                push(
                    FreeroutingLocation::KicadPluginFolder,
                    below(base.join(version), suffix),
                );
            }
        }
    }

    push(
        FreeroutingLocation::WorkingDirectory,
        PathBuf::from(FREEROUTING_WORKING_DIRECTORY_JAR),
    );
    for directory in system_directories(macos) {
        push(
            FreeroutingLocation::SystemDirectory,
            PathBuf::from(directory),
        );
    }
    if let Some(path) = var(FREEROUTING_PATH_VARIABLE) {
        for directory in std::env::split_paths(&path) {
            push(FreeroutingLocation::PathDirectory, directory);
        }
    }
    roots
}

/// What looking for the Freerouting JAR found.
#[derive(Debug, PartialEq)]
enum FreeroutingJar {
    Found(PathBuf),
    /// The caller passed `jar_path`, and it is not a file.
    SuppliedPathIsNotAFile(PathBuf),
    /// Discovery searched every root and found no JAR.
    NotFound(Vec<FreeroutingSearchRoot>),
}

fn resolve_freerouting_jar(args: &serde_json::Value) -> FreeroutingJar {
    resolve_jar_from(args, freerouting_search_roots)
}

fn resolve_jar_from(
    args: &serde_json::Value,
    search: impl FnOnce() -> Vec<FreeroutingSearchRoot>,
) -> FreeroutingJar {
    if let Some(path) = args["jar_path"].as_str() {
        let path = PathBuf::from(path);
        return if path.is_file() {
            FreeroutingJar::Found(path)
        } else {
            FreeroutingJar::SuppliedPathIsNotAFile(path)
        };
    }

    let roots = search();
    match best_jar(
        roots
            .iter()
            .filter_map(|root| find_freerouting_jar_below(&root.path, root.depth)),
    ) {
        Some(jar) => FreeroutingJar::Found(jar),
        None => FreeroutingJar::NotFound(roots),
    }
}

fn command_output(output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    [stdout.trim(), stderr.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Budget for `java -version`, which starts the JVM without loading a JAR.
const JAVA_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Budget for `check_freerouting`'s `-help` JAR probe. Booting the full
/// Freerouting fat JAR needs the same startup budget as the MCP server
/// itself, not the short `java -version` budget (#1622).
const FREEROUTING_PROBE_TIMEOUT: std::time::Duration = mcp::STARTUP_TIMEOUT;

async fn run_java_command(
    command: &mut tokio::process::Command,
    timeout: std::time::Duration,
) -> anyhow::Result<std::process::Output> {
    command.kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| {
            anyhow::anyhow!("Java command timed out after {} seconds", timeout.as_secs())
        })??;
    Ok(output)
}

async fn java_version(
    command: &mut tokio::process::Command,
) -> anyhow::Result<std::process::Output> {
    run_java_command(command.arg("-version"), JAVA_VERSION_TIMEOUT).await
}

fn old_java_message(java: &Path, found: u32, required: u32) -> String {
    format!(
        "This Freerouting JAR needs Java {required} or later, but {} is Java {found}. \
         Install a newer JDK, or point JAVA_HOME at one.",
        java.display()
    )
}

/// Build the Freerouting MCP tools (`check_freerouting` and `route_specctra_dsn`).
pub fn tools() -> Vec<copperpour_tool_api::tools::ToolDef> {
    vec![
        copperpour_tool_api::tool!(
            "check_freerouting",
            "Locate a Freerouting installation, including KiCad PCM plugin directories, and verify that its Java runtime is available.",
            json!({
                "type": "object",
                "properties": {
                    "jar_path": { "type": "string", "description": freerouting_jar_path_description() }
                },
                "required": []
            }),
            |args, ctx| async move { check_freerouting(args, ctx).await }
        ),
        copperpour_tool_api::tool!(
            "route_specctra_dsn",
            "Route an existing Specctra DSN through the local Freerouting JAR's native headless MCP server and create a new SES file. Requires a compatible Java runtime. A missing executable or a confirmed older Java release returns plan_blocked before routing. Uses the documented session/job state machine, never sends board data to a cloud service, and never replaces an existing output. Nets that export_specctra_dsn left out of routing (its copperpour_unrouted_* classes) are added to autorouter.ignore_net_classes, before any the caller lists, and named in ignored_net_classes; a DSN that names such classes but does not parse, is not UTF-8 and declares one, or writes one outside its network classes, is refused. A Freerouting older than 2.6.0 still routes ignored classes in its fanout and optimizer, so such a DSN is refused there (plan_blocked) before a job is created. When overall_timeout_seconds is reached (final_state OVERALL_TIMEOUT), open_nets names the nets the SES leaves open, worked out from the DSN and the SES.",
            json!({
                "type": "object",
                "properties": {
                    "dsn_path": { "type": "string", "description": "Existing Specctra .dsn input" },
                    "ses_output_path": { "type": "string", "description": "New .ses output path; existing files are never replaced" },
                    "jar_path": { "type": "string", "description": freerouting_jar_path_description() },
                    "max_passes": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Routing passes (Freerouting's autorouter.max_passes). Unlimited by default: the router stops once every connection is routed or no pass makes progress." },
                    "optimizer_enabled": { "type": "boolean" },
                    "optimizer_max_passes": { "type": "integer", "minimum": 1, "maximum": 100, "description": "At most this many optimizer passes (Freerouting's optimizer.max_passes, default 100). Each pass can take minutes on a dense board." },
                    "optimizer_improvement_threshold": { "type": "number", "minimum": 0, "maximum": 100, "description": "Stop optimizing after a pass that improves the optimizer score by less than this many percent (Freerouting's default 2.5). Lower it to keep optimizing for smaller gains, down to 0.1 (0 is sent as given). Values above 0 and below 0.1 are refused: Freerouting reads them as fractions and multiplies them by 100." },
                    "plane_nets": { "type": "array", "items": { "type": "string" }, "description": "Net names Freerouting treats as power-plane nets (its plane_nets): plane routing mode and cheaper vias to the plane. A (plane ...) declared in the DSN already marks its net the same way." },
                    "plane_as_obstacle": { "type": "boolean", "description": "Whether copper pours block foreign traces (Freerouting's plane_as_obstacle, default false)." },
                    "project_path": { "type": "string", "description": "KiCad .kicad_pro whose design rules apply. By default, the only .kicad_pro next to the DSN, else the only one in its parent folder; with several, none is guessed. Its min_copper_edge_clearance, min_hole_to_hole and min_hole_clearance (mm) are sent as Freerouting's copper_to_edge_clearance_um, hole_to_hole_um and hole_clearance_um, which the DSN does not carry; a rule at 0 is left to Freerouting's default. router_settings and the named arguments win over them. A project that is named or found but cannot be read is refused before routing. A rule the JAR does not apply is listed in project_rules.not_applied, not refused. Its .kicad_dru, named like it, is uploaded unchanged when the JAR lists upload_job_kicad_file; without that tool, a file with a rule a route could break is refused (plan_blocked) and a pad-only one is listed in project_rules.not_applied. A .kicad_dru that does not parse is refused." },
                    "neck_to_min_track_width": { "type": "boolean", "description": "Also send the project's min_track_width as Freerouting's neck_width_um (default false), so a connection that fails at its net class width is retried at the minimum track width. The DSN only carries net class widths. Freerouting narrows the whole connection, on any net, power and mains classes included, and KiCad's DRC does not flag a track narrower than its net class: check power net widths after routing. Sent as if set in router_settings, so refused when Freerouting does not apply it; refused before routing when no project is read or its min_track_width is not above 0. An explicit router_settings.neck_width_um wins. The value sent is reported in project_rules.neck_width_um." },
                    "router_settings": { "type": "object", "additionalProperties": true, "description": "\
                        Any Freerouting router setting, in its JSON shape, passed through as given; the named arguments above are merged on top and win. \
                        Groups: autorouter.{max_passes, max_threads, max_items, ignore_net_classes}, fanout.{enabled, max_passes, ripup_allowed, min_escape_length_mm, max_escape_length_mm, start_via_diameter_mm, end_via_diameter_mm, pin_sorting_order, fallback_to_board_vias}, optimizer.{enabled, max_passes, max_threads, improvement_threshold, enable_preflight_guards, max_consecutive_failures, max_autoroute_passes, trace_ripup_cost_factor}, scoring.{via_costs, plane_via_costs, start_ripup_costs, default_preferred_direction_trace_cost, default_undesired_direction_trace_cost, bend_penalty}, router_scoring.*, optimizer_scoring.*, and top level copper_to_edge_clearance_um, hole_clearance_um, clearance_tolerance_um, neck_width_um, automatic_neckdown, strict_drc, trace_pull_tight_accuracy, allowed_via_types, plane_nets, plane_as_obstacle, max_threads, layers. \
                        A negative number that would be sent is refused before routing starts, and named in the error: no Freerouting setting means anything below zero. \
                        Its optimizer.improvement_threshold is refused above 0 and below 0.1, as optimizer_improvement_threshold is. \
                        A setting Freerouting does not apply (unknown key, typo, value it replaced) is refused before routing starts, and named in the error, arrays compared element by element (layers[0].bend_cost). \
                        settings_checked is false when the settings could not be read back from Freerouting (no get_effective_settings): the routing then runs unchecked." },
                    "job_timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 86400, "description": "Freerouting's own job limit. A job that reaches it ends TIMED_OUT and Freerouting refuses its output: the routing is lost. To bound the optimizer, use optimize_seconds." },
                    "optimize_seconds": { "type": "integer", "minimum": 0, "maximum": 86399, "description": "Once routing is complete and the optimizer has started (optimizer_enabled), let it run this many seconds, then keep the best board found so far and stop the job (final_state OPTIMIZATION_STOPPED). Detection reads Freerouting's log; without it the optimizer runs to its end. overall_timeout_seconds still bounds the whole call (see there); its default leaves 900 s for routing on top of optimize_seconds. At most 86399: overall_timeout_seconds is at most 86400 and must exceed it." },
                    "overall_timeout_seconds": { "type": "integer", "minimum": 10, "maximum": 86400, "description": "Hard limit on the whole call, routing and optimizer together. At every poll while the job runs, the call takes the board Freerouting has last published. A job that ends before the limit is returned as usual; if the limit is reached first, the call returns the last board taken, written to ses_output_path, and the job is killed: success false, final_state OVERALL_TIMEOUT, since the call did not get the job's final output. That board can be older than the router's latest pass: when Freerouting restores an earlier board while routing (every fourth pass from the eighth, or on a strict_drc rejection), the published board stops advancing until that pass loop ends; and when a loop stops incomplete, Freerouting's fallback attempts (on by default; router_settings autorouter.fallback_strategies \"none\" turns them off) start again from the input, so the last board taken can be an early board of an attempt, worse than one taken before. unrouted_connections and last_activity come from Freerouting's log when the board was taken and can differ from it; poll_count is the poll that took it, elapsed_seconds the time at the limit. If no board was held at the limit, the call returns plan_blocked with no SES. Default 900, plus optimize_seconds when that is given, at most 86400. With optimize_seconds, it must exceed optimize_seconds, whether or not the optimizer runs (optimizer_enabled), since the optimizer window opens only once routing is done; a call that breaks this is refused before Java starts." },
                    "limit": { "type": "integer", "minimum": 0, "description": "Most nets listed in open_nets and in its undecided (default 200, 0 for counts only). open_nets is in an OVERALL_TIMEOUT answer: count and nets are the nets whose pads and routing are still in separate parts, for export_specctra_dsn's nets_to_route; undecided lists, each with its reason, the nets the DSN and SES do not settle, such as one joined only through a copper zone, whose fill neither file has. Nets in classes left out of routing, by the export or by ignore_net_classes, are in neither. When the files cannot be compared, count is null and reason says why." }
                },
                "required": ["dsn_path", "ses_output_path"]
            }),
            |args, ctx| async move { route_specctra_dsn(args, ctx).await }
        ),
    ]
}

/// The `check_freerouting` tool.
pub async fn check_freerouting(
    args: &serde_json::Value,
    _ctx: &copperpour_tool_api::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    check_freerouting_with_probe_timeout(args, FREEROUTING_PROBE_TIMEOUT).await
}

async fn check_freerouting_with_probe_timeout(
    args: &serde_json::Value,
    probe_timeout: std::time::Duration,
) -> anyhow::Result<CallToolResult> {
    match resolve_freerouting_jar(args) {
        FreeroutingJar::SuppliedPathIsNotAFile(path) => Ok(CallToolResult::json(&json!({
            "available": false,
            "engine_found": false,
            "native_mcp_available": false,
            "bridge_available": false,
            "checked_path": path,
            "note": format!("jar_path is not a file: {}", path.display())
        }))),
        FreeroutingJar::NotFound(roots) => Ok(CallToolResult::json(&json!({
            "available": false,
            "engine_found": false,
            "native_mcp_available": false,
            "bridge_available": false,
            "searched_locations": roots.iter().map(FreeroutingSearchRoot::evidence).collect::<Vec<_>>(),
            "note": "No Freerouting JAR was found in any searched location. Install Freerouting \
                     (KiCad's Plugin and Content Manager, or \
                     https://github.com/freerouting/freerouting/releases), or pass jar_path."
        }))),
        FreeroutingJar::Found(jar_path) => {
            let java_path = crate::java_runtime::java_executable();
            let mut java_command = tokio::process::Command::new(&java_path);
            let java = match java_version(&mut java_command).await {
                Ok(output) => output,
                Err(error) => {
                    return Ok(CallToolResult::json(&json!({
                        "available": false,
                        "engine_found": true,
                        "native_mcp_available": false,
                        "bridge_available": false,
                        "jar_path": jar_path,
                        "java_path": java_path,
                        "java_available": false,
                        "note": error.to_string()
                    })));
                }
            };
            if !java.status.success() {
                return Ok(CallToolResult::json(&json!({
                    "available": false,
                    "engine_found": true,
                    "native_mcp_available": false,
                    "bridge_available": false,
                    "jar_path": jar_path,
                    "java_path": java_path,
                    "java_available": false,
                    "java_output": command_output(&java),
                    "note": "Freerouting was found, but Java did not start successfully"
                })));
            }

            // An older Java only fails once the JAR is loaded, with
            // UnsupportedClassVersionError: say so before anything else runs.
            let java_release = crate::java_runtime::java_release(&command_output(&java));
            let required_release = crate::java_runtime::required_java_release(&jar_path);
            if let (Some(found), Some(required)) = (java_release, required_release)
                && found < required
            {
                return Ok(CallToolResult::json(&json!({
                    "available": false,
                    "engine_found": true,
                    "native_mcp_available": false,
                    "bridge_available": false,
                    "jar_path": jar_path,
                    "java_path": java_path,
                    "java_available": true,
                    "java_release": found,
                    "required_java_release": required,
                    "note": old_java_message(&java_path, found, required)
                })));
            }

            let mut freerouting_command = tokio::process::Command::new(&java_path);
            freerouting_command.args([
                mcp::JAVA_HEADLESS_ARG,
                "-jar",
                jar_path.to_str().unwrap_or(""),
                // Freerouting has no `--version`: it rejects the argument and
                // exits 1. `-help` exits 0 on every release since 1.9 and
                // logs the version first.
                FREEROUTING_PROBE_ARG,
            ]);
            let freerouting = run_java_command(&mut freerouting_command, probe_timeout).await;
            let (version_checked, version_output) = match freerouting {
                Ok(output) => (output.status.success(), command_output(&output)),
                Err(error) => (false, error.to_string()),
            };
            let freerouting_version = freerouting_version(&version_output);

            let bridge = mcp::probe_local(&jar_path, &java_path).await;
            // Available means the JAR actually ran here, not merely that a JAR
            // and some `java` exist.
            let note = (!version_checked).then(|| {
                format!(
                    "Java started, but the Freerouting JAR did not run with {} (`{}` \
                     failed): see version_output",
                    java_path.display(),
                    FREEROUTING_PROBE_ARG
                )
            });
            let mut body = json!({
                "available": version_checked,
                "engine_found": true,
                "native_mcp_available": bridge.native_mcp_available,
                "bridge_available": bridge.bridge_available,
                "jar_path": jar_path,
                "java_path": java_path,
                "java_available": true,
                "java_release": java_release,
                "required_java_release": required_release,
                "java_output": command_output(&java),
                "version_checked": version_checked,
                "version_output": version_output,
                "freerouting_version": freerouting_version,
                "server_protocol_version": bridge.server_protocol_version,
                "native_mcp_tool_count": bridge.tool_count,
                "native_mcp_diagnostics": bridge.diagnostics,
                "bridge_error": bridge.error
            });
            // The key stays absent when the JAR ran, as before this change.
            if let Some(note) = note {
                body["note"] = json!(note);
            }
            Ok(CallToolResult::json(&body))
        }
    }
}

/// The argument `check_freerouting` runs the JAR with to prove it starts.
const FREEROUTING_PROBE_ARG: &str = "-help";

/// The version Freerouting logs when it starts (`Freerouting v2.6.0
/// (build-date: ...)`), if the output has it.
fn freerouting_version(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let rest = &line[line.find("Freerouting v")? + "Freerouting v".len()..];
        let version: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            .collect();
        version
            .starts_with(|c: char| c.is_ascii_digit())
            .then_some(version)
    })
}

/// The KiCad project whose design rules `route_specctra_dsn` sends, and why
/// it is that one, or why there is none.
#[derive(Debug, PartialEq, Eq)]
enum RouteProject {
    /// `project_path`, as given.
    Given(PathBuf),
    /// The only `.kicad_pro` in the DSN's folder, else in its parent.
    Found(PathBuf),
    /// No `.kicad_pro` in either folder.
    NoneFound,
    /// Several `.kicad_pro` in this folder: none is guessed.
    Several(PathBuf),
}

/// The `.kicad_pro` files directly in `dir`.
fn kicad_projects_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut projects: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file() && extension_is(path, "kicad_pro"))
        .collect();
    projects.sort();
    projects
}

/// Which project's rules apply to `dsn`: `project_path` when given, else the
/// only `.kicad_pro` in the DSN's folder, else the only one in its parent (a
/// `route/` subfolder is common). Several in the first folder that has any:
/// none is guessed, and the parent is not searched.
fn route_project(project_path: Option<PathBuf>, dsn: &Path) -> RouteProject {
    if let Some(project) = project_path {
        return RouteProject::Given(project);
    }
    let folder = match dsn.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    for dir in [Some(folder), folder.parent()].into_iter().flatten() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let mut projects = kicad_projects_in(dir);
        match projects.len() {
            0 => continue,
            1 => return RouteProject::Found(projects.remove(0)),
            _ => return RouteProject::Several(dir.to_path_buf()),
        }
    }
    RouteProject::NoneFound
}

/// What `route_specctra_dsn` read from the KiCad project, reported under
/// `project_rules` in its answer.
#[derive(Debug, Default)]
struct ProjectRules {
    project_path: Option<PathBuf>,
    /// The Freerouting settings read from it, before the caller's own.
    sent: serde_json::Map<String, serde_json::Value>,
    /// Why no project rules were sent, when none were.
    note: Option<String>,
    /// The project's `min_track_width`, in um, read whether or not it is sent.
    min_track_width_um: Option<f64>,
    /// `neck_width_um` sent from `min_track_width`, at the caller's request
    /// (`neck_to_min_track_width`).
    neck_width_um: Option<f64>,
    /// The project's custom rules file, `<project>.kicad_dru`, when it has one.
    custom_rules: Option<mcp::CustomRulesFile>,
}

/// With `neck_to_min_track_width`, the `neck_width_um` to send: the project's
/// `min_track_width`. An explicit `router_settings.neck_width_um` wins, and
/// then nothing is taken from the project. Asked for without a project, or
/// with a project that has no `min_track_width` above 0, the call is refused:
/// routing at the class widths only is what the caller asked to avoid.
fn neck_from_project(
    requested: bool,
    router_settings: Option<&serde_json::Map<String, serde_json::Value>>,
    project: &ProjectRules,
) -> Result<Option<f64>, CallToolResult> {
    if !requested || router_settings.is_some_and(|settings| settings.contains_key("neck_width_um"))
    {
        return Ok(None);
    }
    if let Some(um) = project.min_track_width_um {
        return Ok(Some(um));
    }
    let reason = match &project.project_path {
        Some(path) => format!(
            "neck_to_min_track_width needs a min_track_width above 0, and the KiCad project \
             {} has none",
            path.display()
        ),
        None => format!(
            "neck_to_min_track_width needs the KiCad project's min_track_width: {}",
            project.note.as_deref().unwrap_or("no project read")
        ),
    };
    Err(CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: "neck_to_min_track_width".to_string(),
            reason: reason.clone(),
        },
        format!("{reason}. Nothing was routed."),
    ))
}

/// Read the design rules of `project`. A project that is named or found but
/// cannot be read is refused: routing without its rules is what this call
/// would otherwise do in silence.
fn read_project_rules(project: RouteProject) -> Result<ProjectRules, CallToolResult> {
    let (path, how) = match project {
        RouteProject::Given(path) => (path, "project_path"),
        RouteProject::Found(path) => (path, "found next to the DSN"),
        RouteProject::NoneFound => {
            return Ok(ProjectRules {
                note: Some(
                    "no .kicad_pro next to the DSN or in its parent folder: no project rules \
                     sent; pass project_path to send them"
                        .to_string(),
                ),
                ..ProjectRules::default()
            });
        }
        RouteProject::Several(dir) => {
            return Ok(ProjectRules {
                note: Some(format!(
                    "several .kicad_pro in {}: no project rules sent; pass project_path to \
                     choose one",
                    dir.display()
                )),
                ..ProjectRules::default()
            });
        }
    };
    if !path.is_file() {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&path),
            format!(
                "project_path is not a file: {}. Nothing was routed.",
                path.display()
            ),
        ));
    }
    let refuse = |reason: String| {
        Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "project_path".to_string(),
                reason: reason.clone(),
            },
            format!("{reason}. Nothing was routed."),
        ))
    };
    if !extension_is(&path, "kicad_pro") {
        return refuse(format!(
            "project_path must be a KiCad .kicad_pro file: {}",
            path.display()
        ));
    }
    let parsed = std::fs::read_to_string(&path)
        .map_err(|error| error.to_string())
        .and_then(|content| {
            serde_json::from_str::<serde_json::Value>(&content).map_err(|error| error.to_string())
        });
    match parsed {
        Ok(project) => Ok(ProjectRules {
            sent: mcp::project_route_rules(&project),
            min_track_width_um: mcp::project_min_track_width_um(&project),
            project_path: Some(path),
            ..ProjectRules::default()
        }),
        Err(error) => refuse(format!(
            "cannot read the KiCad project {} ({how}): {error}; pass project_path to name \
             a readable one",
            path.display()
        )),
    }
}

/// The custom rules file KiCad keeps beside `project`, named like it, and
/// why a route could break one of its rules, if one could. KiCad names the
/// file after the board (`PCB_BASE_EDIT_FRAME::GetDesignRulesPath`), and a
/// project's board is named like the project. A file that cannot be read or
/// does not parse against the board's layer names is refused, as
/// `export_specctra_dsn` refuses it.
fn custom_rules_beside(
    project: &Path,
) -> anyhow::Result<Result<Option<mcp::CustomRulesFile>, CallToolResult>> {
    use anyhow::Context as _;
    let path = project.with_extension("kicad_dru");
    if !path.is_file() {
        return Ok(Ok(None));
    }
    let text = match copperpour_tool_api::tools::classify_required_file_read(
        std::fs::read_to_string(&path).map_err(copperpour_sexp::SexpError::Io),
        &path,
        "Custom rules file",
        "Save the custom rules as UTF-8 before routing",
    )
    .with_context(|| format!("read {}", path.display()))?
    {
        Ok(text) => text,
        Err(refusal) => return Ok(Err(refusal)),
    };
    // A layer clause may name a layer by the name the board gives it.
    let board = project.with_extension("kicad_pcb");
    let rules_board = if board.is_file() {
        match copperpour_tool_api::tools::rules_board(&board)? {
            Ok(rules_board) => rules_board,
            Err(refusal) => return Ok(Err(refusal)),
        }
    } else {
        Default::default()
    };
    let checked = copperpour_tool_api::tools::dru_rules::check_rules(&text, &rules_board);
    if let Some(fault) = checked.faults.first() {
        let reason = format!(
            "the custom rules file {} does not parse: {fault}",
            path.display()
        );
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "route_specctra_dsn".to_string(),
                reasons: vec![reason.clone()],
            },
            format!("{reason}. Fix any parse errors first. Nothing was routed."),
        )));
    }
    Ok(Ok(Some(mcp::CustomRulesFile {
        breakable: copperpour_tool_api::tools::dru_rules::router_invariant_rules(&text).err(),
        path,
    })))
}

/// `router_settings` with the `neck_width_um` taken from the project, sent
/// as if the caller had set it: it asked for it, so Freerouting not applying
/// it refuses the run, unlike a project rule.
fn router_settings_with_neck(
    router_settings: Option<serde_json::Map<String, serde_json::Value>>,
    neck_width_um: Option<f64>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let Some(neck) = neck_width_um else {
        return router_settings;
    };
    let mut settings = router_settings.unwrap_or_default();
    settings.insert("neck_width_um".to_string(), json!(neck));
    Some(settings)
}

/// The DSN's classes that hold nets the export left out of routing, or why
/// they cannot be told: a DSN that names the prefix (in any case) but does
/// not parse, one that is not UTF-8 and declares such a class, or one that
/// writes such a class where the scan finds none: commented out, outside
/// `network`, or where Freerouting may read it and the scan does not. A DSN
/// that is not UTF-8 is read with its bad bytes replaced; one that declares no
/// such class goes on as before.
fn unrouted_classes(dsn: &[u8]) -> Result<Vec<String>, String> {
    let (text, utf8_error) = match std::str::from_utf8(dsn) {
        Ok(text) => (std::borrow::Cow::Borrowed(text), None),
        Err(error) => (String::from_utf8_lossy(dsn), Some(error)),
    };
    match crate::specctra::unrouted_classes_in_dsn(&text) {
        Ok(classes) => {
            let mut missed = crate::specctra::unrouted_classes_written_in(&text);
            missed.retain(|name| !classes.contains(name));
            match utf8_error {
                Some(error) if !classes.is_empty() => Err(format!("is not UTF-8: {error}")),
                _ if !missed.is_empty() => Err(format!(
                    "also writes {} where Copperpour cannot tell whether Freerouting reads a \
                     class: outside the network list, or in a comment, a string or a list it does \
                     not know. Remove that text or export the DSN again",
                    missed.into_iter().collect::<Vec<_>>().join(", ")
                )),
                _ => Ok(classes),
            }
        }
        Err(error) if crate::specctra::mentions_unrouted_class(&text) => {
            Err(format!("does not parse: {error:#}"))
        }
        Err(_) => Ok(Vec::new()),
    }
}

/// `router_settings` with `classes` added to `autorouter.ignore_net_classes`,
/// before any the caller listed there. Sent as if the caller had set them, so
/// a Freerouting that does not apply the setting refuses the run rather than
/// routing nets the export left out. A caller's `autorouter` that is not an
/// object, or `ignore_net_classes` that is not an array of names, is
/// refused: the export's classes could not be added to it.
fn router_settings_ignoring(
    router_settings: Option<serde_json::Map<String, serde_json::Value>>,
    classes: &[String],
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, String> {
    if classes.is_empty() {
        return Ok(router_settings);
    }
    let mut settings = router_settings.unwrap_or_default();
    let autorouter = settings
        .entry("autorouter")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("router_settings.autorouter must be an object")?;
    let mut names = match autorouter.get("ignore_net_classes") {
        None => Vec::new(),
        Some(serde_json::Value::Array(names)) => names
            .iter()
            .map(|name| name.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .ok_or("router_settings.autorouter.ignore_net_classes must hold class names")?,
        Some(_) => {
            return Err(
                "router_settings.autorouter.ignore_net_classes must be an array of class names"
                    .to_string(),
            );
        }
    };
    // The DSN's classes go first. Freerouting joins a name that matches no
    // class with the names after it until the joined name matches one (a
    // KiCad composite class, `A,B`), so a caller's name listed before them
    // could take one of them into such a class and leave its nets routed.
    names.retain(|name| !classes.contains(name));
    let names = classes.iter().cloned().chain(names).collect::<Vec<_>>();
    autorouter.insert("ignore_net_classes".to_string(), json!(names));
    Ok(Some(settings))
}

/// Names the classes Freerouting was told to ignore in the response. Its
/// unrouted count is the board's and includes those nets' open connections,
/// which it counts but does not route (#1654), so `success` still means the
/// board is complete; the message says where the count may come from.
fn note_ignored_classes(body: &mut serde_json::Value, ignored_net_classes: &[String]) {
    body["ignored_net_classes"] = json!(ignored_net_classes);
    if ignored_net_classes.is_empty() || body["unrouted_connections"].as_u64().unwrap_or(0) == 0 {
        return;
    }
    if let Some(message) = body["message"].as_str() {
        body["message"] = json!(format!(
            "{message}. The count includes any open connections on the nets left out of \
             routing ({}): Freerouting counts them but does not route them",
            ignored_net_classes.join(", ")
        ));
    }
}

/// Name in `body` the nets the board taken at the overall timeout leaves open,
/// without those in the classes `router_settings` told Freerouting to ignore. The
/// routing is delivered either way, so files that cannot be compared give the reason.
fn note_open_nets(
    body: &mut serde_json::Value,
    dsn: &[u8],
    ses: &Path,
    router_settings: Option<&serde_json::Map<String, serde_json::Value>>,
    limit: usize,
) {
    if body["final_state"] != mcp::OVERALL_TIMEOUT {
        return;
    }
    let ignored = router_settings
        .and_then(|settings| settings.get("autorouter")?["ignore_net_classes"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|class| class.as_str().map(str::to_string))
        .collect::<Vec<_>>();
    let compare = || {
        let dsn = std::str::from_utf8(dsn).context("read the DSN")?;
        let ses = std::fs::read_to_string(ses).context("read the SES")?;
        crate::specctra::open_nets(dsn, &ses, &ignored)
    };
    let found = match compare() {
        Ok(found) => found,
        Err(error) => {
            body["open_nets"] = json!({ "count": null, "reason": format!("{error:#}") });
            return;
        }
    };
    let open = BoundedList::new(&found.open, limit);
    let undecided = BoundedList::new(&found.undecided, limit);
    let reasons = undecided.items.iter();
    let reasons = reasons.map(|(net, reason)| json!({ "net": net, "reason": reason }));
    body["open_nets"] = json!({
        "count": open.count,
        "truncated": open.truncated,
        "nets": open.items,
        "undecided": {
            "count": undecided.count,
            "truncated": undecided.truncated,
            "nets": reasons.collect::<Vec<_>>()
        }
    });
}

/// The `route_specctra_dsn` tool.
pub async fn route_specctra_dsn(
    args: &serde_json::Value,
    _ctx: &copperpour_tool_api::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let dsn = get_path(args, "dsn_path")?;
    // Freerouting does not find these rules in the DSN. The project is found
    // from the DSN's folder, so it is read as soon as the DSN is known: a
    // project that cannot be read is refused before any other check, and
    // before Java starts.
    let project_path = match args.get("project_path") {
        Some(value) if !value.is_null() => Some(get_path(args, "project_path")?),
        _ => None,
    };
    let mut project = match read_project_rules(route_project(project_path, &dsn)) {
        Ok(project) => project,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(path) = &project.project_path {
        project.custom_rules = match custom_rules_beside(path)? {
            Ok(custom_rules) => custom_rules,
            Err(refusal) => return Ok(refusal),
        };
    }
    project.neck_width_um = match neck_from_project(
        args["neck_to_min_track_width"].as_bool().unwrap_or(false),
        args["router_settings"].as_object(),
        &project,
    ) {
        Ok(neck) => neck,
        Err(refusal) => return Ok(refusal),
    };
    let ses_output = get_path(args, "ses_output_path")?;
    let limit = match response_limit(args, 200) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let overall_timeout_seconds = args["overall_timeout_seconds"]
        .as_u64()
        .unwrap_or_else(|| mcp::default_overall_timeout_seconds(args["optimize_seconds"].as_u64()));
    // Refused before the JAR lookup, as the threshold below is: the optimizer window opens only once
    // routing is done, so an overall timeout within it ends the call before the
    // optimizer can run. Only an explicit overall_timeout_seconds can fall within it:
    // optimize_seconds is at most 86399, and the default, at most 86400,
    // exceeds it.
    if let Some(optimize) = args["optimize_seconds"].as_u64()
        && let Some(reason) = mcp::overall_timeout_too_short(overall_timeout_seconds, optimize)
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "overall_timeout_seconds".to_string(),
                reason: reason.clone(),
            },
            format!("{reason}. Nothing was routed."),
        ));
    }
    // The schema bounds the threshold to 0..=100 but cannot express this gap,
    // so it is refused here, before the JAR is even looked up. The threshold
    // checked is the one sent: the named argument wins over router_settings.
    let threshold_sent = match args["optimizer_improvement_threshold"].as_f64() {
        Some(threshold) => Some(("optimizer_improvement_threshold", threshold)),
        None => args["router_settings"]
            .as_object()
            .and_then(mcp::router_settings_threshold)
            .map(|threshold| (mcp::ROUTER_SETTINGS_THRESHOLD, threshold)),
    };
    if let Some((field, threshold)) =
        threshold_sent.filter(|(_, threshold)| mcp::threshold_read_as_fraction(*threshold))
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: mcp::THRESHOLD_READ_AS_FRACTION.to_string(),
            },
            format!(
                "{field} is {threshold}: a value {}. Nothing was routed.",
                mcp::THRESHOLD_READ_AS_FRACTION
            ),
        ));
    }
    let max_passes = args["max_passes"]
        .as_u64()
        .map(u32::try_from)
        .transpose()
        .map_err(|_| anyhow::anyhow!("max_passes is too large"))?;
    let job_timeout_seconds = args["job_timeout_seconds"].as_u64();
    // Nets the export left out of routing sit in classes Freerouting is told
    // to ignore; their pins stay, so their locked copper stays joined (#1654).
    // A path that is not a regular file is not read (a pipe would block),
    // and route_local refuses it, as before.
    let dsn_bytes = match std::fs::metadata(&dsn) {
        Ok(metadata) if metadata.is_file() => match std::fs::read(&dsn) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                let error = anyhow::Error::new(copperpour_sexp::SexpError::Io(error));
                return match copperpour_tool_api::tools::sexp_read_refusal_in_chain(
                    &error,
                    &dsn,
                    "DSN",
                    "Export the DSN again before routing",
                ) {
                    Some(refusal) => Ok(refusal),
                    None => Err(error.context(format!("read DSN {}", dsn.display()))),
                };
            }
        },
        _ => None,
    };
    let ignored_net_classes = match dsn_bytes.as_deref().map(unrouted_classes) {
        None => Vec::new(),
        Some(Ok(classes)) => classes,
        Some(Err(problem)) => {
            let reason = format!(
                "the DSN names {}* classes, which hold nets left out of routing, but {problem}",
                crate::specctra::UNROUTED_CLASS_PREFIX
            );
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "dsn_path".to_string(),
                    reason: reason.clone(),
                },
                format!("{reason}. Nothing was routed."),
            ));
        }
    };
    let router_settings = match router_settings_ignoring(
        router_settings_with_neck(
            args["router_settings"].as_object().cloned(),
            project.neck_width_um,
        ),
        &ignored_net_classes,
    ) {
        Ok(settings) => settings,
        Err(reason) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "router_settings".to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "{reason}: the DSN leaves nets out of routing in {}, which are added to it. \
                     Nothing was routed.",
                    ignored_net_classes.join(", ")
                ),
            ));
        }
    };
    let settings = mcp::RouteSettings {
        max_passes,
        optimizer_enabled: args["optimizer_enabled"].as_bool(),
        job_timeout_seconds,
        optimize_seconds: args["optimize_seconds"].as_u64(),
        optimizer_max_passes: args["optimizer_max_passes"]
            .as_u64()
            .map(u32::try_from)
            .transpose()
            .map_err(|_| anyhow::anyhow!("optimizer_max_passes is too large"))?,
        optimizer_improvement_threshold: args["optimizer_improvement_threshold"].as_f64(),
        plane_nets: args["plane_nets"].as_array().map(|nets| {
            nets.iter()
                .filter_map(|net| net.as_str())
                .map(str::to_string)
                .collect()
        }),
        plane_as_obstacle: args["plane_as_obstacle"].as_bool(),
        router_settings,
        poll_interval: std::time::Duration::from_secs(3),
        overall_timeout: std::time::Duration::from_secs(overall_timeout_seconds),
    };
    // Like the threshold above, refused before the JAR lookup; the values
    // checked are the ones sent, so a named argument that replaces a negative
    // router_settings value clears it.
    let negative = mcp::negative_settings_sent(&settings);
    if let Some((field, _)) = negative.first() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.clone(),
                reason: mcp::NEGATIVE_SETTING.to_string(),
            },
            mcp::negative_settings_message(&negative),
        ));
    }
    let jar = match resolve_freerouting_jar(args) {
        FreeroutingJar::Found(jar) => jar,
        FreeroutingJar::SuppliedPathIsNotAFile(path) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("jar_path is not a file: {}", path.display()),
            ));
        }
        FreeroutingJar::NotFound(roots) => {
            let reason = format!(
                "Freerouting JAR not found in {} searched locations; install Freerouting or \
                 pass jar_path. check_freerouting lists every location searched.",
                roots.len()
            );
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "route_specctra_dsn".to_string(),
                    reasons: vec![reason.clone()],
                },
                reason,
            ));
        }
    };
    match mcp::route_local(
        &jar,
        &dsn,
        &ses_output,
        &settings,
        &project.sent,
        project.custom_rules.as_ref(),
    )
    .await
    {
        Ok(evidence) => {
            let mut body = route_response(&evidence, &project, &jar, &dsn, &ses_output);
            note_ignored_classes(&mut body, &ignored_net_classes);
            let dsn = dsn_bytes.unwrap_or_default();
            let router_settings = settings.router_settings.as_ref();
            note_open_nets(&mut body, &dsn, &ses_output, router_settings, limit);
            Ok(CallToolResult::json(&body))
        }
        Err(error) => routing_failed(error),
    }
}

/// The `route_specctra_dsn` answer for a run that failed.
///
/// Settings Freerouting did not apply are the caller's to fix, so they come
/// back as `invalid_argument` on `router_settings`, found by downcasting. So
/// do refused DSN and SES paths and confirmed Java prerequisite failures.
/// A timeout without a board, the call's or the job's own, is retryable. Unexpected startup and
/// job failures stay reportable.
fn routing_failed(error: anyhow::Error) -> anyhow::Result<CallToolResult> {
    if let Some(timeout) = error.downcast_ref::<mcp::NoBoardAtTimeout>() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "route_specctra_dsn".to_string(),
                reasons: vec![timeout.to_string()],
            },
            format!(
                "{timeout}\nNo SES was delivered. Check the diagnostics and retry with a new \
                 ses_output_path. If the job needs more time, increase job_timeout_seconds (when \
                 set) and overall_timeout_seconds, each up to 86400."
            ),
        ));
    }
    if let Some(refused) = mcp::InputRefused::in_error(&error) {
        return Ok(CallToolResult::error_kind(
            refused.kind.clone(),
            format!("{refused}. Nothing was routed."),
        ));
    }
    if let Some(not_applied) = mcp::SettingsNotApplied::in_error(&error) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "router_settings".to_string(),
                reason: not_applied.0.join("; "),
            },
            format!("router_settings: {not_applied}. Fix them and call again."),
        ));
    }
    Err(anyhow::anyhow!("Freerouting MCP routing failed: {error:#}"))
}

/// The `route_specctra_dsn` answer for a finished job.
///
/// A board with unrouted connections is not a routed board, even though
/// Freerouting ends the job COMPLETED (max_passes reached, or no progress):
/// `success` is false, `message` says how many are left, and the SES is still
/// written, for inspection. An unknown count (log not readable) is not turned
/// into a failure, but `message` says it was not checked: "routed" and "not
/// counted" must not give the same answer. A job cut off at the overall
/// timeout (`OVERALL_TIMEOUT`) is `success: false` whatever the count: the call
/// did not get its final output, and its SES is the last board the call took
/// from Freerouting. The count comes from the job's log when that board was
/// taken, not from the board.
fn route_response(
    evidence: &mcp::RouteEvidence,
    project: &ProjectRules,
    jar: &Path,
    dsn: &Path,
    ses_output: &Path,
) -> serde_json::Value {
    // At the overall timeout the call did not get the job's final output: its
    // board is the last one the call took, whatever the log counted.
    let timed_out = evidence.final_state == mcp::OVERALL_TIMEOUT;
    let fully_routed = !timed_out && evidence.unrouted.is_none_or(|unrouted| unrouted == 0);
    let message = match evidence.unrouted {
        _ if timed_out => Some(format!(
            "The overall timeout was reached before the call had the job's final output; the SES \
             at {} is the last board the call took from Freerouting ({})",
            ses_output.display(),
            match (evidence.unrouted, &evidence.last_activity) {
                (Some(unrouted), _) => format!(
                    "its log counted {unrouted} unrouted when that board was taken, a count \
                     that can differ from the board"
                ),
                (None, Some(activity)) => format!(
                    "its log showed no finished routing pass when that board was taken; its last \
                     activity was \"{activity}\""
                ),
                (None, None) => format!(
                    "the unrouted count could not be read from its log ({})",
                    evidence.freerouting_log.as_deref().unwrap_or("no log")
                ),
            }
        )),
        Some(0) => None,
        Some(unrouted) => Some(format!(
            "Freerouting left {unrouted} connection(s) unrouted; the SES at {} is incomplete",
            ses_output.display()
        )),
        None => Some(format!(
            "the unrouted count could not be read from Freerouting's log ({}); the SES at {} \
             was not checked for completeness",
            evidence.freerouting_log.as_deref().unwrap_or("no log"),
            ses_output.display()
        )),
    };
    json!({
        "success": fully_routed,
        "message": message,
        "unrouted_connections": evidence.unrouted,
        "method": "local_freerouting_native_mcp",
        "engine": {
            "name": "Freerouting",
            "jar_path": jar,
            "execution": "local"
        },
        "native_mcp": {
            "used": true,
            "server_protocol_version": evidence.server_protocol_version
        },
        "bridge": {
            "mode": "dsn_ses_file_round_trip",
            "cloud_used": false
        },
        "artifacts": {
            "dsn_path": dsn,
            "ses_output_path": ses_output,
            "diagnostics_path": evidence.diagnostics_path,
            "diagnostics_error": evidence.diagnostics_error
        },
        "session_id": evidence.session_id,
        "job_id": evidence.job_id,
        "final_state": evidence.final_state,
        "poll_count": evidence.poll_count,
        "elapsed_seconds": evidence.elapsed_seconds,
        "ses_bytes": evidence.ses_bytes,
        "last_activity": evidence.last_activity,
        "settings_checked": evidence.settings_checked,
        // Kept for callers that read it: a setting Freerouting did not apply
        // now fails the call before routing, so a routed board has none.
        "settings_not_applied": [],
        "settings_warnings": evidence.settings_warnings,
        "project_rules": {
            "project_path": project.project_path,
            "sent": project.sent,
            "not_applied": evidence.project_rules_not_applied,
            "note": project.note,
            "neck_width_um": project.neck_width_um,
            "custom_rules_path": project.custom_rules.as_ref().map(|rules| &rules.path)
        }
    })
}

/// A JAR whose main class is built for Java 25 (class-file major 69), as
/// Freerouting 2.5.0's is. Exposed under `test-support` for downstream
/// pending-report deduplication tests.
#[cfg(all(any(test, feature = "test-support"), unix))]
pub fn test_java_25_jar(dir: &Path) -> PathBuf {
    use std::io::Write;
    let jar = dir.join("freerouting-2.5.0.jar");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
    zip.write_all(b"Manifest-Version: 1.0\r\nMain-Class: app.freerouting.Freerouting\r\n")
        .unwrap();
    zip.start_file("app/freerouting/Freerouting.class", options)
        .unwrap();
    zip.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 69])
        .unwrap();
    zip.finish().unwrap();
    jar
}

#[cfg(test)]
mod freerouting_tests {
    use super::*;

    use crate::tools::ServerConfig;

    use std::collections::HashMap;

    /// What `route_local` hands back for a job that ended COMPLETED, with
    /// `unrouted` connections left according to Freerouting's log.
    fn completed_job(unrouted: Option<u64>) -> mcp::RouteEvidence {
        mcp::RouteEvidence {
            session_id: "session".into(),
            job_id: "a3aa32d0".into(),
            final_state: "COMPLETED".into(),
            poll_count: 12,
            elapsed_seconds: 300.0,
            ses_bytes: 4096,
            server_protocol_version: "2025-06-18".into(),
            diagnostics_path: None,
            diagnostics_error: None,
            last_activity: Some("pass 30: 3 unrouted, 218 violations".into()),
            unrouted,
            freerouting_log: Some("/state/freerouting/logs/freerouting.log".into()),
            settings_checked: false,
            project_rules_not_applied: Vec::new(),
            settings_warnings: Vec::new(),
        }
    }

    fn respond(unrouted: Option<u64>) -> serde_json::Value {
        route_response(
            &completed_job(unrouted),
            &ProjectRules::default(),
            Path::new("/opt/freerouting.jar"),
            Path::new("/work/board.dsn"),
            Path::new("/work/board.ses"),
        )
    }

    /// At the overall timeout the call did not get the job's final output, so
    /// its board is not a success even when the log counted nothing unrouted;
    /// the message says so and what the log knows, and never calls a board
    /// incomplete that may be complete.
    #[test]
    fn a_board_taken_for_the_overall_timeout_is_not_a_success() {
        let pass = "pass 30: 3 unrouted, 218 violations";
        for (unrouted, activity) in [
            (Some(3), Some(pass)),
            (Some(0), Some(pass)),
            (None, Some("fanout started, 2307 to fan out")),
            (None, None),
        ] {
            let evidence = mcp::RouteEvidence {
                final_state: mcp::OVERALL_TIMEOUT.into(),
                last_activity: activity.map(str::to_string),
                ..completed_job(unrouted)
            };
            let body = route_response(
                &evidence,
                &ProjectRules::default(),
                Path::new("/opt/freerouting.jar"),
                Path::new("/work/board.dsn"),
                Path::new("/work/board.ses"),
            );
            assert_eq!(body["success"], false, "{body}");
            assert_eq!(body["final_state"], "OVERALL_TIMEOUT", "{body}");
            assert_eq!(body["unrouted_connections"], json!(unrouted), "{body}");
            assert_eq!(body["artifacts"]["ses_output_path"], "/work/board.ses");
            let message = body["message"].as_str().expect("a message says why");
            assert!(message.contains("/work/board.ses"), "{message}");
            assert!(
                message.contains("before the call had the job's final output"),
                "{message}"
            );
            assert!(!message.contains("incomplete"), "{message}");
            let expected = match (unrouted, activity) {
                (Some(count), _) => format!("counted {count} unrouted"),
                (None, Some(activity)) => format!("last activity was \"{activity}\""),
                (None, None) => "could not be read".to_string(),
            };
            assert!(message.contains(&expected), "{message}");
        }
    }

    /// Freerouting ends a job COMPLETED when max_passes runs out or no pass
    /// makes progress, whatever is left unrouted: that is not success.
    #[test]
    fn a_completed_job_with_unrouted_connections_is_not_a_success() {
        let body = respond(Some(3));
        assert_eq!(body["success"], false, "{body}");
        assert_eq!(body["final_state"], "COMPLETED", "{body}");
        assert_eq!(body["unrouted_connections"], 3, "{body}");
        let message = body["message"].as_str().expect("a message says why");
        assert!(message.contains("3 connection(s) unrouted"), "{message}");
        assert!(message.contains("/work/board.ses"), "{message}");
        // The SES is still reported, for inspection.
        assert_eq!(body["artifacts"]["ses_output_path"], "/work/board.ses");
        assert_eq!(body["ses_bytes"], 4096);
    }

    #[test]
    fn a_completed_job_with_every_connection_routed_is_a_success() {
        let body = respond(Some(0));
        assert_eq!(body["success"], true, "{body}");
        assert_eq!(body["unrouted_connections"], 0, "{body}");
        assert!(body["message"].is_null(), "{body}");
    }

    /// Settings Freerouting did not apply fail the call before routing, so a
    /// routed board has none; the key stays for callers that read it.
    /// Whether they were read back at all reaches the caller as is.
    #[test]
    fn a_routed_board_keeps_an_empty_settings_not_applied() {
        let body = respond(Some(0));
        assert_eq!(body["settings_not_applied"], json!([]), "{body}");
        assert_eq!(body["settings_checked"], false, "{body}");
        let mut evidence = completed_job(Some(0));
        evidence.settings_checked = true;
        evidence.settings_warnings = vec![json!("max_threads above the CPU count")];
        let body = route_response(
            &evidence,
            &ProjectRules::default(),
            Path::new("/opt/freerouting.jar"),
            Path::new("/work/board.dsn"),
            Path::new("/work/board.ses"),
        );
        assert_eq!(body["settings_checked"], true, "{body}");
        assert_eq!(body["settings_not_applied"], json!([]), "{body}");
        assert_eq!(
            body["settings_warnings"],
            json!(["max_threads above the CPU count"]),
            "{body}"
        );
    }

    /// A routed board whose stderr could not be saved is still a success,
    /// and the response says why the log is missing.
    #[test]
    fn a_routed_board_reports_why_its_diagnostics_were_not_saved() {
        let reason = "Freerouting diagnostics output already exists: /work/board.freerouting.log";
        let evidence = mcp::RouteEvidence {
            diagnostics_error: Some(reason.into()),
            ..completed_job(Some(0))
        };
        let body = route_response(
            &evidence,
            &ProjectRules::default(),
            Path::new("/opt/freerouting.jar"),
            Path::new("/work/board.dsn"),
            Path::new("/work/board.ses"),
        );
        assert_eq!(body["success"], true, "{body}");
        assert!(body["artifacts"]["diagnostics_path"].is_null(), "{body}");
        assert_eq!(body["artifacts"]["diagnostics_error"], reason, "{body}");
        assert_eq!(body["artifacts"]["ses_output_path"], "/work/board.ses");
    }

    /// A count that could not be read from the log is unknown, not a failure,
    /// and the message says so: "routed" and "not counted" differ.
    #[test]
    fn an_unknown_unrouted_count_leaves_success_true() {
        let body = respond(None);
        assert_eq!(body["success"], true, "{body}");
        assert!(body["unrouted_connections"].is_null(), "{body}");
        let message = body["message"]
            .as_str()
            .expect("a message says it was not counted");
        assert!(message.contains("could not be read"), "{message}");
        assert!(
            message.contains("/state/freerouting/logs/freerouting.log"),
            "{message}"
        );
        assert!(message.contains("/work/board.ses"), "{message}");

        let mut evidence = completed_job(None);
        evidence.freerouting_log = None;
        let body = route_response(
            &evidence,
            &ProjectRules::default(),
            Path::new("/opt/freerouting.jar"),
            Path::new("/work/board.dsn"),
            Path::new("/work/board.ses"),
        );
        let message = body["message"].as_str().expect("a message without a log");
        assert!(message.contains("(no log)"), "{message}");
    }

    use copperpour_tool_api::test_support::test_ctx;

    use copperpour_tool_api::test_support::result_json as response_json;

    #[test]
    fn finds_versioned_jar_inside_pcm_plugin_tree() {
        let temp = tempfile::tempdir().unwrap();
        let plugin = temp.path().join("app_freerouting_kicad-plugin").join("lib");
        std::fs::create_dir_all(&plugin).unwrap();
        let jar = plugin.join("freerouting-2.3.0.jar");
        std::fs::write(&jar, b"fixture").unwrap();

        assert_eq!(find_freerouting_jar_below(temp.path(), 5), Some(jar));
    }

    #[tokio::test]
    async fn explicit_missing_jar_reports_each_readiness_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.jar");
        assert_eq!(
            resolve_freerouting_jar(&json!({ "jar_path": missing })),
            FreeroutingJar::SuppliedPathIsNotAFile(missing.clone())
        );

        let result = check_freerouting(&json!({ "jar_path": missing }), &test_ctx())
            .await
            .unwrap();
        let body = response_json(&result);
        assert_eq!(body["available"], false);
        assert_eq!(body["engine_found"], false);
        assert_eq!(body["native_mcp_available"], false);
        assert_eq!(body["bridge_available"], false);
        // The caller's path is what was checked; discovery never ran, so
        // there is no search to report and no download advice to give.
        assert_eq!(body["checked_path"], json!(missing));
        assert_eq!(
            body["note"],
            json!(format!("jar_path is not a file: {}", missing.display()))
        );
        assert!(body.get("searched_locations").is_none(), "{body}");
    }

    /// A full environment, so every location the search can visit is present.
    fn every_location_environment(root: &Path) -> HashMap<&'static str, std::ffi::OsString> {
        let path = std::env::join_paths([root.join("bin-a"), root.join("bin-b")]).unwrap();
        HashMap::from([
            ("KICAD10_3RD_PARTY", root.join("k10").into_os_string()),
            ("KICAD9_3RD_PARTY", root.join("k9").into_os_string()),
            ("KICAD8_3RD_PARTY", root.join("k8").into_os_string()),
            ("HOME", root.join("home").into_os_string()),
            ("USERPROFILE", root.join("profile").into_os_string()),
            ("PATH", path),
        ])
    }

    fn test_roots(
        env: &HashMap<&str, std::ffi::OsString>,
        cwd: &Path,
        macos: bool,
    ) -> Vec<FreeroutingSearchRoot> {
        freerouting_search_roots_from(
            env.keys().map(|name| name.to_string()),
            |name| env.get(name).cloned(),
            cwd,
            macos,
        )
    }

    #[test]
    fn discovery_compares_versions_across_roots_and_nested_plugin_folders() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let env = HashMap::from([
            ("HOME", home.as_os_str().to_owned()),
            ("USERPROFILE", home.join("profile").into_os_string()),
            (
                if cfg!(windows) {
                    "KiCad12_3rd_Party"
                } else {
                    "KICAD12_3RD_PARTY"
                },
                home.join("k12").into_os_string(),
            ),
            ("KICADX_3RD_PARTY", home.join("wrong").into_os_string()),
            #[cfg(unix)]
            ("KiCad12_3rd_Party", home.join("wrong").into_os_string()),
        ]);
        let install = |relative: &str| {
            let jar = home.join(relative);
            std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
            std::fs::write(&jar, b"fixture").unwrap();
            jar
        };
        let old = install("k12/freerouting-2.2.4.jar");
        install("wrong/freerouting-9.0.jar");
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("wrong"), home.join("k12/link")).unwrap();
        install("Documents/KiCad/backup/3rdparty/plugins/freerouting-8.0.jar");
        install("Documents/KiCad/12.dev/3rdparty/plugins/freerouting-7.0.jar");
        install("Documents/KiCad/dev.0/3rdparty/plugins/freerouting-6.0.jar");
        // Only Documents is a USERPROFILE template, and only on Windows.
        install("profile/.local/share/kicad/10.99/3rdparty/plugins/freerouting-8.0.jar");
        #[cfg(not(windows))]
        install("profile/Documents/KiCad/10.99/3rdparty/plugins/freerouting-7.0.jar");
        let search = || {
            let mut roots = test_roots(&env, home, false);
            roots.retain(|root| root.path.starts_with(home));
            roots
        };
        let found = || resolve_jar_from(&json!({}), search);
        assert_eq!(found(), FreeroutingJar::Found(old.clone()));
        let unknown = install("freerouting.jar");
        assert_eq!(found(), FreeroutingJar::Found(unknown));
        let first = install("Documents/KiCad/9.99/3rdparty/plugins/freerouting-2.3.0.jar");
        assert_eq!(found(), FreeroutingJar::Found(first));
        let nightly = install(".local/share/kicad/10.99/3rdparty/plugins/freerouting-2.4.1.jar");
        assert_eq!(found(), FreeroutingJar::Found(nightly));
        let nested = install("k12/plugins/lib/freerouting-2.5.0.jar");
        assert_eq!(found(), FreeroutingJar::Found(nested));
        let sibling = install("k12/plugins/other/freerouting-2.6.0.jar");
        assert_eq!(found(), FreeroutingJar::Found(sibling));
        assert_eq!(
            resolve_jar_from(&json!({"jar_path": old}), search),
            FreeroutingJar::Found(old)
        );
    }

    #[test]
    fn macos_bundle_competes_with_plugin_installs() {
        let temp = tempfile::tempdir().unwrap();
        let env = HashMap::from([("KICAD8_3RD_PARTY", temp.path().join("k8").into_os_string())]);
        let bundle = Path::new("/Applications/freerouting.app/Contents/app");
        let bundle = temp.path().join(bundle);
        assert!(
            !test_roots(&env, temp.path(), false)
                .iter()
                .any(|r| r.path == bundle)
        );
        let mut roots = test_roots(&env, temp.path(), true);
        roots.retain(|r| {
            r.location == FreeroutingLocation::KicadThirdPartyVariable || r.path == bundle
        });
        let app = temp
            .path()
            .join("Applications/freerouting.app/Contents/app");
        roots.iter_mut().find(|r| r.path == bundle).unwrap().path = app.clone();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir(temp.path().join("k8")).unwrap();
        std::fs::write(temp.path().join("k8/freerouting-2.0.1.jar"), b"fixture").unwrap();
        let jar = app.join("freerouting-executable.jar");
        std::fs::write(&jar, b"fixture").unwrap();
        let found = || resolve_jar_from(&json!({}), || roots.clone());
        assert_eq!(found(), FreeroutingJar::Found(jar.clone()));
        std::fs::write(
            app.join("freerouting.cfg"),
            b"[JavaOptions]\njava-options=-Djpackage.app-version=2.4.1\n",
        )
        .unwrap();
        // A different JAR beside the main one does not inherit the app version.
        std::fs::write(app.join("freerouting-1.9.0-executable.jar"), b"fixture").unwrap();
        std::fs::write(temp.path().join("k8/freerouting-2.3.0.jar"), b"fixture").unwrap();
        assert_eq!(found(), FreeroutingJar::Found(jar));
        let newer = temp.path().join("k8/freerouting-2.5.0.jar");
        std::fs::write(&newer, b"fixture").unwrap();
        assert_eq!(found(), FreeroutingJar::Found(newer));
    }

    /// #787: the `jar_path` description is the documentation of the search.
    /// The search visits locations in the order the description lists them,
    /// visits every location it lists, and the description promises no
    /// configuration setting.
    #[test]
    fn the_search_visits_the_documented_locations_in_the_documented_order() {
        let temp = tempfile::tempdir().unwrap();
        let env = every_location_environment(temp.path());
        let roots = test_roots(&env, &temp.path().join("cwd"), cfg!(target_os = "macos"));

        let visited: Vec<FreeroutingLocation> = roots.iter().map(|root| root.location).collect();
        assert!(
            visited.windows(2).all(|pair| pair[0] <= pair[1]),
            "search order differs from the documented order: {visited:?}"
        );
        let mut distinct = visited.clone();
        distinct.dedup();
        assert_eq!(distinct, FreeroutingLocation::ALL);

        let description = freerouting_jar_path_description();
        let positions: Vec<usize> = FreeroutingLocation::ALL
            .iter()
            .map(|location| {
                description
                    .find(location.description().as_str())
                    .unwrap_or_else(|| panic!("{location:?} is not documented: {description}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{description}"
        );
        assert!(!description.contains("config default"), "{description}");
        assert!(description.contains("There is no configuration setting"));

        // The working-directory root is absolute, so `searched` names the
        // file that was actually checked.
        assert!(roots.contains(&FreeroutingSearchRoot {
            location: FreeroutingLocation::WorkingDirectory,
            path: temp.path().join("cwd").join("freerouting.jar"),
            depth: 0,
        }));
        assert_eq!(
            roots
                .iter()
                .filter(|root| root.location == FreeroutingLocation::PathDirectory)
                .map(|root| root.path.clone())
                .collect::<Vec<_>>(),
            [temp.path().join("bin-a"), temp.path().join("bin-b")]
        );
    }

    /// The tables name concrete places, not only their categories: every
    /// variable, KiCad version, plugin folder, file and directory the search
    /// visits is named in the description, and the search visits each one.
    #[test]
    fn the_description_names_every_concrete_place_the_search_visits() {
        let temp = tempfile::tempdir().unwrap();
        let env = every_location_environment(temp.path());
        let cwd = temp.path().join("cwd");
        let roots = test_roots(&env, &cwd, cfg!(target_os = "macos"));
        let searched = |path: PathBuf| roots.iter().any(|root| root.path == path);
        let description = freerouting_jar_path_description();
        let named = |text: &str| {
            assert!(
                description.contains(text),
                "{text} is not named: {description}"
            )
        };

        named("KICAD<N>_3RD_PARTY");
        for variable in ["KICAD10_3RD_PARTY", "KICAD9_3RD_PARTY", "KICAD8_3RD_PARTY"] {
            assert!(
                searched(PathBuf::from(&env[variable])),
                "{variable}: {roots:?}"
            );
        }
        for version in FREEROUTING_KICAD_VERSIONS {
            named(version);
        }
        for (home, folder, windows_only) in FREEROUTING_PLUGIN_FOLDERS {
            named(&format!("${home}/{folder}"));
            if windows_only && !cfg!(target_os = "windows") {
                continue;
            }
            for version in FREEROUTING_KICAD_VERSIONS {
                let place = folder
                    .replace("<version>", version)
                    .split('/')
                    .fold(PathBuf::from(&env[home]), |p, part| p.join(part));
                assert!(searched(place.clone()), "{place:?}: {roots:?}");
            }
        }
        named(FREEROUTING_WORKING_DIRECTORY_JAR);
        assert!(searched(cwd.join(FREEROUTING_WORKING_DIRECTORY_JAR)));
        for directory in system_directories(cfg!(target_os = "macos")) {
            named(directory);
            assert!(searched(cwd.join(directory)), "{directory}: {roots:?}");
        }
        named(FREEROUTING_PATH_VARIABLE);
        for directory in std::env::split_paths(&env[FREEROUTING_PATH_VARIABLE]) {
            assert!(searched(directory.clone()), "{directory:?}: {roots:?}");
        }
    }

    /// With `HOME` unset, the plugin folders below the account's home are
    /// still searched, as every other per-user path is (#179). Run in a child
    /// process, since `HOME` is process-wide.
    #[cfg(unix)]
    #[test]
    fn an_unset_home_searches_the_account_home() {
        const CHILD: &str = "COPPERPOUR_TEST_FREEROUTING_HOME_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // The test's path below the crate, so the child runs this test
            // wherever the module lives.
            let module = module_path!().split_once("::").expect("crate::module").1;
            let test = format!("{module}::an_unset_home_searches_the_account_home");
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test.as_str(), "--nocapture"])
                .env(CHILD, "1")
                .env_remove("HOME")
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
        let home = crate::app_dirs::home_dir().expect("the account has a home directory");
        let folder = home.join(".local/share/kicad/10.0/3rdparty/plugins");
        assert!(
            freerouting_search_roots()
                .iter()
                .any(|root| root.path == folder),
            "{folder:?} was not searched"
        );
    }

    /// Every searched location is reported as an absolute path. A relative
    /// `KICAD*_3RD_PARTY` or `PATH` entry is taken from the server's working
    /// directory, which is where the search reads it; a relative `HOME` or
    /// `USERPROFILE` is no home directory, so nothing below it is searched
    /// (#179).
    #[test]
    fn every_searched_location_is_absolute() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("cwd");
        let env = HashMap::from([
            ("KICAD10_3RD_PARTY", std::ffi::OsString::from("third-party")),
            ("HOME", std::ffi::OsString::from("home")),
            ("USERPROFILE", std::ffi::OsString::from("profile")),
            (
                "PATH",
                std::env::join_paths([PathBuf::from("bin"), PathBuf::from(".")]).unwrap(),
            ),
        ]);
        let roots = test_roots(&env, &cwd, false);
        for root in &roots {
            assert!(root.path.is_absolute(), "{root:?}");
        }
        assert!(
            roots
                .iter()
                .any(|root| root.path == cwd.join("third-party"))
        );
        assert!(roots.iter().any(|root| root.path == cwd.join("bin")));
        for home in ["home", "profile"] {
            assert!(
                !roots
                    .iter()
                    .any(|root| root.path.starts_with(cwd.join(home))),
                "{home}: {roots:?}"
            );
        }
        let evidence = roots[0].evidence();
        assert_eq!(evidence["location_path"], json!(cwd.join("third-party")));
        assert!(evidence.get("path").is_none(), "{evidence}");
    }

    /// `check_freerouting` with a `jar_path` that is not a file, through the
    /// served `tools/call`: the path checked is named, and no search ran.
    #[tokio::test]
    async fn served_check_freerouting_reports_a_jar_path_that_is_not_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.jar");
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "check_freerouting",
                    "arguments": { "jar_path": missing.display().to_string() }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("result");
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["engine_found"], false, "{body}");
        assert_eq!(body["available"], false, "{body}");
        assert_eq!(body["checked_path"], json!(missing), "{body}");
        assert_eq!(
            body["note"],
            json!(format!("jar_path is not a file: {}", missing.display()))
        );
        assert!(body.get("searched_locations").is_none(), "{body}");
    }

    /// A JAR whose main class is built for Java 25 (class-file major 69), as
    /// Freerouting 2.5.0's is.
    #[cfg(unix)]
    pub(crate) fn java_25_jar(dir: &Path) -> PathBuf {
        super::test_java_25_jar(dir)
    }

    /// Runs `future` to completion on a runtime of its own, so a test can hold
    /// the synchronous `JAVA_ENV_LOCK` without keeping it across an await.
    #[cfg(unix)]
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// Served `check_freerouting` with `JAVA_HOME` pointing at a fake `java`
    /// whose script is `body`. The caller holds `JAVA_ENV_LOCK`.
    #[cfg(unix)]
    async fn served_check_with_fake_java(body: &str) -> serde_json::Value {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let jar = java_25_jar(temp.path());
        let bin = temp.path().join("jdk").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let java = bin.join("java");
        std::fs::write(&java, body).unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();

        let previous = std::env::var_os("JAVA_HOME");
        // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
        unsafe { std::env::set_var("JAVA_HOME", temp.path().join("jdk")) };
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "check_freerouting",
                    "arguments": { "jar_path": jar.display().to_string() }
                }
            }))
            .await
            .expect("tools/call receives a response");
        match previous {
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
            Some(value) => unsafe { std::env::set_var("JAVA_HOME", value) },
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
            None => unsafe { std::env::remove_var("JAVA_HOME") },
        }
        let result = response.result.expect("result");
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["java_path"], json!(java), "{body}");
        body
    }

    /// A Java older than the JAR needs is refused up front, with both
    /// releases named, and `JAVA_HOME` is the `java` that was asked.
    #[cfg(unix)]
    #[test]
    fn served_check_freerouting_refuses_a_java_older_than_the_jar() {
        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let body = block_on(served_check_with_fake_java(
            "#!/bin/sh\n\
             if [ \"$1\" = -version ]; then echo 'openjdk version \"17.0.2\" 2022-01-18' >&2; exit 0; fi\n\
             exit 1\n",
        ));
        assert_eq!(body["available"], false, "{body}");
        assert_eq!(body["engine_found"], true, "{body}");
        assert_eq!(body["java_available"], true, "{body}");
        assert_eq!(body["java_release"], 17, "{body}");
        assert_eq!(body["required_java_release"], 25, "{body}");
        assert!(
            body["note"].as_str().unwrap().contains("needs Java 25"),
            "{body}"
        );
        // Refused before the JAR was run.
        assert!(body.get("version_checked").is_none(), "{body}");
    }

    // NOTE: Pending-report `repeat_count` deduplication for missing/old Java
    // lives in `copperpour-core/src/core_contract_tests.rs` because
    // `PendingReportStore` stays in `copperpour-core`.
    #[cfg(unix)]
    #[test]
    fn served_route_specctra_dsn_refuses_missing_or_old_java_without_capturing_refusals() {
        use copperpour_tool_api::test_support::{RecordingCaptureSink, write_executable_script};

        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let jar = java_25_jar(temp.path());
        let dsn = temp.path().join("board.dsn");
        std::fs::write(
            &dsn,
            include_bytes!("../../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-10.dsn"),
        )
        .unwrap();
        let output_dir = temp.path().join("output");
        let ses = output_dir.join("board.ses");
        let jdk = temp.path().join("jdk");
        let java = jdk.join("bin/java");
        std::fs::create_dir_all(java.parent().unwrap()).unwrap();

        let previous = std::env::var_os("JAVA_HOME");
        // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
        unsafe { std::env::set_var("JAVA_HOME", &jdk) };
        let (crashes, missing, old, output_created, counts, denied) = block_on(async {
            let handler = copperpour_tool_api::mcp::handler::McpHandler::from_tools(
                ServerConfig {
                    eager_toolsets: true,
                    ..Default::default()
                },
                vec![("autorouting", super::tools())],
            )
            .await
            .unwrap();
            let sink = RecordingCaptureSink::install(&handler);
            let route = |ses: &Path| {
                handler.handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "route_specctra_dsn",
                        "arguments": { "dsn_path": dsn, "ses_output_path": ses, "jar_path": jar }
                    }
                }))
            };

            let write_java = |release, status| {
                write_executable_script(
                    &java,
                    format!(
                        "#!/bin/sh\n\
                         for last; do :; done\n\
                         if [ \"$last\" = -version ]; then\n\
                           case \" $* \" in *\" -XX:ErrorFile=\"*) ;; *) exit 99;; esac\n\
                           case \" $* \" in *\" -XX:-CreateCoredumpOnCrash \"*) ;; *) exit 99;; esac\n\
                           echo 'Picked up JAVA_TOOL_OPTIONS: -Dnote=\"version \"21\"\"' >&2\n\
                           echo 'openjdk version \"{release}\"' >&2; exit {status}\n\
                         fi\n\
                         IFS= read -r request\n\
                         echo 'Freerouting failed during startup' >&2; exit 1\n"
                    ),
                );
            };
            write_java(25, 0);
            let compatible = route(&temp.path().join("crash.ses")).await;
            write_java(21, 1);
            let inconclusive = route(&temp.path().join("crash.ses")).await;
            let before = sink.captured().len();
            write_executable_script(&java, "#!/nonexistent-copperpour-test-interpreter\n");
            let missing = route(&ses).await;
            write_java(21, 0);
            let old = route(&ses).await;
            let after_refusals = sink.captured().len();

            write_executable_script(&java, "#!/dev/null\n");
            let probe_error = std::process::Command::new(&java)
                .arg("-version")
                .output()
                .unwrap_err();
            assert_eq!(probe_error.kind(), std::io::ErrorKind::PermissionDenied);
            let denied = route(&temp.path().join("denied.ses")).await;
            (
                [compatible, inconclusive],
                missing,
                old,
                output_dir.exists(),
                (before, after_refusals),
                (denied, probe_error, sink.captured().len()),
            )
        });
        match previous {
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
            Some(value) => unsafe { std::env::set_var("JAVA_HOME", value) },
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test/caller.
            None => unsafe { std::env::remove_var("JAVA_HOME") },
        }

        let error_body = |response: Option<crate::mcp::protocol::JsonRpcResponse>| {
            let result = response.unwrap().result.unwrap();
            assert_eq!(result["isError"], true, "{result}");
            serde_json::from_str::<serde_json::Value>(
                result["content"][0]["text"].as_str().unwrap(),
            )
            .unwrap()
        };
        for response in crashes {
            let crash = error_body(response);
            assert_eq!(crash["error"]["kind"], "handler_error", "{crash}");
            assert!(
                crash["message"]
                    .as_str()
                    .unwrap()
                    .contains("Freerouting failed during startup")
            );
        }
        for (response, reason) in [
            (
                missing,
                format!(
                    "Could not launch Java at {}. Install a JDK, or point JAVA_HOME at one.",
                    java.display()
                ),
            ),
            (
                old,
                format!(
                    "This Freerouting JAR needs Java 25 or later, but {} is Java 21. \
                     Install a newer JDK, or point JAVA_HOME at one.",
                    java.display()
                ),
            ),
        ] {
            let body = error_body(response);
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(body["error"]["operation"], "route_specctra_dsn", "{body}");
            assert_eq!(body["error"]["reasons"], json!([reason]), "{body}");
            assert_eq!(body["message"], format!("{reason} Nothing was routed."));
        }
        assert!(!output_created);
        assert_eq!(counts, (2, 2));
        let (denied, probe_error, total_captured) = denied;
        let denied = error_body(denied);
        assert_eq!(denied["error"]["kind"], "handler_error", "{denied}");
        assert_eq!(
            denied["error"]["reason"],
            format!(
                "Freerouting MCP routing failed: start local Freerouting MCP server: {probe_error}"
            )
        );
        assert_eq!(total_captured, 3);
    }

    /// A recent enough Java whose JAR does not run is not `available`, and
    /// the note says why.
    #[cfg(unix)]
    #[test]
    fn served_check_freerouting_is_unavailable_when_the_jar_does_not_run() {
        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let body = block_on(served_check_with_fake_java(
            "#!/bin/sh\n\
             if [ \"$1\" = -version ]; then echo 'openjdk version \"25.0.1\" 2025-10-21' >&2; exit 0; fi\n\
             echo 'Error: could not start' >&2; exit 1\n",
        ));
        assert_eq!(body["available"], false, "{body}");
        assert_eq!(body["java_available"], true, "{body}");
        assert_eq!(body["java_release"], 25, "{body}");
        assert_eq!(body["required_java_release"], 25, "{body}");
        assert_eq!(body["version_checked"], false, "{body}");
        assert!(
            body["note"].as_str().unwrap().contains("did not run"),
            "{body}"
        );
    }

    /// A recent enough Java that runs the JAR is `available`, and the
    /// response has no `note` key, as before the Java check was added.
    #[cfg(unix)]
    #[test]
    fn served_check_freerouting_is_available_without_a_note_when_the_jar_runs() {
        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let body = block_on(served_check_with_fake_java(
            "#!/bin/sh\n\
             if [ \"$1\" = -version ]; then\n\
               echo 'Picked up JAVA_TOOL_OPTIONS: -Dnote=\"version \"21\"\"' >&2\n\
               echo 'openjdk version \"25.0.1\" 2025-10-21' >&2; exit 0\n\
             fi\n\
             for last; do :; done\n\
             if [ \"$last\" = -help ]; then\n\
               echo '2026-11-28 07:58:17.477 INFO   Freerouting v2.6.0 (build-date: 2026-11-25)'; exit 0\n\
             fi\n\
             echo 'WARN   Unknown command line argument: --version' >&2; exit 1\n",
        ));
        assert_eq!(body["available"], true, "{body}");
        assert_eq!(body["java_release"], 25, "{body}");
        assert_eq!(body["version_checked"], true, "{body}");
        assert_eq!(body["freerouting_version"], "2.6.0", "{body}");
        assert!(body.get("note").is_none(), "{body}");
    }

    /// Served `route_specctra_dsn` against a job still running at the overall
    /// timeout: the failure that used to end the call is an answer, with the
    /// last board taken at the requested path, `success: false` and
    /// `final_state` `OVERALL_TIMEOUT`.
    #[cfg(unix)]
    #[test]
    fn served_route_answers_the_last_board_taken_when_the_overall_timeout_is_reached() {
        use copperpour_tool_api::test_support::write_executable_script;

        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let jar = java_25_jar(temp.path());
        let dsn = temp.path().join("board.dsn");
        // `SIG` is in a class of its own, which the call leaves out of routing.
        let board = include_str!(
            "../../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-10.dsn"
        );
        let quiet = r#"(class quiet SIG (circuit (use_via "Via[0-1]_600:300_um"))
            (rule (width 200) (clearance 200))) (class kicad_default GND"#;
        let board = board.replace("(class kicad_default GND SIG", quiet);
        std::fs::write(&dsn, board).unwrap();
        let ses = temp.path().join("board.ses");
        // Freerouting's session with its front tracks on the back, where no pad is.
        let session = temp.path().join("published.ses");
        let routed = include_str!(
            "../../../../copperpour-core/tests/fixtures/specctra_stock_roundrect.native-kicad-10.freerouting-2.3.0.ses"
        );
        std::fs::write(&session, routed.replace("(path F.Cu", "(path B.Cu")).unwrap();
        let java = temp.path().join("jdk/bin/java");
        std::fs::create_dir_all(java.parent().unwrap()).unwrap();
        let settings_tool = json!({
            "name": "update_job_settings",
            "inputSchema": { "properties": { "path": { "properties": { "jobId": {} } } } }
        });
        // The job never ends; task-local timings shorten the poll interval to
        // 10 ms and the wait to 500 ms while `overall_timeout_seconds` stays 10.
        write_executable_script(
            &java,
            format!(
                "#!/bin/sh\n\
                 for last; do :; done\n\
                 if [ \"$last\" = -version ]; then echo 'openjdk version \"25\"' >&2; exit 0; fi\n\
                 {}\n",
                mcp::tests::running_job_server(1_000_000, 0, "0")
                    .replace(
                        r#"printf '(session board %s)' "$downloaded""#,
                        &format!("cat '{}'", session.display())
                    )
                    .replace(r#""tools":["#, &format!(r#""tools":[{settings_tool},"#))
            ),
        );

        let previous = std::env::var_os("JAVA_HOME");
        // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
        unsafe { std::env::set_var("JAVA_HOME", temp.path().join("jdk")) };
        let response = block_on(mcp::with_test_timings(
            mcp::TestTimings {
                poll_interval: Some(std::time::Duration::from_millis(10)),
                overall_timeout: Some(std::time::Duration::from_millis(500)),
                shutdown_timeout: Some(std::time::Duration::from_millis(400)),
            },
            async {
                let handler = copperpour_tool_api::mcp::handler::McpHandler::from_tools(
                    ServerConfig {
                        eager_toolsets: true,
                        ..Default::default()
                    },
                    vec![("autorouting", super::tools())],
                )
                .await
                .unwrap();
                handler
                    .handle_message(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "route_specctra_dsn",
                            "arguments": {
                                "dsn_path": dsn,
                                "ses_output_path": ses,
                                "jar_path": jar,
                                "overall_timeout_seconds": 10,
                                "limit": 1,
                                "router_settings": { "autorouter": { "ignore_net_classes": ["quiet"] } }
                            }
                        }
                    }))
                    .await
            },
        ));
        match previous {
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
            Some(value) => unsafe { std::env::set_var("JAVA_HOME", value) },
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
            None => unsafe { std::env::remove_var("JAVA_HOME") },
        }

        let result = response.unwrap().result.unwrap();
        assert_ne!(result["isError"], true, "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["success"], false, "{body}");
        assert_eq!(body["final_state"], "OVERALL_TIMEOUT", "{body}");
        assert_eq!(body["artifacts"]["ses_output_path"], json!(ses), "{body}");
        let message = body["message"].as_str().expect("a message says why");
        assert!(
            message.contains("before the call had the job's final output"),
            "{message}"
        );
        assert!(!message.contains("incomplete"), "{message}");
        assert_eq!(
            std::fs::read(&ses).unwrap(),
            std::fs::read(&session).unwrap(),
            "the last board taken is at the requested path"
        );
        let none = json!({ "count": 0, "truncated": false, "nets": [] });
        assert_eq!(
            body["open_nets"],
            json!({ "count": 2, "truncated": true, "nets": ["GND"], "undecided": none }),
            "{body}"
        );
        let scratch = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp.ses"))
            .collect::<Vec<_>>();
        assert!(scratch.is_empty(), "{scratch:?}");
    }

    /// Nets of a class the caller ignores are not listed, nets a zone fill decides
    /// are listed apart, and a session that cannot be compared is not a complete one.
    /// An answer that is not the timeout's says nothing of them.
    #[test]
    fn open_nets_names_what_the_two_files_do_not_settle() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures");
        let dsn = std::fs::read(fixtures.join("specctra_zones.native-kicad-10.dsn")).unwrap();
        let ses = fixtures.join("specctra_zones.native-kicad-10.freerouting-2.3.0.ses");
        let report = |final_state, ses: &Path, settings: serde_json::Value| {
            let mut body = json!({ "final_state": final_state });
            note_open_nets(&mut body, &dsn, ses, settings.as_object(), 1);
            body["open_nets"].take()
        };
        assert!(report("COMPLETED", &ses, json!({})).is_null());

        let body = report("OVERALL_TIMEOUT", &ses, json!({}));
        assert_eq!(body["count"], 0, "{body}");
        let undecided = &body["undecided"];
        assert_eq!(undecided["count"], 2, "{body}");
        assert_eq!(undecided["truncated"], true, "{body}");
        assert_eq!(undecided["nets"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(undecided["nets"][0]["net"], "GND", "{body}");
        let reason = undecided["nets"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("refill the zones"), "{reason}");

        let settings = json!({ "autorouter": { "ignore_net_classes": ["kicad_default"] } });
        let body = report("OVERALL_TIMEOUT", &ses, settings);
        assert_eq!(body["undecided"]["count"], 0, "{body}");

        let body = report("OVERALL_TIMEOUT", &fixtures.join("missing.ses"), json!({}));
        assert!(body["count"].is_null(), "{body}");
        let reason = body["reason"].as_str().unwrap();
        assert!(reason.contains("read the SES"), "{reason}");
        assert!(body.get("nets").is_none(), "{body}");
    }

    #[test]
    fn freerouting_version_is_read_from_the_startup_line() {
        assert_eq!(
            freerouting_version(
                "2026-11-28 07:58:17.477 INFO   Freerouting v2.6.0 (build-date: 2026-11-25)\n\
                 2026-11-28 07:58:17.749 INFO   Hardware: 16 CPU cores"
            )
            .as_deref(),
            Some("2.6.0")
        );
        assert_eq!(
            freerouting_version("INFO   Freerouting v2.7.0-SNAPSHOT (build-date: x)").as_deref(),
            Some("2.7.0-SNAPSHOT")
        );
        assert_eq!(freerouting_version("Error: could not start"), None);
        assert_eq!(freerouting_version("Freerouting vNext"), None);
    }

    /// A directory reached twice is searched, and reported, once, under the
    /// location that reached it first.
    #[test]
    fn a_root_reached_twice_is_searched_once() {
        let temp = tempfile::tempdir().unwrap();
        let shared = temp.path().join("shared").into_os_string();
        let path = std::env::join_paths([
            temp.path().join("bin"),
            temp.path().join("bin"),
            PathBuf::from(&shared),
        ])
        .unwrap();
        let env = HashMap::from([
            ("KICAD10_3RD_PARTY", shared.clone()),
            ("KICAD9_3RD_PARTY", shared.clone()),
            ("PATH", path),
        ]);
        let roots = test_roots(&env, temp.path(), false);

        let mut paths: Vec<&PathBuf> = roots.iter().map(|root| &root.path).collect();
        let total = paths.len();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), total, "{roots:?}");
        assert_eq!(
            roots
                .iter()
                .find(|root| root.path.as_os_str() == shared)
                .map(|root| root.location),
            Some(FreeroutingLocation::KicadThirdPartyVariable)
        );
        assert_eq!(
            roots
                .iter()
                .filter(|root| root.location == FreeroutingLocation::PathDirectory)
                .count(),
            1
        );
    }

    /// Both tools that take `jar_path` describe it the same way, through the
    /// served `tools/list`.
    #[tokio::test]
    async fn served_jar_path_descriptions_state_the_search() {
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .await
            .expect("tools/list receives a response");
        let tools = response.result.expect("result")["tools"].clone();
        for name in ["check_freerouting", "route_specctra_dsn"] {
            let tool = tools
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == name)
                .unwrap_or_else(|| panic!("{name} is not listed"));
            assert_eq!(
                tool["inputSchema"]["properties"]["jar_path"]["description"],
                json!(freerouting_jar_path_description()),
                "{name}"
            );
        }
    }

    /// `route_specctra_dsn` names the missing file instead of telling a caller
    /// who passed `jar_path` to pass `jar_path`.
    #[tokio::test]
    async fn served_route_refuses_a_jar_path_that_is_not_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.jar");
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "route_specctra_dsn",
                    "arguments": {
                        "dsn_path": temp.path().join("board.dsn").display().to_string(),
                        "ses_output_path": temp.path().join("board.ses").display().to_string(),
                        "jar_path": missing.display().to_string()
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("result");
        assert_eq!(result["isError"], json!(true), "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], json!(missing.display().to_string()));
        assert_eq!(
            body["message"],
            json!(format!("jar_path is not a file: {}", missing.display()))
        );
    }

    #[tokio::test]
    async fn served_route_refuses_an_overall_timeout_within_the_optimizer_window() {
        // Explicit: the caller's overall_timeout_seconds is the value named.
        let (temp, body) = served_route(json!({
            "optimize_seconds": 1100,
            "overall_timeout_seconds": 1100
        }))
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "overall_timeout_seconds", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("overall_timeout_seconds (1100) must exceed optimize_seconds (1100)"),
            "{body}"
        );
        assert!(!temp.path().join("board.ses").exists());

        // The same with the optimizer off, as the schema description says:
        // the two arguments contradict each other either way.
        let (temp, body) = served_route(json!({
            "optimizer_enabled": false,
            "optimize_seconds": 1100,
            "overall_timeout_seconds": 1100
        }))
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "overall_timeout_seconds", "{body}");
        assert!(!temp.path().join("board.ses").exists());

        // 86400 never runs: the longest overall timeout, 86400, would have
        // to exceed it. The schema refuses it, by default or not.
        for extra in [
            json!({ "optimize_seconds": 86_400 }),
            json!({ "optimize_seconds": 86_400, "overall_timeout_seconds": 86_400 }),
        ] {
            let (_temp, body) = served_route(extra.clone()).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{extra}: {body}");
            assert_eq!(
                body["error"]["field"], "optimize_seconds",
                "{extra}: {body}"
            );
        }
    }

    #[tokio::test]
    async fn served_route_sizes_the_default_overall_timeout_for_the_optimizer() {
        // A flat 900 s default would be refused here; 900 + 1100 lets the
        // call go on to look up the (missing) JAR. So does an explicit value
        // above optimize_seconds, and 86399, the largest accepted, whose default
        // and longest explicit overall timeout are both 86400.
        for extra in [
            json!({ "optimize_seconds": 1100 }),
            json!({ "optimize_seconds": 1100, "overall_timeout_seconds": 1101 }),
            json!({ "optimize_seconds": 86_399 }),
            json!({ "optimize_seconds": 86_399, "overall_timeout_seconds": 86_400 }),
        ] {
            let (_temp, body) = served_route(extra.clone()).await;
            assert_eq!(body["error"]["kind"], "file_not_found", "{extra}: {body}");
        }
    }

    /// A threshold Freerouting would multiply by 100 is refused as
    /// `invalid_argument` before the JAR is looked up, so no JAR is needed here.
    #[tokio::test]
    async fn served_route_refuses_a_threshold_freerouting_reads_as_a_fraction() {
        for (threshold_args, field) in [
            (
                json!({ "optimizer_improvement_threshold": 0.05 }),
                "optimizer_improvement_threshold",
            ),
            (
                json!({ "router_settings": { "optimizer": { "improvement_threshold": 0.05 } } }),
                mcp::ROUTER_SETTINGS_THRESHOLD,
            ),
        ] {
            let (temp, body) = served_route(threshold_args).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert!(
                body["message"].as_str().unwrap().contains("as a fraction"),
                "{body}"
            );
            assert!(!temp.path().join("route/board.ses").exists());
        }
    }

    #[tokio::test]
    async fn served_route_checks_the_threshold_it_sends() {
        // The named argument wins over router_settings, so only its value is
        // sent and checked: the call goes on to look up the (missing) JAR.
        let (_temp, body) = served_route(json!({
            "optimizer_improvement_threshold": 1.0,
            "router_settings": { "optimizer": { "improvement_threshold": 0.05 } }
        }))
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }

    #[tokio::test]
    async fn served_route_refuses_negative_router_settings_before_the_jar_lookup() {
        // The JAR path does not exist: an invalid_argument rather than
        // file_not_found shows the refusal comes before the JAR is looked up.
        let (temp, body) = served_route(json!({
            "router_settings": {
                "scoring": { "via_costs": -5, "plane_via_costs": 5 },
                "fanout": { "min_escape_length_mm": -0.5 }
            }
        }))
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(
            body["error"]["field"], "router_settings.fanout.min_escape_length_mm",
            "{body}"
        );
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("router_settings.fanout.min_escape_length_mm is -0.5"),
            "{body}"
        );
        assert!(
            message.contains("router_settings.scoring.via_costs is -5"),
            "{body}"
        );
        assert!(!message.contains("plane_via_costs"), "{body}");
        assert!(!temp.path().join("board.ses").exists());
    }

    /// With a DSN that leaves nets out of routing, a caller's
    /// `router_settings` the export's classes cannot be added to is refused
    /// as `invalid_argument` on `router_settings`, before the JAR is looked
    /// up, and nothing is written. So is such a DSN that does not parse, is
    /// not UTF-8, or hides such a class from the scan, on `dsn_path`. A DSN
    /// that is not UTF-8 and names no such class still goes on to the JAR
    /// lookup, as before.
    #[tokio::test]
    async fn served_route_refuses_settings_the_left_out_classes_cannot_join() {
        const LEFT_OUT: &str = "(pcb b\n  (network\n    \
                                (class copperpour_unrouted_0001 GND)\n  )\n)\n";
        for (label, dsn, extra, field, reason) in [
            (
                "autorouter",
                LEFT_OUT.as_bytes(),
                json!({ "router_settings": { "autorouter": 3 } }),
                "router_settings",
                "router_settings.autorouter must be an object",
            ),
            (
                "list",
                LEFT_OUT.as_bytes(),
                json!({ "router_settings": { "autorouter": { "ignore_net_classes": "mine" } } }),
                "router_settings",
                "router_settings.autorouter.ignore_net_classes must be an array of class names",
            ),
            (
                "member",
                LEFT_OUT.as_bytes(),
                json!({ "router_settings": { "autorouter": { "ignore_net_classes": ["mine", 7] } } }),
                "router_settings",
                "must hold class names",
            ),
            (
                "unparsed",
                "(pcb b (network (class copperpour_unrouted_0001 GND)".as_bytes(),
                json!({}),
                "dsn_path",
                "names copperpour_unrouted_* classes, which hold nets left out of routing, but \
                 does not parse",
            ),
            (
                // A Latin-1 "é" (0xE9) in a net name: not UTF-8.
                "latin-1",
                b"(pcb b\n  (network\n    (net caf\xe9 (pins A-1))\n    \
                  (class copperpour_unrouted_0001 caf\xe9)\n  )\n)\n",
                json!({}),
                "dsn_path",
                "names copperpour_unrouted_* classes, which hold nets left out of routing, but \
                 is not UTF-8",
            ),
            (
                // CodeRabbit's case on #1732: Freerouting reads no comment in
                // a list it does not know, so it reads this class in
                // `network`. The scan sees it inside `foo`.
                "unknown list",
                b"(pcb b\n  (network\n    (foo #x )\n    (class copperpour_unrouted_0001 GND)\n    \
                  (bar #y (\n    ))\n  )\n)\n",
                json!({}),
                "dsn_path",
                "also writes copperpour_unrouted_0001 where Copperpour cannot tell",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let route = temp.path().join("route");
            std::fs::create_dir_all(&route).unwrap();
            std::fs::write(route.join("board.dsn"), dsn).unwrap();
            let body = served_route_in(temp.path(), extra).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{label}: {body}");
            assert_eq!(body["error"]["field"], field, "{label}: {body}");
            assert!(
                body["error"]["reason"].as_str().unwrap().contains(reason),
                "{label}: {body}"
            );
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(reason), "{label}: {body}");
            assert!(message.ends_with("Nothing was routed."), "{label}: {body}");
            if field == "router_settings" {
                assert!(
                    message.contains("copperpour_unrouted_0001"),
                    "{label}: {body}"
                );
            }
            assert!(!route.join("board.ses").exists(), "{label}");
            assert_eq!(std::fs::read_dir(&route).unwrap().count(), 1, "{label}");
        }

        let temp = tempfile::tempdir().unwrap();
        let route = temp.path().join("route");
        std::fs::create_dir_all(&route).unwrap();
        std::fs::write(
            route.join("board.dsn"),
            b"(pcb b\n  (network\n    (net caf\xe9 (pins A-1))\n  )\n)\n",
        )
        .unwrap();
        let body = served_route_in(temp.path(), json!({})).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");

        // Nor does one whose only mention of the prefix is a comment.
        std::fs::write(
            route.join("board.dsn"),
            b"(pcb b\n  # caf\xe9: no copperpour_unrouted_ class here\n  (network (net A (pins A-1)))\n)\n",
        )
        .unwrap();
        let body = served_route_in(temp.path(), json!({})).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");

        // A DSN path that is not a regular file is not read: a pipe with no
        // writer does not hold the call. A read would block the runtime
        // thread, so the call runs on its own; past the deadline the pipe is
        // opened for writing, which ends the read, and the test fails.
        #[cfg(unix)]
        {
            let pipe = route.join("board.dsn");
            std::fs::remove_file(&pipe).unwrap();
            let made = std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap();
            assert!(made.success());
            let dir = temp.path().to_path_buf();
            let (sent, received) = std::sync::mpsc::channel();
            let caller = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let _ = sent.send(runtime.block_on(served_route_in(&dir, json!({}))));
            });
            let body = received.recv_timeout(std::time::Duration::from_secs(20));
            if body.is_err() {
                drop(std::fs::OpenOptions::new().write(true).open(&pipe));
            }
            caller.join().unwrap();
            let body = body.expect("the pipe was read: the call blocked on it");
            assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        }
    }

    /// A DSN file the caller may not read is refused by path, and nothing is
    /// written.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_route_reports_a_dsn_it_cannot_read() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let route = temp.path().join("route");
        std::fs::create_dir_all(&route).unwrap();
        let dsn = route.join("board.dsn");
        std::fs::write(&dsn, "(pcb b)\n").unwrap();
        std::fs::set_permissions(&dsn, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&dsn).is_ok() {
            // Root reads any file.
            return;
        }
        let body = served_route_in(temp.path(), json!({})).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(&dsn.display().to_string()), "{body}");
        assert!(message.contains("Check read permissions"), "{body}");
        assert_eq!(std::fs::read_dir(&route).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn served_route_checks_the_negative_values_it_sends() {
        // max_passes replaces autorouter.max_passes, so -1 is never sent and
        // the call goes on to look up the (missing) JAR.
        let (_temp, body) = served_route(json!({
            "max_passes": 3,
            "router_settings": { "autorouter": { "max_passes": -1 } }
        }))
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }

    /// Calls route_specctra_dsn through the MCP handler, with a JAR path that
    /// does not exist, and returns the structured error body.
    async fn served_route(extra: serde_json::Value) -> (tempfile::TempDir, serde_json::Value) {
        let temp = tempfile::tempdir().unwrap();
        let body = served_route_in(temp.path(), extra).await;
        (temp, body)
    }

    /// [`served_route`] with the DSN in `dir/route/`: the project search
    /// stops at `dir`, whatever the system's temporary folder holds.
    async fn served_route_in(dir: &Path, extra: serde_json::Value) -> serde_json::Value {
        let route = dir.join("route");
        std::fs::create_dir_all(&route).unwrap();
        let handler = crate::test_handler(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let mut arguments = json!({
            "dsn_path": route.join("board.dsn").display().to_string(),
            "ses_output_path": route.join("board.ses").display().to_string(),
            "jar_path": dir.join("missing.jar").display().to_string(),
        });
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "route_specctra_dsn", "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("result");
        assert_eq!(result["isError"], json!(true), "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// A `.kicad_pro` whose rules are `rules`, at `path`.
    fn write_project(path: &Path, rules: serde_json::Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            json!({ "board": { "design_settings": { "rules": rules } } }).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn the_project_is_the_only_kicad_pro_next_to_the_dsn_else_in_its_parent() {
        let temp = tempfile::tempdir().unwrap();
        let dsn = temp.path().join("board/route/board.dsn");
        std::fs::create_dir_all(dsn.parent().unwrap()).unwrap();
        let parent = temp.path().join("board/board.kicad_pro");
        write_project(&parent, json!({}));
        // A folder named like a project is not one.
        std::fs::create_dir(temp.path().join("board/route/old.kicad_pro")).unwrap();
        assert_eq!(
            route_project(None, &dsn),
            RouteProject::Found(parent.clone())
        );

        let beside = temp.path().join("board/route/board.kicad_pro");
        write_project(&beside, json!({}));
        assert_eq!(route_project(None, &dsn), RouteProject::Found(beside));

        // Two beside the DSN: none is guessed, and the parent's single one is
        // not taken instead.
        write_project(&temp.path().join("board/route/copy.kicad_pro"), json!({}));
        assert_eq!(
            route_project(None, &dsn),
            RouteProject::Several(temp.path().join("board/route"))
        );

        // project_path wins over the search.
        assert_eq!(
            route_project(Some(parent.clone()), &dsn),
            RouteProject::Given(parent)
        );

        let alone = temp.path().join("alone/route/board.dsn");
        std::fs::create_dir_all(alone.parent().unwrap()).unwrap();
        assert_eq!(route_project(None, &alone), RouteProject::NoneFound);
    }

    #[test]
    fn without_a_single_project_no_rules_are_sent_and_the_answer_says_why() {
        let none = read_project_rules(RouteProject::NoneFound).unwrap();
        assert!(none.sent.is_empty());
        assert_eq!(
            none.note.as_deref(),
            Some(
                "no .kicad_pro next to the DSN or in its parent folder: no project rules sent; \
                 pass project_path to send them"
            )
        );
        let several = read_project_rules(RouteProject::Several(PathBuf::from("/work"))).unwrap();
        assert!(several.sent.is_empty());
        assert_eq!(
            several.note.as_deref(),
            Some(
                "several .kicad_pro in /work: no project rules sent; pass project_path to choose one"
            )
        );
    }

    /// The project's custom rules file is the `.kicad_dru` named like it
    /// beside it: a rule a route can break is named, and a file whose every
    /// rule binds only pads has none. A file that does not parse is refused
    /// as `plan_blocked`, one that is not UTF-8 as `malformed_file`, as
    /// `export_specctra_dsn` refuses them. A layer is known by the project
    /// board's name for it too, and a board that does not parse is refused.
    #[test]
    fn the_custom_rules_file_is_read_beside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("board.kicad_pro");
        let read = || custom_rules_beside(&project).unwrap();
        assert!(read().unwrap().is_none());

        let rules = project.with_extension("kicad_dru");
        std::fs::write(
            &rules,
            "(version 1)\n(rule \"wide\" (constraint clearance (min 0.3mm)))\n",
        )
        .unwrap();
        let found = read().unwrap().expect("the rules file is read");
        assert_eq!(found.path, rules);
        assert_eq!(
            found.breakable.as_deref(),
            Some("rule 'wide' has a 'clearance' constraint, which a route can break")
        );

        std::fs::write(
            &rules,
            "(version 1)\n(rule \"silk\" (condition \"A.Type == 'Pad'\") \
             (constraint silk_clearance (min 0.15mm)))\n",
        )
        .unwrap();
        let found = read().unwrap().expect("the rules file is read");
        assert_eq!(found.breakable, None);

        // A layer clause may name a layer as the project's board names it;
        // the fixture names F.SilkS F.Silkscreen, as KiCad 10 does.
        std::fs::write(
            &rules,
            "(version 1)\n(rule \"silk\" (layer \"F.Silkscreen\") \
             (constraint silk_clearance (min 0.15mm)))\n",
        )
        .unwrap();
        let error = response_json(&read().expect_err("no board names it"))["error"].clone();
        assert_eq!(error["kind"], "plan_blocked", "{error}");
        let board = project.with_extension("kicad_pcb");
        std::fs::write(
            &board,
            include_str!(
                "../../../../copperpour-core/tests/fixtures/board_outline_kicad10.kicad_pcb"
            ),
        )
        .unwrap();
        assert!(read().unwrap().is_some());
        // A net chain constraint parses beside a KiCad 11 board alone.
        std::fs::write(
            &rules,
            "(version 1)\n(rule \"chain\" (constraint net_chain_length (max 50mm)))\n",
        )
        .unwrap();
        let error = response_json(&read().expect_err("a KiCad 10 board"))["error"].clone();
        assert_eq!(error["kind"], "plan_blocked", "{error}");
        std::fs::remove_file(&board).unwrap();
        assert!(read().unwrap().is_some(), "no board says it is too old");
        std::fs::write(
            &board,
            include_str!("../../../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_pcb"),
        )
        .unwrap();
        let found = read().unwrap().expect("the rules file is read");
        assert_eq!(
            found.breakable.as_deref(),
            Some("rule 'chain' has a 'net_chain_length' constraint, which a route can break")
        );
        // KiCad 11's hole_aspect_ratio and microvia_stack_depth parse beside a
        // KiCad 11 board (or with no board) and are refused beside a KiCad 10 one.
        for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
            std::fs::write(
                &rules,
                format!("(version 1)\n(rule \"vias\" (constraint {kind} (max 2)))\n"),
            )
            .unwrap();
            std::fs::write(
                &board,
                include_str!(
                    "../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
                ),
            )
            .unwrap();
            let error = response_json(&read().expect_err("a KiCad 10 board"))["error"].clone();
            assert_eq!(error["kind"], "plan_blocked", "{kind}: {error}");
            std::fs::remove_file(&board).unwrap();
            assert!(read().unwrap().is_some(), "{kind}: no board");
            std::fs::write(
                &board,
                include_str!(
                    "../../../../copperpour-core/tests/fixtures/via_stacks_kicad11.kicad_pcb"
                ),
            )
            .unwrap();
            let found = read().unwrap().expect("the rules file is read");
            assert_eq!(
                found.breakable.as_deref(),
                Some(
                    format!("rule 'vias' has a '{kind}' constraint, which a route can break")
                        .as_str()
                )
            );
        }
        std::fs::write(&board, "(kicad_pcb").unwrap();
        let error = response_json(&read().expect_err("refused"))["error"].clone();
        assert_eq!(error["kind"], "malformed_file", "{error}");
        std::fs::remove_file(&board).unwrap();

        std::fs::write(&rules, "(version 1)\n(rule unterminated").unwrap();
        let error = response_json(&read().expect_err("refused"))["error"].clone();
        assert_eq!(error["kind"], "plan_blocked", "{error}");
        assert_eq!(error["operation"], "route_specctra_dsn", "{error}");
        let reason = error["reasons"][0].as_str().unwrap();
        assert!(
            reason.starts_with(&format!(
                "the custom rules file {} does not parse: ",
                rules.display()
            )),
            "{error}"
        );

        std::fs::write(&rules, [0xff_u8]).unwrap();
        let error = response_json(&read().expect_err("refused"))["error"].clone();
        assert_eq!(error["kind"], "malformed_file", "{error}");
    }

    #[test]
    fn the_answer_reports_the_project_rules_sent_and_not_applied() {
        let mut evidence = completed_job(Some(0));
        evidence.project_rules_not_applied =
            vec!["hole_to_hole_um: not a Freerouting setting".into()];
        let project = ProjectRules {
            project_path: Some(PathBuf::from("/work/board.kicad_pro")),
            sent: json!({ "copper_to_edge_clearance_um": 500.0, "hole_to_hole_um": 250.0 })
                .as_object()
                .unwrap()
                .clone(),
            min_track_width_um: Some(150.0),
            neck_width_um: Some(150.0),
            custom_rules: Some(mcp::CustomRulesFile {
                path: PathBuf::from("/work/board.kicad_dru"),
                breakable: None,
            }),
            ..ProjectRules::default()
        };
        let body = route_response(
            &evidence,
            &project,
            Path::new("/opt/freerouting.jar"),
            Path::new("/work/board.dsn"),
            Path::new("/work/board.ses"),
        );
        assert_eq!(
            body["project_rules"],
            json!({
                "project_path": "/work/board.kicad_pro",
                "sent": { "copper_to_edge_clearance_um": 500.0, "hole_to_hole_um": 250.0 },
                "not_applied": ["hole_to_hole_um: not a Freerouting setting"],
                "note": null,
                "neck_width_um": 150.0,
                "custom_rules_path": "/work/board.kicad_dru"
            })
        );
        // A rule the JAR skipped does not fail a routed board.
        assert_eq!(body["success"], true, "{body}");
    }

    #[tokio::test]
    async fn served_route_refuses_a_project_path_that_is_not_a_file_before_the_jar_lookup() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("gone.kicad_pro");
        let body = served_route_in(
            temp.path(),
            json!({ "project_path": missing.display().to_string() }),
        )
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(
            body["error"]["path"],
            json!(missing.display().to_string()),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with("project_path is not a file"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn served_route_refuses_a_project_path_that_is_not_a_kicad_project() {
        let temp = tempfile::tempdir().unwrap();
        let board = temp.path().join("board.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb)").unwrap();
        let body = served_route_in(
            temp.path(),
            json!({ "project_path": board.display().to_string() }),
        )
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "project_path", "{body}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .starts_with("project_path must be a KiCad .kicad_pro file"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn served_route_refuses_a_found_project_it_cannot_read() {
        // Found next to the DSN, not named: routing without its rules would
        // be the silent fallback this refuses. The missing JAR is not reached.
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("route")).unwrap();
        std::fs::write(temp.path().join("route/board.kicad_pro"), "{ not json").unwrap();
        let body = served_route_in(temp.path(), json!({})).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "project_path", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.contains("(found next to the DSN)"), "{body}");
        assert!(
            reason.ends_with("; pass project_path to name a readable one"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn served_route_goes_on_to_the_jar_with_a_readable_project() {
        // A readable project, named or found, lets the call reach the
        // (missing) JAR.
        let temp = tempfile::tempdir().unwrap();
        write_project(
            &temp.path().join("board.kicad_pro"),
            json!({ "min_copper_edge_clearance": 0.5 }),
        );
        let body = served_route_in(temp.path(), json!({})).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        let project = temp.path().join("board.kicad_pro").display().to_string();
        let body = served_route_in(temp.path(), json!({ "project_path": project })).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }

    /// A project read from `path`, with `min_track_width_um`.
    fn project_read(min_track_width_um: Option<f64>) -> ProjectRules {
        ProjectRules {
            project_path: Some(PathBuf::from("/work/board.kicad_pro")),
            min_track_width_um,
            ..ProjectRules::default()
        }
    }

    #[test]
    fn the_neck_width_comes_from_the_project_only_when_asked_for() {
        let project = project_read(Some(150.0));
        assert_eq!(neck_from_project(false, None, &project).ok(), Some(None));
        assert_eq!(
            neck_from_project(true, None, &project).ok(),
            Some(Some(150.0))
        );
        // Other router_settings do not stop it; an explicit neck_width_um
        // wins, even with no project to read it from.
        let other = json!({ "hole_clearance_um": 200 });
        assert_eq!(
            neck_from_project(true, other.as_object(), &project).ok(),
            Some(Some(150.0))
        );
        let explicit = json!({ "neck_width_um": 120 });
        assert_eq!(
            neck_from_project(true, explicit.as_object(), &ProjectRules::default()).ok(),
            Some(None)
        );
    }

    /// The `error` of a refused call; an accepted one fails the assertion.
    fn refusal_error(result: Result<Option<f64>, CallToolResult>) -> serde_json::Value {
        assert!(result.is_err(), "not refused: {:?}", result.ok());
        response_json(&result.unwrap_err())["error"].clone()
    }

    #[test]
    fn a_neck_width_asked_for_without_a_min_track_width_is_refused() {
        let error = refusal_error(neck_from_project(true, None, &project_read(None)));
        assert_eq!(error["kind"], "invalid_argument", "{error}");
        assert_eq!(error["field"], "neck_to_min_track_width", "{error}");
        assert_eq!(
            error["reason"],
            "neck_to_min_track_width needs a min_track_width above 0, and the KiCad project \
             /work/board.kicad_pro has none"
        );
        // No project read: the reason says why there is none.
        let none = read_project_rules(RouteProject::NoneFound).unwrap();
        let error = refusal_error(neck_from_project(true, None, &none));
        assert_eq!(error["field"], "neck_to_min_track_width", "{error}");
        assert_eq!(
            error["reason"],
            format!(
                "neck_to_min_track_width needs the KiCad project's min_track_width: {}",
                none.note.unwrap()
            )
        );
    }

    #[test]
    fn the_neck_width_goes_out_with_what_the_caller_asked_for() {
        assert_eq!(router_settings_with_neck(None, None), None);
        assert_eq!(
            router_settings_with_neck(None, Some(150.0)).map(serde_json::Value::Object),
            Some(json!({ "neck_width_um": 150.0 }))
        );
        let asked = json!({ "hole_clearance_um": 200 }).as_object().cloned();
        assert_eq!(
            router_settings_with_neck(asked, Some(150.0)).map(serde_json::Value::Object),
            Some(json!({ "hole_clearance_um": 200, "neck_width_um": 150.0 }))
        );
    }

    #[test]
    fn a_project_read_keeps_its_min_track_width() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("board.kicad_pro");
        write_project(&path, json!({ "min_track_width": 0.15 }));
        let project = read_project_rules(RouteProject::Given(path)).unwrap();
        assert_eq!(project.min_track_width_um, Some(150.0));
        // Read, not sent: only neck_to_min_track_width sends it.
        assert!(project.sent.is_empty(), "{:?}", project.sent);
        assert_eq!(project.neck_width_um, None);
    }

    #[tokio::test]
    async fn served_route_refuses_a_neck_width_it_cannot_send_before_the_jar_lookup() {
        let temp = tempfile::tempdir().unwrap();
        write_project(
            &temp.path().join("board.kicad_pro"),
            json!({ "min_copper_edge_clearance": 0.5 }),
        );
        let body = served_route_in(temp.path(), json!({ "neck_to_min_track_width": true })).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "neck_to_min_track_width", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .ends_with(". Nothing was routed.")
        );

        // With a min_track_width, or an explicit neck_width_um, the call
        // reaches the (missing) JAR.
        write_project(
            &temp.path().join("board.kicad_pro"),
            json!({ "min_track_width": 0.15 }),
        );
        let body = served_route_in(temp.path(), json!({ "neck_to_min_track_width": true })).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        let alone = tempfile::tempdir().unwrap();
        let body = served_route_in(
            alone.path(),
            json!({
                "neck_to_min_track_width": true,
                "router_settings": { "neck_width_um": 120 }
            }),
        )
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }

    #[test]
    fn picks_the_highest_version_among_jars_in_one_directory() {
        let temp = tempfile::tempdir().unwrap();
        for name in [
            "freerouting-2.5.0.jar",
            "freerouting-2.10.0-SNAPSHOT.jar",
            "freerouting-2.6.0.jar",
            "freerouting-2.10.0.jar",
            "freerouting-executable.jar",
        ] {
            std::fs::write(temp.path().join(name), b"fixture").unwrap();
        }
        assert_eq!(
            find_freerouting_jar_below(temp.path(), 5),
            Some(temp.path().join("freerouting-2.10.0.jar"))
        );

        std::fs::remove_file(temp.path().join("freerouting-2.10.0.jar")).unwrap();
        assert_eq!(
            find_freerouting_jar_below(temp.path(), 5),
            Some(temp.path().join("freerouting-2.10.0-SNAPSHOT.jar"))
        );
    }

    #[test]
    fn prefers_an_mcp_version_and_breaks_ties_by_name() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["freerouting.jar", "freerouting-2.5.0.jar"] {
            std::fs::write(temp.path().join(name), b"fixture").unwrap();
        }
        assert_eq!(
            find_freerouting_jar_below(temp.path(), 5),
            Some(temp.path().join("freerouting-2.5.0.jar"))
        );

        let unversioned = tempfile::tempdir().unwrap();
        for name in ["freerouting-b.jar", "freerouting-a.jar"] {
            std::fs::write(unversioned.path().join(name), b"fixture").unwrap();
        }
        assert_eq!(
            find_freerouting_jar_below(unversioned.path(), 5),
            Some(unversioned.path().join("freerouting-a.jar"))
        );
    }

    #[test]
    fn ignores_unrelated_jars() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("other.jar"), b"fixture").unwrap();
        assert_eq!(find_freerouting_jar_below(temp.path(), 5), None);
    }

    #[tokio::test]
    #[ignore = "requires Java and FREEROUTING_JAR"]
    async fn installed_engine_reports_each_observed_readiness_boundary() {
        let jar = PathBuf::from(std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR"));
        let result = check_freerouting(&json!({ "jar_path": jar }), &test_ctx())
            .await
            .unwrap();
        let body = response_json(&result);
        assert_eq!(body["available"], true, "{body}");
        assert_eq!(body["engine_found"], true, "{body}");
        assert_eq!(body["native_mcp_available"], true, "{body}");
        assert_eq!(body["bridge_available"], true, "{body}");
        assert!(
            body["native_mcp_tool_count"].as_u64().unwrap() >= 6,
            "{body}"
        );
        assert!(body["server_protocol_version"].as_str().is_some(), "{body}");
    }

    #[test]
    fn freerouting_probe_timeout_matches_startup_budget() {
        // Externally promised budgets (#1622): 10s for bare `java -version`,
        // 30s for booting the Freerouting JAR with `-help` (matching MCP startup).
        assert_eq!(JAVA_VERSION_TIMEOUT, std::time::Duration::from_secs(10));
        assert_eq!(
            FREEROUTING_PROBE_TIMEOUT,
            std::time::Duration::from_secs(30)
        );
    }

    #[cfg(unix)]
    #[test]
    fn check_freerouting_honors_the_jar_probe_timeout() {
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::java_runtime::JAVA_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let jar = java_25_jar(temp.path());
        let bin = temp.path().join("jdk").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let java = bin.join("java");
        std::fs::write(
            &java,
            "#!/bin/sh\n\
             if [ \"$1\" = -version ]; then echo 'openjdk version \"25.0.1\" 2025-10-21' >&2; exit 0; fi\n\
             for last; do :; done\n\
             if [ \"$last\" = -help ]; then\n\
               sleep 0.5\n\
               echo '2026-11-28 07:58:17.477 INFO   Freerouting v2.6.0 (build-date: 2026-11-25)'; exit 0\n\
             fi\n\
             exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();

        let previous = std::env::var_os("JAVA_HOME");
        // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
        unsafe { std::env::set_var("JAVA_HOME", temp.path().join("jdk")) };
        let args = json!({ "jar_path": jar });
        let timed_out = block_on(check_freerouting_with_probe_timeout(
            &args,
            std::time::Duration::from_millis(150),
        ));
        let succeeded = block_on(check_freerouting_with_probe_timeout(
            &args,
            std::time::Duration::from_secs(5),
        ));
        match previous {
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
            Some(value) => unsafe { std::env::set_var("JAVA_HOME", value) },
            // SAFETY: serialized by `JAVA_ENV_LOCK` held by this test.
            None => unsafe { std::env::remove_var("JAVA_HOME") },
        }

        let timed_out_body = response_json(&timed_out.unwrap());
        assert_eq!(timed_out_body["available"], false, "{timed_out_body}");
        assert_eq!(timed_out_body["java_available"], true, "{timed_out_body}");
        assert_eq!(timed_out_body["version_checked"], false, "{timed_out_body}");
        // 150 ms truncates to 0 s via `Duration::as_secs()`.
        assert_eq!(
            timed_out_body["version_output"], "Java command timed out after 0 seconds",
            "{timed_out_body}"
        );
        let note = timed_out_body["note"].as_str().unwrap();
        assert!(note.contains("-help"), "{timed_out_body}");
        assert!(note.contains("did not run"), "{timed_out_body}");

        let succeeded_body = response_json(&succeeded.unwrap());
        assert_eq!(succeeded_body["available"], true, "{succeeded_body}");
        assert_eq!(succeeded_body["version_checked"], true, "{succeeded_body}");
        assert_eq!(
            succeeded_body["freerouting_version"], "2.6.0",
            "{succeeded_body}"
        );
        assert!(succeeded_body.get("note").is_none(), "{succeeded_body}");
    }

    /// The two-resistor board KiCad saved with one locked GND track and one
    /// locked GND via (`specctra_two_resistors_locked.README.md`).
    const LOCKED_BOARD: &str = include_str!(
        "../../../../copperpour-core/tests/fixtures/specctra_two_resistors_locked.kicad_pcb"
    );

    /// KiCad's default net class, which both of the board's nets use.
    fn locked_board_rules() -> copperpour_ipc::IpcEffectiveRoutingRules {
        ["GND", "VCC"]
            .into_iter()
            .map(|net| {
                (
                    net.to_string(),
                    copperpour_ipc::IpcRoutingRules {
                        class_name: "Default".to_string(),
                        constituents: vec!["Default".to_string()],
                        track_width_mm: Some(0.25),
                        clearance_mm: Some(0.2),
                        via_diameter_mm: Some(0.6),
                        via_drill_mm: Some(0.3),
                    },
                )
            })
            .collect()
    }

    /// Routes the locked board's Rust DSN, with the nets in `except` left out,
    /// through `route_specctra_dsn` on the real JAR. Returns the response
    /// body, the session, the manifest and the board's path, in a folder that
    /// lasts as long as the returned `TempDir`.
    async fn route_locked_board(
        except: &[&str],
    ) -> (
        tempfile::TempDir,
        serde_json::Value,
        Option<String>,
        String,
        PathBuf,
    ) {
        let jar = std::env::var_os("FREEROUTING_JAR").expect("set FREEROUTING_JAR");
        let temp = tempfile::tempdir().unwrap();
        let board = temp.path().join("specctra_two_resistors_locked.kicad_pcb");
        let dsn = temp.path().join("board.dsn");
        let ses = temp.path().join("board.ses");
        std::fs::write(&board, LOCKED_BOARD).unwrap();
        let mut snapshot =
            crate::specctra::prepare_export(&board, LOCKED_BOARD, &locked_board_rules()).unwrap();
        if !except.is_empty() {
            let except = except.iter().map(|net| net.to_string()).collect();
            snapshot.select_routed_nets(None, Some(&except)).unwrap();
        }
        let export = snapshot.export_rust().unwrap();
        std::fs::write(&dsn, &export.dsn).unwrap();
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1654,
                "method": "tools/call",
                "params": {
                    "name": "route_specctra_dsn",
                    "arguments": {
                        "dsn_path": dsn,
                        "ses_output_path": ses,
                        "jar_path": jar.to_string_lossy(),
                        "max_passes": 2,
                        "optimizer_enabled": false
                    }
                }
            }))
            .await
            .unwrap();
        assert!(response.error.is_none(), "{response:?}");
        let result = response.result.unwrap();
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        // None when no SES was written: not the same as an empty one.
        let ses = std::fs::read_to_string(&ses).ok();
        (temp, body, ses, export.manifest, board)
    }

    /// A left-out class written where the scan finds none is refused, naming
    /// it: Freerouting may still read it.
    #[test]
    fn a_written_class_the_scan_does_not_find_is_refused() {
        for (label, dsn, missed) in [
            (
                "outside network",
                "(pcb b (structure (class copperpour_unrouted_0007 x)) (network))\n",
                "copperpour_unrouted_0007",
            ),
            (
                "in a string",
                "(pcb b (network (net \"(class copperpour_unrouted_9998\" (pins A-1))))\n",
                "copperpour_unrouted_9998",
            ),
            (
                "commented out",
                "(pcb b (network\n# (CLASS \"Copperpour_Unrouted_0002\" A)\n))\n",
                "Copperpour_Unrouted_0002",
            ),
            (
                "unknown list, beside one found",
                "(pcb b (network (class copperpour_unrouted_0001 A)\n(foo # )\n\
                 (class\tcopperpour_unrouted_0003 B)\n(foo # (\n)\n)))\n",
                "copperpour_unrouted_0003",
            ),
        ] {
            let error = unrouted_classes(dsn.as_bytes()).expect_err(label);
            assert!(
                error.starts_with(&format!("also writes {missed} where")),
                "{label}: {error}"
            );
        }
        // A comment repeating a class the scan finds hides nothing.
        assert_eq!(
            unrouted_classes(
                b"(pcb b (network\n# (class copperpour_unrouted_0001 A)\n(class copperpour_unrouted_0001 A)))\n"
            )
            .unwrap(),
            ["copperpour_unrouted_0001"]
        );
        // The prefix without a `class` keyword before it declares nothing.
        assert_eq!(
            unrouted_classes(
                b"(pcb b (network (net copperpour_unrouted_0001) (class A (clearance_class copperpour_unrouted_0002))))\n"
            )
            .unwrap(),
            Vec::<String>::new()
        );
    }

    /// KiCad's own export keeps the user's net class names, so a class that
    /// only starts like an unrouted one is routed (#1939). KiCad writes
    /// `A,Default` for a class `A` that takes values from Default.
    #[test]
    fn a_kicad_net_class_with_the_unrouted_prefix_is_routed() {
        let native = include_str!(
            "../../../../copperpour-core/tests/fixtures/specctra_identical_classes.native-kicad-10.dsn"
        );
        for class in [
            "copperpour_unrouted_signals",
            "copperpour_unrouted_signals,Default",
            "copperpour_unrouted_0001,Default",
            "copperpour_unrouted_1",
        ] {
            let dsn = native.replace("(class PWR_LOGIC VCC", &format!("(class {class} VCC"));
            assert_ne!(dsn, native);
            assert_eq!(
                unrouted_classes(dsn.as_bytes()).unwrap(),
                Vec::<String>::new(),
                "{class}"
            );
        }
    }

    /// KiCad names the net of a root-sheet label `*GND` `/*GND`, and the
    /// export writes it unquoted.
    #[test]
    fn a_left_out_net_named_like_a_comment_is_found_in_the_export() {
        let text = LOCKED_BOARD.replace("\"GND\"", "\"/*GND\"");
        let mut rules = locked_board_rules();
        let gnd = rules.remove("GND").unwrap();
        rules.insert("/*GND".to_string(), gnd);
        let board = std::path::Path::new("board.kicad_pcb");
        let mut snapshot = crate::specctra::prepare_export(board, &text, &rules).unwrap();
        let except = ["/*GND".to_string()].into_iter().collect();
        snapshot.select_routed_nets(None, Some(&except)).unwrap();
        let dsn = snapshot.export_rust().unwrap().dsn;
        assert!(
            dsn.contains("(class copperpour_unrouted_0001 /*GND"),
            "{dsn}"
        );
        assert_eq!(
            unrouted_classes(dsn.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"],
            "{dsn}"
        );
    }

    /// The unrouted classes are read from the export's own DSN, and only
    /// those: not `copperpour_class_*`, not lists with other heads (a net
    /// named with the prefix), not a class outside `network`, and not text in
    /// a quoted name. A KiCad-native DSN's quote parser line does not hide
    /// them, nor keywords and prefix in another case, nor `#` and `/* */`
    /// comments, parentheses in them included: they are skipped as
    /// Freerouting skips them, while a `#` in a quoted name or in a name after
    /// `net` stays. A DSN that does not parse
    /// is refused only when it names an unrouted class; one that is not UTF-8
    /// only when it declares one.
    #[test]
    fn the_exports_unrouted_classes_are_found_in_its_dsn() {
        let board = std::path::Path::new("board.kicad_pcb");
        let mut snapshot =
            crate::specctra::prepare_export(board, LOCKED_BOARD, &locked_board_rules()).unwrap();
        let plain = snapshot.export_rust().unwrap().dsn;
        assert!(
            unrouted_classes(plain.as_bytes()).unwrap().is_empty(),
            "{plain}"
        );
        let except = ["GND".to_string()].into_iter().collect();
        snapshot.select_routed_nets(None, Some(&except)).unwrap();
        let dsn = snapshot.export_rust().unwrap().dsn;
        assert_eq!(
            unrouted_classes(dsn.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"],
            "{dsn}"
        );
        for (label, edited) in [
            ("NETWORK", dsn.replace("(network", "(NETWORK")),
            (
                "CLASS",
                dsn.replace("(class copperpour_unrouted", "(CLASS copperpour_unrouted"),
            ),
            (
                "comment before",
                dsn.replacen("(network", "# (network)\n  (network", 1),
            ),
            ("trailing comment", format!("{dsn}# end\n")),
            // Balanced parentheses in comments around the class: without
            // the comments skipped, the class would sit outside `network`.
            (
                "comment parentheses",
                dsn.replacen("(network", "(network\n# x )", 1).replacen(
                    "    (class copperpour_unrouted_0001",
                    "# (\n    (class copperpour_unrouted_0001",
                    1,
                ),
            ),
            (
                "block comment parentheses",
                dsn.replacen("(network", "(network\n/* x ) */", 1).replacen(
                    "    (class copperpour_unrouted_0001",
                    "/* ( */\n    (class copperpour_unrouted_0001",
                    1,
                ),
            ),
        ] {
            assert_eq!(
                unrouted_classes(edited.as_bytes()).unwrap(),
                ["copperpour_unrouted_0001"],
                "{label}: {edited}"
            );
        }

        let written = "(pcb b\n  (parser (string_quote \")\n    (space_in_quoted_tokens on))\n  \
                       (structure (rule (width 1)))\n  \
                       (placement (component \"copperpour_unrouted_9999 demo\"))\n  \
                       (network\n    \
                       (net \"(classes copperpour_unrouted_9998\" (pins A-1))\n    \
                       (net copperpour_unrouted_0099 (pins A-1))\n    \
                       (Class COPPERPOUR_UNROUTED_0003 Y)\n    \
                       (class \"copperpour_unrouted_0002\" +3V3)\n    \
                       (class\tcopperpour_unrouted_0001)\n    \
                       (class copperpour_unrouted_0001 GND)\n    \
                       (class copperpour_class_0001 VCC)\n    \
                       (class_class (classes copperpour_unrouted_0009 x))\n    \
                       (classcopperpour_unrouted_0008 y)\n  )\n)";
        assert_eq!(
            unrouted_classes(written.as_bytes()).unwrap(),
            [
                "COPPERPOUR_UNROUTED_0003",
                "copperpour_unrouted_0001",
                "copperpour_unrouted_0002"
            ]
        );
        assert_eq!(
            unrouted_classes(b"(pcb b (network").unwrap(),
            Vec::<String>::new()
        );
        // A class in a later `network` list counts too.
        assert_eq!(
            unrouted_classes(
                b"(pcb b (network (class copperpour_unrouted_0001 A)) (network (class copperpour_unrouted_0002 B)))\n"
            )
            .unwrap(),
            ["copperpour_unrouted_0001", "copperpour_unrouted_0002"]
        );
        // CodeRabbit's case on #1732: Freerouting skips both comment lines.
        let commented =
            "(pcb b\n(network\n# x )\n(class copperpour_unrouted_0001 GND)\n# (\n)\n)\n";
        assert_eq!(
            unrouted_classes(commented.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"]
        );
        // A `#` in a quoted name, or in a name after `net`, is no comment.
        assert_eq!(
            unrouted_classes(
                b"(pcb b (network (net \"A # x\" (pins A-1)) (class copperpour_unrouted_0002 \"A # x\")))\n"
            )
            .unwrap(),
            ["copperpour_unrouted_0002"]
        );
        assert_eq!(
            unrouted_classes(
                b"(pcb b (network (net #A (pins A-1)) (class copperpour_unrouted_0003 X)))\n"
            )
            .unwrap(),
            ["copperpour_unrouted_0003"]
        );
        // CodeRabbit's second case: nets named `net` and `via`. Freerouting
        // reads one name after `net`, so both comments are skipped.
        let named = "(pcb b\n(network\n  (net net # )\n    (pins R1-1 R2-2))\n  (class copperpour_unrouted_0001 net)\n  (net via # (\n    (pins R1-2 R2-1))\n)\n)\n";
        assert_eq!(
            unrouted_classes(named.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"]
        );
        // A `#` in a class's net list is part of a name, not a comment that
        // hides the parentheses after it.
        let listed = "(pcb b\n(network\n(class foo A #x (rule (width 1)))\n(class copperpour_unrouted_0001 GND)\n(class bar B #y (rule\n(width 1)))\n)\n)\n";
        assert_eq!(
            unrouted_classes(listed.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"]
        );
        // `/**` starts no comment in Freerouting.
        let starred = "(pcb b\n(network\n/**\n(class copperpour_unrouted_0001 GND)\n*/\n)\n)\n";
        assert_eq!(
            unrouted_classes(starred.as_bytes()).unwrap(),
            ["copperpour_unrouted_0001"]
        );
        // Not UTF-8 in such a comment: the class is still found, so refused.
        let error = unrouted_classes(
            b"(pcb b\n(network\n# caf\xe9 )\n(class copperpour_unrouted_0001 GND)\n# (\n)\n)\n",
        )
        .unwrap_err();
        assert!(error.starts_with("is not UTF-8"), "{error}");
        assert!(unrouted_classes(b"(pcb b (network (class copperpour_unrouted_0001 GND)").is_err());
        assert!(unrouted_classes(b"(pcb b (network (class Copperpour_Unrouted_0001 GND)").is_err());
        // Not UTF-8 (a Latin-1 "\xe9"): refused only beside a declared class.
        assert_eq!(
            unrouted_classes(b"(pcb b\n  # caf\xe9 copperpour_unrouted_x\n  (network (net A)))\n")
                .unwrap(),
            Vec::<String>::new()
        );
        let error = unrouted_classes(
            b"(pcb b (network (net caf\xe9) (class copperpour_unrouted_0001 caf\xe9)))",
        )
        .unwrap_err();
        assert!(error.starts_with("is not UTF-8"), "{error}");
    }

    /// The export's classes are put first in `autorouter.ignore_net_classes`,
    /// before any the caller listed, keeping the caller's other settings:
    /// Freerouting joins a name that matches no class with the ones after it
    /// (KiCad's `A,B` composite classes), so a caller's name before them could
    /// take one of them. A caller's setting they cannot be added to is
    /// refused, and with no classes the caller's settings pass as given.
    #[test]
    fn unrouted_classes_are_ignored_beside_the_callers() {
        let classes = ["copperpour_unrouted_0001".to_string()];
        let caller = |value: serde_json::Value| value.as_object().cloned();
        assert_eq!(
            router_settings_ignoring(
                caller(json!({
                    "max_threads": 2,
                    "autorouter": { "max_passes": 5, "ignore_net_classes": ["mine"] }
                })),
                &classes
            )
            .unwrap(),
            caller(json!({
                "max_threads": 2,
                "autorouter": {
                    "max_passes": 5,
                    "ignore_net_classes": ["copperpour_unrouted_0001", "mine"]
                }
            }))
        );
        let listed = caller(json!({
            "autorouter": { "ignore_net_classes": ["copperpour_unrouted_0001", "mine"] }
        }));
        assert_eq!(
            router_settings_ignoring(listed.clone(), &classes).unwrap(),
            listed
        );
        // Named after a caller's class, the export's class moves to the front.
        assert_eq!(
            router_settings_ignoring(
                caller(json!({
                    "autorouter": { "ignore_net_classes": ["mine", "copperpour_unrouted_0001"] }
                })),
                &classes
            )
            .unwrap(),
            listed
        );
        assert_eq!(
            router_settings_ignoring(None, &classes).unwrap(),
            caller(json!({ "autorouter": { "ignore_net_classes": ["copperpour_unrouted_0001"] } }))
        );
        assert_eq!(
            router_settings_ignoring(caller(json!({ "autorouter": 3 })), &[]).unwrap(),
            caller(json!({ "autorouter": 3 }))
        );
        for (settings, reason) in [
            (
                json!({ "autorouter": 3 }),
                "router_settings.autorouter must be an object",
            ),
            (
                json!({ "autorouter": { "ignore_net_classes": "mine" } }),
                "must be an array of class names",
            ),
            (
                json!({ "autorouter": { "ignore_net_classes": ["mine", 7] } }),
                "must hold class names",
            ),
        ] {
            let error = router_settings_ignoring(caller(settings), &classes).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    /// The response names the ignored classes. When nets were left out and
    /// connections stay unrouted, the message says the count can include
    /// theirs; `success` is unchanged.
    #[test]
    fn the_response_names_the_ignored_classes() {
        let classes = ["copperpour_unrouted_0001".to_string()];
        let response = |unrouted: Option<u64>| {
            route_response(
                &completed_job(unrouted),
                &ProjectRules::default(),
                std::path::Path::new("/jar"),
                std::path::Path::new("/board.dsn"),
                std::path::Path::new("/board.ses"),
            )
        };
        let mut open = response(Some(1));
        let before = open.clone();
        note_ignored_classes(&mut open, &classes);
        assert_eq!(open["ignored_net_classes"], json!(classes));
        assert_eq!(open["success"], before["success"]);
        assert_eq!(
            open["message"],
            json!(format!(
                "{}. The count includes any open connections on the nets left out of routing \
                 (copperpour_unrouted_0001): Freerouting counts them but does not route them",
                before["message"].as_str().unwrap()
            ))
        );
        for (unrouted, classes) in [
            (Some(0), &classes[..]),
            (Some(1), &[][..]),
            (None, &classes[..]),
        ] {
            let mut body = response(unrouted);
            let before = body.clone();
            note_ignored_classes(&mut body, classes);
            assert_eq!(
                body["message"], before["message"],
                "{unrouted:?} {classes:?}"
            );
            assert_eq!(body["ignored_net_classes"], json!(classes));
        }
    }

    /// A net the export left out of routing (#1654) gets no copper from the
    /// real JAR: on the board KiCad saved with locked GND copper and one GND
    /// pad still open, leaving GND out routes VCC alone and imports, while
    /// routing every net also closes the GND connection. Freerouting still
    /// counts the open GND connection, so the run is not reported complete.
    /// A Freerouting older than 2.6.0 would route GND in its fanout (#952),
    /// so it is refused, naming its release, and nothing is routed.
    #[tokio::test]
    #[ignore = "requires Java and FREEROUTING_JAR"]
    async fn a_net_left_out_of_routing_gets_no_copper_from_freerouting() {
        let (_temp, body, ses, manifest, board) = route_locked_board(&["GND"]).await;
        if body["error"]["kind"] == "plan_blocked" {
            let reason = body["error"]["reasons"][0].as_str().unwrap();
            let version = reason
                .strip_prefix("Freerouting ")
                .and_then(|rest| rest.split_once(" still routes ignored net classes"))
                .map(|(version, _)| version)
                .unwrap_or_else(|| panic!("{body}"));
            assert!(
                mcp::release_number(version).is_some_and(|number| number < [2, 6, 0]),
                "{body}"
            );
            assert!(reason.contains("(copperpour_unrouted_0001)"), "{body}");
            assert!(ses.is_none(), "{ses:?}");
        } else {
            let ses = ses.unwrap_or_else(|| panic!("no SES: {body}"));
            left_out_gnd_got_no_copper(&body, &ses, &manifest, &board);
        }

        let (_temp, body, ses, _, _) = route_locked_board(&[]).await;
        let ses = ses.unwrap_or_else(|| panic!("no SES: {body}"));
        assert_eq!(body["ignored_net_classes"], json!([]), "{body}");
        assert!(ses.contains("(net GND"), "{ses}");
        assert_eq!(body["unrouted_connections"], 0, "{body}");
        assert_eq!(body["success"], true, "{body}");
    }

    /// The checks of a run with GND left out that Freerouting routed.
    fn left_out_gnd_got_no_copper(
        body: &serde_json::Value,
        ses: &str,
        manifest: &str,
        board: &Path,
    ) {
        assert_eq!(
            body["ignored_net_classes"],
            json!(["copperpour_unrouted_0001"]),
            "{body}"
        );
        assert_eq!(body["settings_checked"], true, "{body}");
        assert_eq!(body["settings_not_applied"], json!([]), "{body}");
        assert!(!ses.contains("(net GND"), "{ses}");
        assert!(ses.contains("(net VCC"), "{ses}");
        assert_eq!(body["unrouted_connections"], 1, "{body}");
        assert_eq!(body["success"], false, "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("left out of routing (copperpour_unrouted_0001)"),
            "{body}"
        );
        let plan =
            crate::specctra_ses::parse_import_plan(board, LOCKED_BOARD, manifest, ses).unwrap();
        assert!(!plan.tracks.is_empty());
        assert!(
            plan.tracks.iter().all(|track| track.net_name == "VCC"),
            "{plan:?}"
        );
        assert!(
            plan.vias.iter().all(|via| via.net_name == "VCC"),
            "{plan:?}"
        );
    }
}
