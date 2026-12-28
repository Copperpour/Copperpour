//! What a server started with the saved settings would use. For display only:
//! nothing here is written back.

use super::{SettingsResult, file_error};
use crate::config::{Config, IpcAddressSource, detected_ipc_endpoint};
use anyhow::Result;
use copperpour_core::{
    installation::{check_settings, kicad_api_enabled},
    tools::IpcEndpoint,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) async fn detect(path: &Path) -> SettingsResult<Value> {
    let mut config = super::load_config(path)?;
    // KiCad gives both variables to the programs it starts, so they say nothing
    // about a server that an AI client starts later.
    let started_by_kicad = std::env::var_os("KICAD_API_TOKEN").is_some_and(|t| !t.is_empty());
    let source = if started_by_kicad && config.ipc_address.trim().is_empty() {
        config.adopt_ipc_endpoint(detected_ipc_endpoint())
    } else {
        config.resolve_ipc_address()
    };
    let endpoint = match &source {
        IpcAddressSource::Ambiguous(candidates) => IpcEndpoint::Ambiguous(candidates.clone()),
        _ => IpcEndpoint::Address(config.ipc_address.clone()),
    };
    let mut found = check_settings(&config.kicad_cli, endpoint).await;
    found["ipc"]["source"] = json!(source.as_str());
    found["ipc"]["addresses"] = match source {
        IpcAddressSource::Ambiguous(candidates) => json!(candidates),
        IpcAddressSource::Unresolved => json!([]),
        _ => json!([config.ipc_address]),
    };
    // Only the preferences of the KiCad that was found count. A flatpak's are elsewhere,
    // so an older file in the usual folder would say something about another KiCad.
    let cli = &found["kicad_cli"];
    let in_flatpak = cli["executable_path"]
        .as_str()
        .is_some_and(|path| path.contains("flatpak"));
    let version = (cli["status"] == "ready" && !in_flatpak)
        .then(|| cli["version"].as_str()?.rsplit_once('.'))
        .flatten()
        .map(|(version, _patch)| version.to_owned());
    found["ipc"]["api_enabled"] = json!(version.as_deref().and_then(kicad_api_enabled));
    found["ipc"]["api_version"] = json!(version);
    found["http"] = json!({
        "url": format!("http://{}/mcp", config.http_address),
        "command": http_command(path).map_err(file_error)?,
        // The list has this form in JSON and in TOML.
        "args": json!(["--config", path]).to_string(),
    });
    found["catalog"] = catalog(&config);
    Ok(found)
}

/// Starts this copy as a server with these settings. A terminal must not be its input:
/// Copperpour would take that for a double-click.
fn http_command(path: &Path) -> Result<String> {
    let exe = crate::install::registered_executable()?;
    Ok(if cfg!(windows) {
        format!(
            "\"{}\" --config \"{}\" < NUL",
            exe.display(),
            path.display()
        )
    } else {
        let quote =
            |path: &Path| format!("'{}'", path.display().to_string().replace('\'', r"'\''"));
        format!("{} --config {} < /dev/null", quote(&exe), quote(path))
    })
}

/// Where the JLCPCB catalog is or would be downloaded to. `null` in a build without it.
#[cfg(feature = "jlcpcb")]
fn catalog(config: &Config) -> Value {
    let path = super::catalog::path(config);
    let file = path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .filter(|file| file.is_file());
    let modified = file
        .as_ref()
        .and_then(|file| file.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|time| time.as_secs());
    json!({
        "default": path.as_deref().is_some_and(super::catalog::is_default),
        "path": path.map(|path| path.display().to_string()),
        "bytes": file.map(|file| file.len()),
        "modified_unix": modified,
    })
}

#[cfg(not(feature = "jlcpcb"))]
fn catalog(_: &Config) -> Value {
    Value::Null
}
