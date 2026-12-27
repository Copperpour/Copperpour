//! What a server started with the saved settings would use. For display only:
//! nothing here is written back.

use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn detect(path: &Path) -> Result<Value> {
    let config = super::load_config(path)?;
    Ok(json!({
        "http": {
            "url": format!("http://{}/mcp", config.http_address),
            "command": http_command(path)?,
            // The list has this form in JSON and in TOML.
            "args": json!(["--config", path]).to_string(),
        },
    }))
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
