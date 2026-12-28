use super::{SettingsError, SettingsResult, file_error, read};
use crate::{
    config::{Config as ServerConfig, TransportMode},
    install::{self, InstallClient, SettingsGuidance},
    portable_skills,
};
use anyhow::{Context, Result, anyhow, bail};
use axum::http::StatusCode;
use copperpour_sexp::{
    SexpError,
    writer::{write_atomic_if_unchanged, write_new_atomic_verified},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    env, fs,
    io::ErrorKind,
    ops::Range,
    path::{Path, PathBuf},
};
use toml_edit::{Array, Document, DocumentMut, Item, Key, Table, TableLike, Value};

const SERVER_NAME: &str = "copperpour";
const CONNECTED: &str = "Connected. Restart {client} to load Copperpour.";
const RECONNECTED: &str = "Reconnected. Restart {client} to load Copperpour.";
const DISCONNECTED: &str = "Disconnected. Restart {client} to apply this change.";
const NOT_CONNECTED: &str = "Copperpour is not connected.";
const NOTHING_TO_REPLACE: &str = "There is no Copperpour entry to replace. Reload the page.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SetupClient {
    Codex,
    Claude,
    ClaudeDesktop,
    Cursor,
    Antigravity,
}

impl SetupClient {
    const ALL: [Self; 5] = [
        Self::Codex,
        Self::Claude,
        Self::ClaudeDesktop,
        Self::Cursor,
        Self::Antigravity,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::ClaudeDesktop => "claude_desktop",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Cursor => "Cursor",
            Self::Antigravity => "Antigravity",
        }
    }

    /// Whether the profile's folder belongs to the client alone, so that it
    /// shows the client is there before a profile is written.
    fn detected_by_folder(self) -> bool {
        matches!(self, Self::ClaudeDesktop | Self::Cursor | Self::Antigravity)
    }
}

#[derive(Serialize)]
pub(super) struct SetupStatus {
    executable: String,
    clients: Vec<ClientStatus>,
}

#[derive(Serialize)]
struct ClientStatus {
    id: &'static str,
    name: &'static str,
    mcp: Registration,
    config_path: Option<String>,
    /// The command of a conflicting entry that starts another executable.
    registered_command: Option<String>,
    /// The entries that `reconnect` would replace, without values that may be secret.
    replaces: Vec<String>,
    /// `None` for a client without a native skills directory.
    guidance: Option<SettingsGuidance>,
    manual: ManualSetup,
}

/// What a user pastes to register Copperpour by hand.
#[derive(Serialize)]
struct ManualSetup {
    instructions: String,
    snippet: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Registration {
    Undetected,
    Unconfigured,
    Configured,
    /// Provided by the Claude Desktop extension, with no profile entry.
    Extension,
    /// The Claude Desktop extension and a profile entry would both start.
    ExtensionConflict,
    Conflict,
    Unavailable,
}

fn home() -> SettingsResult<PathBuf> {
    copperpour_core::app_dirs::home_dir()
        .ok_or_else(|| file_error("Could not find your home folder. Use manual setup."))
}

fn executable() -> SettingsResult<String> {
    install::registered_executable()
        .map_err(file_error)?
        .into_os_string()
        .into_string()
        .map_err(|_| {
            file_error("Copperpour's path contains unsupported characters. Use manual setup.")
        })
}

pub(super) fn status() -> SettingsResult<SetupStatus> {
    let home = home()?;
    let executable = executable()?;
    let clients = SetupClient::ALL.into_iter().map(|client| {
        let config_path = config_path(client, &home);
        let profile = config_path
            .as_deref()
            .and_then(|path| inspect(client, path, &executable).ok());
        let guidance = match client {
            SetupClient::Codex => Some(install::settings_guidance(
                InstallClient::Codex,
                &home,
                &executable,
            )),
            SetupClient::Claude => Some(install::settings_guidance(
                InstallClient::Claude,
                &home,
                &executable,
            )),
            SetupClient::ClaudeDesktop => None,
            SetupClient::Cursor | SetupClient::Antigravity => {
                Some(portable_skills::settings_guidance(
                    &portable_skills::preset_skills_dir(&home, client.id()),
                ))
            }
        };
        let manual = manual_setup(client, config_path.as_deref(), &executable)?;
        Ok(ClientStatus {
            id: client.id(),
            name: client.name(),
            mcp: profile
                .as_ref()
                .map_or(Registration::Unavailable, |profile| profile.registration),
            config_path: config_path.map(|path| path.display().to_string()),
            replaces: profile
                .as_ref()
                .filter(|profile| profile.registration == Registration::Conflict)
                .map_or_else(Vec::new, |profile| profile.config.describe(&executable)),
            registered_command: profile
                .and_then(|profile| profile.registered_command)
                .map(|command| visible(&command).to_owned()),
            guidance,
            manual,
        })
    });
    let clients = clients.collect::<SettingsResult<_>>()?;
    Ok(SetupStatus {
        executable,
        clients,
    })
}

/// The entry `register` writes, as it would be in a new profile. Reads nothing
/// from the user's own profile.
fn manual_setup(
    client: SetupClient,
    config_path: Option<&Path>,
    exe: &str,
) -> SettingsResult<ManualSetup> {
    let profile = Config::parse(client, None)?.with_registration(None, exe);
    let file = config_path.map_or_else(
        || format!("the {} settings file", client.name()),
        |path| path.display().to_string(),
    );
    let mut instructions = format!("Add this to {file}.");
    let snippet = if client == SetupClient::Codex {
        profile
    } else {
        instructions.push_str(
            " If \"mcpServers\" already exists, add only the \"copperpour\" entry inside it.",
        );
        // Registration writes its own entry in one line.
        let profile: serde_json::Value = serde_json::from_str(&profile).map_err(file_error)?;
        format!("{profile:#}\n")
    };
    Ok(ManualSetup {
        instructions,
        snippet,
    })
}

/// `copperpour mcp-config`: print the MCP entry for one client, or for each.
pub(crate) fn print_mcp_config(args: &[String]) -> Result<()> {
    let client = match args {
        [] => None,
        [flag, id] if flag == "--client" => Some(client_from_cli(id)?),
        _ => bail!("Usage: copperpour mcp-config [--client <client>]"),
    };
    let message = |(_, message)| anyhow!("{message}");
    let home = home().map_err(message)?;
    let exe = executable().map_err(message)?;
    let manual =
        |client| manual_setup(client, config_path(client, &home).as_deref(), &exe).map_err(message);
    if let Some(client) = client {
        let manual = manual(client)?;
        eprintln!("{}", manual.instructions);
        print!("{}", manual.snippet);
        return Ok(());
    }
    for client in SetupClient::ALL {
        let manual = manual(client)?;
        println!(
            "{} (--client {})\n{}\n\n{}",
            client.name(),
            client.id(),
            manual.instructions,
            manual.snippet
        );
    }
    Ok(())
}

fn client_from_cli(id: &str) -> Result<SetupClient> {
    // `init`, `status` and `uninstall` take this alias too.
    let id = if id == "agy" { "antigravity" } else { id };
    SetupClient::ALL
        .into_iter()
        .find(|client| client.id() == id)
        .with_context(|| {
            format!(
                "Unknown client '{id}'. Supported clients: {}",
                SetupClient::ALL.map(SetupClient::id).join(", ")
            )
        })
}

pub(crate) fn print_mcp_config_help() {
    println!("copperpour mcp-config [--client <client>]\n");
    println!(
        "Print the settings entry that connects a client to this copy of Copperpour. Changes no files."
    );
    println!(
        "With --client, only the entry goes to stdout and stderr names the file. Without --client, it prints entries for all clients."
    );
    println!("\nCLIENTS:");
    for client in SetupClient::ALL {
        println!("  {:<24} {}", client.id(), client.name());
    }
    println!("  'agy' works for 'antigravity'.");
}

fn config_path(client: SetupClient, home: &Path) -> Option<PathBuf> {
    let (variable, fallback, filename) = match client {
        SetupClient::Claude => (
            Some("CLAUDE_CONFIG_DIR"),
            home.to_path_buf(),
            ".claude.json",
        ),
        SetupClient::Codex => (Some("CODEX_HOME"), home.join(".codex"), "config.toml"),
        SetupClient::ClaudeDesktop => {
            return claude_desktop_dir(home).map(|dir| dir.join("claude_desktop_config.json"));
        }
        SetupClient::Cursor => (None, home.join(".cursor"), "mcp.json"),
        SetupClient::Antigravity => (None, home.join(".gemini").join("config"), "mcp_config.json"),
    };
    let dir = variable
        .and_then(env::var_os)
        .filter(|value| !value.is_empty())
        .map_or(fallback, PathBuf::from);
    dir.is_absolute().then(|| dir.join(filename))
}

/// Claude Desktop's data folder, which holds its profile and its extensions.
#[cfg(windows)]
fn claude_desktop_dir(_home: &Path) -> Option<PathBuf> {
    // The packaged (MSIX) app reads a private copy of the roaming folder, when it
    // has one, instead of `%APPDATA%\Claude`.
    env::var_os("LOCALAPPDATA")
        .map(|local| {
            PathBuf::from(local).join(r"Packages\Claude_pzs8sxrjxfjjc\LocalCache\Roaming\Claude")
        })
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .or_else(|| Some(copperpour_core::app_dirs::app_data_dir()?.join("Claude")))
}

#[cfg(target_os = "macos")]
fn claude_desktop_dir(home: &Path) -> Option<PathBuf> {
    Some(home.join("Library/Application Support/Claude"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn claude_desktop_dir(home: &Path) -> Option<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    Some(config.join("Claude"))
}

/// Claude Desktop names a sideloaded bundle after its manifest's author and name.
pub(crate) const EXTENSION_ID: &str = "local.mcpb.copperpour.copperpour";

/// Whether the Copperpour `.mcpb` extension is enabled, or `None` if Claude Desktop
/// doesn't have it.
fn claude_desktop_extension_enabled(dir: &Path) -> Option<bool> {
    if !dir.join("Claude Extensions").join(EXTENSION_ID).is_dir() {
        return None;
    }
    let settings = dir
        .join("Claude Extensions Settings")
        .join(format!("{EXTENSION_ID}.json"));
    // Without readable settings, assume that the client starts the extension.
    let enabled = fs::read(settings)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_none_or(|settings| settings["isEnabled"] != false);
    Some(enabled)
}

fn client_on_path(client: SetupClient) -> bool {
    let names: &[&str] = match client {
        SetupClient::Codex => &["codex"],
        SetupClient::Claude => &["claude"],
        SetupClient::ClaudeDesktop => &["claude-desktop"],
        SetupClient::Cursor => &["cursor", "cursor-agent"],
        SetupClient::Antigravity => &["agy", "antigravity"],
    };
    #[cfg(windows)]
    let programs: Vec<String> = names
        .iter()
        .flat_map(|name| [format!("{name}.exe"), format!("{name}.cmd")])
        .collect();
    #[cfg(not(windows))]
    let programs = names;
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .any(|dir| {
                programs
                    .iter()
                    .any(|program| install::is_executable_file(&dir.join(program)))
            })
    })
}

struct Profile {
    source: Option<String>,
    config: Config,
    registration: Registration,
    registered_command: Option<String>,
}

fn inspect(client: SetupClient, path: &Path, exe: &str) -> SettingsResult<Profile> {
    let source = read(path)?;
    let config = Config::parse(client, source.as_deref())?;
    let (mut registration, registered_command) = config.registration(exe);
    let detected = source.is_some()
        || (client.detected_by_folder() && path.parent().is_some_and(Path::is_dir))
        || client_on_path(client);
    if !detected {
        registration = Registration::Undetected;
    }
    let extension_enabled = if client == SetupClient::ClaudeDesktop {
        path.parent().and_then(claude_desktop_extension_enabled)
    } else {
        None
    };
    registration = match (registration, extension_enabled) {
        // Even a disabled extension can be enabled again beside a new entry.
        (Registration::Unconfigured, Some(_)) => Registration::Extension,
        (Registration::Configured | Registration::Conflict, Some(true)) => {
            Registration::ExtensionConflict
        }
        (registration, _) => registration,
    };
    Ok(Profile {
        source,
        config,
        registration,
        registered_command,
    })
}

/// The client's profile as it is now, with its path and this copy's executable.
fn current(client: SetupClient) -> SettingsResult<(PathBuf, String, Profile)> {
    let path = config_path(client, &home()?).ok_or_else(|| {
        (
            StatusCode::CONFLICT,
            "The settings folder environment variable is not a full path. Set one or use manual \
             setup."
                .into(),
        )
    })?;
    let exe = executable()?;
    let profile = inspect(client, &path, &exe)?;
    Ok((path, exe, profile))
}

/// Removes every Copperpour entry from the client's own settings file.
pub(super) fn disconnect(client: SetupClient) -> SettingsResult<&'static str> {
    let (path, exe, profile) = current(client)?;
    if !matches!(
        profile.registration,
        Registration::Configured | Registration::Conflict | Registration::ExtensionConflict
    ) {
        return Err((StatusCode::CONFLICT, NOT_CONNECTED.into()));
    }
    let source = profile.source.as_deref().unwrap_or_default();
    let content = profile.config.without_registration(source, &exe, false)?;
    save_registration(&path, profile.source.as_deref(), &content, DISCONNECTED)
}

/// Replaces entries that start another copy, use other options, or are turned off.
pub(super) fn reconnect(client: SetupClient) -> SettingsResult<&'static str> {
    let (path, exe, profile) = current(client)?;
    if profile.registration != Registration::Conflict {
        return Err((StatusCode::CONFLICT, NOTHING_TO_REPLACE.into()));
    }
    let source = profile.source.as_deref().unwrap_or_default();
    let content = profile.config.without_registration(source, &exe, true)?;
    save_registration(&path, profile.source.as_deref(), &content, RECONNECTED)
}

pub(super) fn register(client: SetupClient) -> SettingsResult<&'static str> {
    let (path, exe, profile) = current(client)?;
    match profile.registration {
        Registration::Configured => return Ok("Copperpour is already connected."),
        Registration::Extension => return Err((
            StatusCode::CONFLICT,
            "Copperpour is installed as a Claude Desktop extension. Manage it in Claude Desktop under Settings, Extensions.".into(),
        )),
        Registration::ExtensionConflict => return Err((
            StatusCode::CONFLICT,
            "Claude Desktop has both the Copperpour extension and an entry in its settings file, so Copperpour would start twice. Remove one.".into(),
        )),
        Registration::Conflict => return Err((
            StatusCode::CONFLICT,
            "This client already has a different Copperpour entry. Replace it using manual setup.".into(),
        )),
        Registration::Undetected => return Err((
            StatusCode::CONFLICT,
            "Client not found. Open it once and reload, or use manual setup.".into(),
        )),
        Registration::Unconfigured => {}
        Registration::Unavailable => unreachable!("inspect returns an error for an unreadable profile"),
    }
    let source = profile.source.as_deref();
    let content = profile.config.with_registration(source, &exe);
    save_registration(&path, source, &content, CONNECTED)
}

fn save_registration(
    path: &Path,
    source: Option<&str>,
    content: &str,
    done: &'static str,
) -> SettingsResult<&'static str> {
    let saved = match source {
        Some(source) => write_atomic_if_unchanged(path, source, content),
        None => {
            fs::create_dir_all(path.parent().expect("profile path has a parent"))
                .map_err(file_error)?;
            write_new_atomic_verified(path, content)
        }
    };
    match saved {
        Ok(()) => Ok(done),
        Err(SexpError::Conflict { .. }) => Err(profile_changed()),
        Err(SexpError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
            Err(profile_changed())
        }
        Err(SexpError::ReadbackMismatch { .. }) => Err(file_error(
            "The client's settings file may have changed. Check its Copperpour entry before trying again.",
        )),
        Err(error) => Err(file_error(error)),
    }
}

fn profile_changed() -> SettingsError {
    (
        StatusCode::CONFLICT,
        "The client's settings file changed before Copperpour could save. Nothing was written. Try again."
            .into(),
    )
}

pub(super) fn update_guidance(client: SetupClient) -> SettingsResult<&'static str> {
    let home = home()?;
    match client {
        SetupClient::Codex => {
            install::update_settings_guidance(InstallClient::Codex, &home, &executable()?)
                .map_err(file_error)
        }
        SetupClient::Claude => {
            install::update_settings_guidance(InstallClient::Claude, &home, &executable()?)
                .map_err(file_error)
        }
        SetupClient::ClaudeDesktop => Err((
            StatusCode::CONFLICT,
            "Claude Desktop does not use local skill files. Copperpour provides them while it runs."
                .into(),
        )),
        SetupClient::Cursor | SetupClient::Antigravity => {
            portable_skills::update_settings_guidance(
                &home,
                &portable_skills::preset_skills_dir(&home, client.id()),
            )
            .map_err(file_error)
        }
    }
}

type JsonObject = BTreeMap<String, Box<RawValue>>;

enum Config {
    Json {
        client: SetupClient,
        servers: JsonObject,
    },
    Codex(DocumentMut),
}

impl Config {
    fn parse(client: SetupClient, source: Option<&str>) -> SettingsResult<Self> {
        let invalid = || {
            (
                StatusCode::CONFLICT,
                "The client's settings file is not valid. Fix it or use manual setup.".into(),
            )
        };
        match client {
            SetupClient::Claude
            | SetupClient::ClaudeDesktop
            | SetupClient::Cursor
            | SetupClient::Antigravity => {
                let root: JsonObject =
                    serde_json::from_str(source.unwrap_or("{}")).map_err(|_| invalid())?;
                let servers = root
                    .get("mcpServers")
                    .map(|raw| serde_json::from_str(raw.get()))
                    .transpose()
                    .map_err(|_| invalid())?
                    .unwrap_or_default();
                Ok(Self::Json { client, servers })
            }
            SetupClient::Codex => {
                let doc: DocumentMut = source.unwrap_or("").parse().map_err(|_| invalid())?;
                if doc
                    .get("mcp_servers")
                    .is_some_and(|item| item.as_table_like().is_none())
                {
                    return Err(invalid());
                }
                Ok(Self::Codex(doc))
            }
        }
    }

    /// The registration state, and the command of an entry for another executable.
    fn registration(&self, exe: &str) -> (Registration, Option<String>) {
        match self {
            Self::Json { client, servers } => registration_for(
                servers.iter().map(|(name, raw)| {
                    let entry = serde_json::from_str::<JsonObject>(raw.get()).unwrap_or_default();
                    let command = entry
                        .get("command")
                        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
                        .map(Cow::Owned);
                    let args = entry.get("args").map_or(Some(Vec::new()), |raw| {
                        serde_json::from_str::<Vec<String>>(raw.get()).ok()
                    });
                    let enabled = match client {
                        SetupClient::Antigravity => {
                            !entry.contains_key("serverUrl")
                                && entry.get("disabled").is_none_or(|raw| {
                                    serde_json::from_str::<bool>(raw.get())
                                        .is_ok_and(|disabled| !disabled)
                                })
                        }
                        SetupClient::Codex
                        | SetupClient::Claude
                        | SetupClient::ClaudeDesktop
                        | SetupClient::Cursor => true,
                    };
                    let stdio = enabled
                        && !entry.contains_key("url")
                        && entry.get("type").is_none_or(|raw| {
                            serde_json::from_str::<String>(raw.get())
                                .is_ok_and(|value| value == "stdio")
                        });
                    (name.as_str(), command, stdio.then_some(args).flatten())
                }),
                exe,
            ),
            Self::Codex(doc) => {
                let servers = doc.get("mcp_servers").and_then(Item::as_table_like);
                registration_for(
                    servers
                        .into_iter()
                        .flat_map(TableLike::iter)
                        .map(|(name, item)| {
                            let entry = item.as_table_like();
                            let command = entry
                                .and_then(|table| table.get("command"))
                                .and_then(Item::as_str);
                            let args = entry
                                .filter(|table| {
                                    table.get("url").is_none()
                                        && table
                                            .get("enabled")
                                            .is_none_or(|value| value.as_bool() == Some(true))
                                })
                                .and_then(|table| {
                                    table.get("args").map_or(Some(Vec::new()), |args| {
                                        args.as_array()?
                                            .iter()
                                            .map(|arg| arg.as_str().map(str::to_owned))
                                            .collect()
                                    })
                                });
                            (name, command.map(Cow::Borrowed), args)
                        }),
                    exe,
                )
            }
        }
    }

    /// `source` without any entry that `registration` takes for Copperpour's. With
    /// `replace`, a new one takes the place of the first.
    fn without_registration(
        self,
        source: &str,
        exe: &str,
        replace: bool,
    ) -> SettingsResult<String> {
        let this = ThisInstall::new(exe);
        match self {
            Self::Json { client, servers } => {
                let ours = |name: &str| {
                    let entry = servers.get(name).map(|raw| raw.get()).unwrap_or_default();
                    let entry = serde_json::from_str::<JsonObject>(entry).unwrap_or_default();
                    let command = entry
                        .get("command")
                        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
                    this.owns(name, command.as_deref().map(Path::new))
                };
                let new = replace.then(|| json_entry(client, exe));
                Ok(cut_json_entries(source, ours, new))
            }
            Self::Codex(mut doc) => {
                let new = Self::parse(SetupClient::Codex, None)?.with_registration(None, exe);
                let new = replace.then(|| with_line_ends_of(source, &new));
                let rest = match cut_codex_entries(source, &this, new.as_deref()) {
                    Some((content, replaced)) if replaced == replace => return Ok(content),
                    Some((content, _)) => content,
                    // An entry that shares its line with something else.
                    None => {
                        let servers = doc
                            .get_mut("mcp_servers")
                            .and_then(Item::as_table_like_mut)
                            .expect("validated mcp_servers table");
                        for name in this.codex_entries(servers) {
                            servers.remove(&name);
                        }
                        with_line_ends_of(source, &doc.to_string())
                    }
                };
                if replace {
                    let config = Self::parse(SetupClient::Codex, Some(&rest))?;
                    let content = config.with_registration(Some(&rest), exe);
                    Ok(with_line_ends_of(source, &content))
                } else {
                    Ok(rest)
                }
            }
        }
    }

    /// Copperpour's entries for the user to recognize. Values that may be secret, such as
    /// environment variables and unknown arguments, are only named.
    fn describe(&self, exe: &str) -> Vec<String> {
        let servers: BTreeMap<String, serde_json::Value> = match self {
            Self::Json { servers, .. } => servers
                .iter()
                .filter_map(|(name, raw)| {
                    Some((name.clone(), serde_json::from_str(raw.get()).ok()?))
                })
                .collect(),
            Self::Codex(doc) => toml::from_str::<serde_json::Value>(&doc.to_string())
                .ok()
                .and_then(|mut doc| serde_json::from_value(doc["mcp_servers"].take()).ok())
                .unwrap_or_default(),
        };
        let this = ThisInstall::new(exe);
        servers
            .iter()
            .filter(|(name, entry)| this.owns(name, entry["command"].as_str().map(Path::new)))
            .map(|(name, entry)| describe_entry(name, entry))
            .collect()
    }

    /// `source` with a new entry for Copperpour, or a new file's content for `None`.
    fn with_registration(self, source: Option<&str>, exe: &str) -> String {
        match self {
            Self::Json { client, .. } => {
                add_json_entry(source.unwrap_or("{}\n"), json_entry(client, exe))
            }
            Self::Codex(mut doc) => {
                let add = |doc: &mut DocumentMut| {
                    let args = ["--client", SetupClient::Codex.id(), "--stdio"];
                    let servers = doc.entry("mcp_servers").or_insert_with(|| {
                        let mut table = Table::new();
                        table.set_implicit(true);
                        Item::Table(table)
                    });
                    let entry = Table::from_iter([
                        ("command", Item::Value(Value::from(exe))),
                        ("args", Item::Value(Value::Array(Array::from_iter(args)))),
                    ]);
                    servers
                        .as_table_like_mut()
                        .expect("validated mcp_servers table")
                        .insert(SERVER_NAME, Item::Table(entry));
                    doc.to_string()
                };
                let new = add(&mut DocumentMut::new());
                let Some(source) = source.filter(|source| !source.is_empty()) else {
                    return new;
                };
                let content = if source.ends_with('\n') {
                    format!("{source}{}", with_line_ends_of(source, &format!("\n{new}")))
                } else {
                    let new = format!("\n\n{}", new.trim_end());
                    format!("{source}{}", with_line_ends_of(source, &new))
                };
                // A table cannot follow servers that are in an inline table.
                if content.parse::<DocumentMut>().is_ok() {
                    return content;
                }
                with_line_ends_of(source, &add(&mut doc))
            }
        }
    }
}

/// `text` with `\r\n` when `source` has only those. `toml_edit` writes only `\n`.
fn with_line_ends_of(source: &str, text: &str) -> String {
    if source.contains('\n') && !source.replace("\r\n", "").contains('\n') {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_owned()
    }
}

fn json_entry(client: SetupClient, exe: &str) -> serde_json::Value {
    match client {
        SetupClient::Claude => {
            json!({"type": "stdio", "command": exe, "args": ["--client", client.id(), "--stdio"]})
        }
        SetupClient::Cursor => json!({"type": "stdio", "command": exe, "args": ["--stdio"]}),
        SetupClient::Codex | SetupClient::ClaudeDesktop | SetupClient::Antigravity => {
            json!({"command": exe, "args": ["--stdio"]})
        }
    }
}

/// Where a member of a JSON object is in its source.
struct Member {
    name: String,
    key: usize,
    value: Range<usize>,
}

impl Member {
    /// The colon behind the key, with the spaces around it.
    fn colon<'a>(&self, source: &'a str) -> &'a str {
        let key = &source[self.key..self.value.start];
        &key[key.rfind('"').expect("a quoted key") + 1..]
    }
}

/// The members of the JSON object at `object`, in the order of the file.
fn members(source: &str, object: Range<usize>) -> Vec<Member> {
    let values: BTreeMap<String, &RawValue> =
        serde_json::from_str(&source[object.clone()]).expect("validated JSON object");
    let mut values: Vec<_> = values
        .into_iter()
        .map(|(name, value)| {
            // The value is a part of `source`.
            let start = value.get().as_ptr().addr() - source.as_ptr().addr();
            (name, start..start + value.get().len())
        })
        .collect();
    values.sort_by_key(|(_, value)| value.start);
    let mut end = object.start;
    values
        .into_iter()
        .map(|(name, value)| {
            let key = end + source[end..].find('"').expect("a quoted key");
            end = value.end;
            Member { name, key, value }
        })
        .collect()
}

/// The members of the whole file and where `mcpServers` is.
fn json_root(source: &str) -> (Vec<Member>, Option<Range<usize>>) {
    let root = members(source, 0..source.len());
    let servers = root.iter().find(|member| member.name == "mcpServers");
    let servers = servers.map(|member| member.value.clone());
    (root, servers)
}

/// Adds Copperpour's entry behind the last server, with the same spaces around it, and
/// leaves every other byte.
fn add_json_entry(source: &str, entry: serde_json::Value) -> String {
    let (mut root, servers) = json_root(source);
    let new_servers = json!({SERVER_NAME: entry}).to_string();
    let mut content = source.to_owned();
    let (last, name, value) = match servers {
        Some(object) => {
            let Some(last) = members(source, object.clone()).pop() else {
                content.replace_range(object, &new_servers);
                return content;
            };
            (last, SERVER_NAME, entry.to_string())
        }
        None => {
            let Some(last) = root.pop() else {
                let new = format!("{{\n  \"mcpServers\": {new_servers}\n}}");
                let object = source.trim();
                return source.replace(object, &with_line_ends_of(source, &new));
            };
            (last, "mcpServers", new_servers)
        }
    };
    let before = &source[..last.key];
    let space = &before[before.trim_end().len()..];
    let colon = last.colon(source);
    content.insert_str(last.value.end, &format!(",{space}\"{name}\"{colon}{value}"));
    content
}

/// Cuts the entries that `ours` names out of the JSON and leaves every other byte. `new`
/// takes the place of the first.
fn cut_json_entries(
    source: &str,
    ours: impl Fn(&str) -> bool,
    new: Option<serde_json::Value>,
) -> String {
    let mut content = source.to_owned();
    loop {
        let object = json_root(&content).1.expect("an entry to cut");
        let servers = members(&content, object.clone());
        let mut found = (0..servers.len()).filter(|&at| ours(&servers[at].name));
        let first = new.as_ref().and_then(|new| Some((new, found.next()?)));
        let cut = match (found.next(), first) {
            (None, None) => return content,
            (None, Some((new, first))) => {
                let first = &servers[first];
                let new = format!("\"{SERVER_NAME}\"{}{new}", first.colon(&content));
                content.replace_range(first.key..first.value.end, &new);
                return content;
            }
            (Some(0), _) => match servers.get(1) {
                Some(next) => servers[0].key..next.key,
                None => object.start + 1..object.end - 1,
            },
            (Some(at), _) => servers[at - 1].value.end..servers[at].value.end,
        };
        content.replace_range(cut, "");
    }
}

/// Collects what a Codex entry takes up: values, and tables from their `[header]` to their
/// last value. A comment above a header or a value belongs to the user.
fn entry_ranges(
    key: &Key,
    item: &Item,
    values: &mut Vec<Range<usize>>,
    tables: &mut Vec<Range<usize>>,
) {
    match item {
        Item::Table(table) if table.is_dotted() => {
            for (name, item) in table.iter() {
                let key = table.key(name).expect("a key of this table");
                entry_ranges(key, item, values, tables);
            }
        }
        Item::Table(table) => table_ranges(table, tables),
        Item::ArrayOfTables(array) => array.iter().for_each(|table| table_ranges(table, tables)),
        _ => values.extend(
            key.span()
                .zip(item.span())
                .map(|(key, value)| key.start..value.end),
        ),
    }
}

fn table_ranges(table: &Table, tables: &mut Vec<Range<usize>>) {
    let mut values = Vec::new();
    for (name, item) in table.iter() {
        let key = table.key(name).expect("a key of this table");
        entry_ranges(key, item, &mut values, tables);
    }
    if let Some(header) = table.span().filter(|_| !table.is_implicit()) {
        let end = values.iter().map(|range| range.end).max();
        tables.push(header.start..end.unwrap_or(header.end));
    }
}

/// Cuts the lines of Copperpour's entries out of Codex's settings and leaves every other
/// byte. `new` takes the place of the first entry with a `[header]`; the result says
/// whether there was one. `None` when that would change anything else, such as when an
/// entry shares a line with another.
fn cut_codex_entries(
    source: &str,
    this: &ThisInstall,
    mut new: Option<&str>,
) -> Option<(String, bool)> {
    let doc = Document::parse(source).ok()?;
    let servers = doc.get("mcp_servers")?.as_table_like()?;
    let (mut ranges, mut tables) = (Vec::new(), Vec::new());
    for name in this.codex_entries(servers) {
        let (key, item) = servers.get_key_value(&name)?;
        entry_ranges(key, item, &mut ranges, &mut tables);
    }
    ranges.append(&mut tables);
    ranges.sort_by_key(|range| range.start);

    let mut content = String::new();
    let mut kept_from = 0;
    let mut replaced = false;
    let first = source.len() - source.trim_start_matches('\u{feff}').len();
    for range in ranges {
        let start = source[..range.start].rfind('\n').map_or(first, |at| at + 1);
        let end = source[range.end..]
            .find('\n')
            .map_or(source.len(), |at| range.end + at + 1);
        let behind = source[range.end..end].trim_start();
        let behind = behind.strip_prefix(',').unwrap_or(behind).trim_start();
        // Before a dotted key's last part come only its other parts.
        let before = source[start..range.start].trim_start();
        if before.contains(['{', ',']) || !(behind.is_empty() || behind.starts_with('#')) {
            return None;
        }
        content.push_str(source.get(kept_from..start)?);
        kept_from = end;
        if source[range.start..].starts_with('[')
            && let Some(new) = new.take()
        {
            content.push_str(new);
            replaced = true;
        } else if source[end..]
            .trim_start_matches([' ', '\t', '\r'])
            .starts_with('\n')
            || source[end..].trim().is_empty()
        {
            // The empty lines above the entry go with it when others follow.
            let text = content.trim_end().len();
            let line = content[text..].find('\n').map_or(0, |at| at + 1);
            content.truncate(if text == 0 { 0 } else { text + line });
        }
    }
    content.push_str(&source[kept_from..]);

    let settings = |text: &str| {
        let mut settings: toml::Table = toml::from_str(text).ok()?;
        let mut ours = Vec::new();
        if let Some(servers) = settings.get_mut("mcp_servers") {
            ours = this
                .codex_entries(text.parse::<DocumentMut>().ok()?["mcp_servers"].as_table_like()?);
            let servers = servers.as_table_mut()?;
            servers.retain(|name, _| !ours.iter().any(|ours| ours == name));
            if servers.is_empty() {
                settings.remove("mcp_servers");
            }
        }
        Some((settings, ours.len()))
    };
    let expected = (settings(source)?.0, usize::from(replaced));
    (settings(&content)? == expected).then_some((content, replaced))
}

const HIDDEN: &str = "(hidden)";

/// A whole command line or an address may contain a password, the path of a file does not.
fn visible(value: &str) -> &str {
    let unclear =
        value.contains(char::is_whitespace) || value.contains('=') || value.contains("://");
    if unclear && !Path::new(value).is_file() {
        HIDDEN
    } else {
        value
    }
}

/// An option's name, without a value attached to it.
fn is_option(arg: &str) -> bool {
    arg.strip_prefix("--")
        .is_some_and(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// Whether the file name is Copperpour's, now or before its rename.
fn is_copperpour(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            ["copperpour", "copperpour.exe", "konnect", "konnect.exe"]
                .iter()
                .any(|known| name.eq_ignore_ascii_case(known))
        })
}

fn describe_entry(name: &str, entry: &serde_json::Value) -> String {
    use serde_json::Value;
    let mut lines = vec![name.to_owned()];
    for (key, value) in entry.as_object().into_iter().flatten() {
        let shown = match value {
            Value::Bool(value) => value.to_string(),
            Value::String(command) if key == "command" => visible(command).to_owned(),
            Value::String(kind) if key == "type" && kind == "stdio" => kind.clone(),
            Value::Array(args) if key == "args" => {
                let mut known_value = false;
                let shown = args.iter().map(|arg| {
                    let arg = arg.as_str().unwrap_or_default();
                    let after_known = known_value;
                    known_value = matches!(arg, "--client" | "--config");
                    if is_option(arg) {
                        arg
                    } else if after_known {
                        visible(arg)
                    } else {
                        HIDDEN
                    }
                });
                shown.collect::<Vec<_>>().join(" ")
            }
            Value::Object(values) if !values.is_empty() => {
                lines.extend(values.keys().map(|name| format!("{key}.{name}: {HIDDEN}")));
                continue;
            }
            _ => HIDDEN.to_owned(),
        };
        lines.push(format!("{key}: {shown}"));
    }
    // The command says the most, so it comes directly after the name.
    lines[1..].sort_by_key(|line| !line.starts_with("command:"));
    lines.join("\n")
}

/// Tells Copperpour's own entries in a client's profile from other servers'.
struct ThisInstall<'a> {
    exe: &'a Path,
    canonical: Option<PathBuf>,
}

impl<'a> ThisInstall<'a> {
    fn new(exe: &'a str) -> Self {
        Self {
            exe: Path::new(exe),
            canonical: fs::canonicalize(exe).ok(),
        }
    }

    fn starts(&self, command: &Path) -> bool {
        command == self.exe
            || (command.is_absolute()
                && self.canonical.is_some()
                && fs::canonicalize(command).ok() == self.canonical)
    }

    /// The names of Copperpour's entries in Codex's settings.
    fn codex_entries(&self, servers: &dyn TableLike) -> Vec<String> {
        servers
            .iter()
            .filter(|(name, item)| {
                let command = item
                    .as_table_like()
                    .and_then(|table| table.get("command"))
                    .and_then(Item::as_str);
                self.owns(name, command.map(Path::new))
            })
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    /// Whether the entry is for Copperpour, this copy or another.
    fn owns(&self, name: &str, command: Option<&Path>) -> bool {
        name.eq_ignore_ascii_case(SERVER_NAME)
            || name.eq_ignore_ascii_case("konnect")
            || command.is_some_and(|command| self.starts(command) || is_copperpour(command))
    }
}

fn registration_for<'a>(
    entries: impl Iterator<Item = (&'a str, Option<Cow<'a, str>>, Option<Vec<String>>)>,
    exe: &str,
) -> (Registration, Option<String>) {
    let this = ThisInstall::new(exe);
    let mut registration = Registration::Unconfigured;
    for (name, command, args) in entries {
        let command = command.as_deref().map(Path::new);
        if this.owns(name, command) {
            let same_install = command.is_some_and(|command| this.starts(command));
            if !same_install || !args.is_some_and(server_invocation) {
                let other = command.filter(|_| !same_install);
                return (
                    Registration::Conflict,
                    other.map(|command| command.display().to_string()),
                );
            }
            registration = Registration::Configured;
        }
    }
    (registration, None)
}

fn server_invocation(args: Vec<String>) -> bool {
    if install::client_from_server_args(&args).is_err() {
        return false;
    }
    let argv: Vec<_> = std::iter::once(SERVER_NAME.into()).chain(args).collect();
    if crate::classify(&argv) != crate::Cli::Server {
        return false;
    }
    let Ok((config, stdio_only)) = crate::parse_server_options(&argv[1..]) else {
        return false;
    };
    config.is_none_or(|path| {
        // The MCP client's working directory is unknown. A relative config
        // path cannot prove stdio support without opening the client.
        path.is_absolute()
            && fs::metadata(&path).is_ok_and(|metadata| metadata.is_file())
            && ServerConfig::load_from(&path)
                .is_ok_and(|config| stdio_only || !matches!(config.transport, TransportMode::Http))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_setup_escapes_a_windows_path_and_names_an_unknown_profile() {
        let exe = r"C:\Users\me\bin\copperpour.exe";
        let codex = manual_setup(SetupClient::Codex, None, exe).unwrap();
        assert_eq!(codex.instructions, "Add this to the Codex settings file.");
        let codex: toml::Value = toml::from_str(&codex.snippet).unwrap();
        assert_eq!(
            codex["mcp_servers"]["copperpour"]["command"].as_str(),
            Some(exe)
        );
        let cursor = manual_setup(SetupClient::Cursor, None, exe).unwrap();
        assert!(cursor.instructions.contains("mcpServers"));
        let cursor: serde_json::Value = serde_json::from_str(&cursor.snippet).unwrap();
        assert_eq!(cursor["mcpServers"]["copperpour"]["command"], exe);
    }

    #[test]
    fn registration_preserves_a_profile_created_after_inspection() {
        if crate::isolated_state::ran_in_child(
            module_path!(),
            "registration_preserves_a_profile_created_after_inspection",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let source = read(&path).unwrap();
        assert!(source.is_none());
        let other_profile = "[mcp_servers.other]\ncommand = \"other-server\"\n";
        fs::write(&path, other_profile).unwrap();
        let result = save_registration(
            &path,
            source.as_deref(),
            "[mcp_servers.copperpour]\n",
            CONNECTED,
        );
        assert_eq!(result.unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(fs::read_to_string(path).unwrap(), other_profile);
    }
}
