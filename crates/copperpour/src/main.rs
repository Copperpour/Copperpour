mod config;
mod install;
#[cfg(test)]
#[path = "../../test-support/isolated_state.rs"]
mod isolated_state;
mod logging;
mod manifest;
mod portable_skills;
mod run_registry;
mod settings;
mod transaction_cli;
mod transport;
mod update_check;

use anyhow::{Result, bail};
use config::{Config, TransportMode};
use copperpour_core::mcp::handler::McpHandler;
use std::io::IsTerminal;
use std::path::PathBuf;
use tracing::{info, warn};

/// What an invocation means, decided from the arguments alone.
///
/// Pulled out of `main` so it can be tested: the whole of #238 was a dispatch
/// mistake, and a test that has to run the binary to find one would install
/// into the tester's real home — `dirs::home_dir()` on Windows calls
/// `SHGetKnownFolderPath` and ignores `HOME`/`USERPROFILE`.
#[derive(Debug, PartialEq, Eq)]
enum Cli<'a> {
    /// Print help for a subcommand, or for the program when `None`.
    Help(Option<&'a str>),
    Version,
    Subcommand(&'a str),
    /// Run as an MCP server (or, on a terminal, the double-click install).
    Server,
}

/// Subcommands that take `--client`/`--help` rather than being server flags.
const SUBCOMMANDS: &[&str] = &[
    "init",
    "uninstall",
    "status",
    "skill",
    "hook",
    "transaction",
    "settings",
    "mcp-config",
];

fn classify(args: &[String]) -> Cli<'_> {
    let subcommand = args
        .get(1)
        .map(String::as_str)
        .filter(|name| SUBCOMMANDS.contains(name));

    // `--help` is answered wherever it appears, and before anything can write.
    // It used to be one arm of a match the subcommands were listed above, so
    // `copperpour init --help` never reached it: `init` matched first and
    // `client_from_args` discarded the `--help` (#238). Help is never an
    // action.
    if args
        .iter()
        .skip(1)
        .any(|arg| arg == "--help" || arg == "-h")
    {
        return Cli::Help(subcommand);
    }
    match args.get(1).map(String::as_str) {
        Some("help") => Cli::Help(args.get(2).map(String::as_str)),
        Some("--version") | Some("-V") => Cli::Version,
        Some(name) if SUBCOMMANDS.contains(&name) => Cli::Subcommand(name),
        _ => Cli::Server,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // ─── CLI argument parsing (minimal, no clap dependency) ─────────
    let args: Vec<String> = std::env::args().collect();

    // ─── Subcommand dispatch (install, uninstall, status, skill) ────
    match classify(&args) {
        Cli::Help(subcommand) => {
            print_help_for(subcommand);
            return Ok(());
        }
        Cli::Version => {
            println!("copperpour {}", install::build_version_label());
            return Ok(());
        }
        Cli::Subcommand("init") => {
            return portable_skills::run("init", &args[2..]);
        }
        Cli::Subcommand("uninstall") => {
            return portable_skills::run("uninstall", &args[2..]);
        }
        Cli::Subcommand("status") => {
            let mut args = args[2..].to_vec();
            let check_update = args.iter().position(|arg| arg == "--check-update");
            if let Some(index) = check_update {
                args.remove(index);
            }
            portable_skills::run("status", &args)?;
            if check_update.is_some() {
                println!("\n{}", update_check::check().await?);
            }
            return Ok(());
        }
        Cli::Subcommand("skill") => {
            let name = args.get(2).map(String::as_str).unwrap_or("");
            return install::print_skill_content(name);
        }
        Cli::Subcommand("hook") => {
            let name = args.get(2).map(String::as_str).unwrap_or("");
            return install::print_hook_output(name);
        }
        Cli::Subcommand("settings") => return settings::run(&args[2..]).await,
        Cli::Subcommand("mcp-config") => {
            return settings::client_setup::print_mcp_config(&args[2..]);
        }
        Cli::Subcommand("transaction") => return transaction_cli::run(&args[2..]),
        Cli::Subcommand(_) | Cli::Server => {}
    }

    let (config_path, stdio_only) = parse_server_options(&args[1..])?;
    if !stdio_only && std::io::stdin().is_terminal() {
        return install::run_double_click_install();
    }

    let _client = install::client_from_server_args(&args[1..])?;
    let settings_backup = match config_path {
        None => settings::backup::sync(false),
        Some(_) => Ok(false),
    };
    let (mut config, ipc_source, config_resolution) =
        Config::load_resolved(config_path.as_deref())?;
    if stdio_only {
        config.transport = TransportMode::Stdio;
    }

    // ─── Initialize tracing (stderr only — stdout is MCP protocol) ──
    logging::init_stderr_tracing(&config.log_level);

    info!("Copperpour v{} starting", env!("CARGO_PKG_VERSION"));
    ipc_source.log(&config.ipc_address);
    config::log_config_resolution(&config_resolution);
    match settings_backup {
        Ok(true) => {
            warn!("The KiCad plugin's settings.json was missing; restored it from its backup")
        }
        Ok(false) => {}
        Err(error) => warn!("KiCad plugin settings backup: {error:#}"),
    }

    // Record this server, and reap the records of servers that are gone
    // (#103). This is shared by all MCP launch commands. The guard has to
    // outlive every transport
    // below: it holds the lock that proves this process is still alive.
    let _run_record = run_registry::sweep_and_register(&config.transport);

    let server_config = config.apply_to_process();
    let calls_log_path = Config::resolve_calls_log_path();
    let mut handler =
        McpHandler::new_with_calls_log(server_config, config_resolution, calls_log_path).await?;
    config.apply_to_handler(&mut handler)?;
    if ipc_source.rediscovers() {
        handler.enable_ipc_rediscovery();
    }
    match install::InstalledGuidanceProbe::for_current_user() {
        Ok(probe) => handler.set_guidance_probe(std::sync::Arc::new(probe)),
        Err(error) => tracing::warn!("guidance drift detection unavailable: {error:#}"),
    }

    ipc_source.start_prerequisite_checks(&config.ipc_address, &handler);

    match config.transport {
        TransportMode::Stdio => {
            handler.enable_stdio_reload();
            match transport::stdio::run_stdio(handler).await? {
                transport::stdio::StdioExit::Eof => {}
                #[cfg(unix)]
                transport::stdio::StdioExit::Reload(plan) => {
                    // exec does not run destructors. Release the old process's
                    // run-registry pair explicitly so the replacement can
                    // register the same PID without leaving stale state.
                    drop(_run_record);
                    exec_reload(plan)?;
                }
            }
        }
        TransportMode::Http => {
            transport::http::run_http(handler, &config.http_address).await?;
        }
        TransportMode::Both => {
            let handler_http = handler.clone();
            let http_addr = config.http_address.clone();
            let http_task = tokio::spawn(async move {
                transport::http::run_http(handler_http, &http_addr)
                    .await
                    .expect("HTTP transport failed");
            });
            let stdio_task = tokio::spawn(async move {
                transport::stdio::run_stdio(handler)
                    .await
                    .expect("STDIO transport failed");
            });
            tokio::select! {
                _ = http_task => {},
                _ = stdio_task => {},
            }
        }
    }

    #[cfg(feature = "issue-reporting")]
    copperpour_core::issue_reporting::flush_global_reporter(std::time::Duration::from_secs(2));

    Ok(())
}

fn parse_server_options(args: &[String]) -> Result<(Option<PathBuf>, bool)> {
    let mut selected = None;
    let mut index = 0;
    let mut stdio_only = false;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--config" {
            if selected.is_some() {
                bail!("--config may only be specified once");
            }
            let Some(value) = args.get(index + 1) else {
                bail!("--config requires a file path");
            };
            selected = Some(PathBuf::from(value));
            index += 2;
        } else if arg == "--client" {
            index += 2;
        } else {
            if arg == "--stdio" {
                if stdio_only {
                    bail!("--stdio may only be specified once");
                }
                stdio_only = true;
            }
            index += 1;
        }
    }
    Ok((selected, stdio_only))
}

/// Replace the standalone process through the platform-specific validated
/// handoff selected by the handler. Keeping this in the binary entry point
/// makes the embedded library structurally incapable of invoking it.
#[cfg(unix)]
fn exec_reload(plan: copperpour_core::router::meta_tools::ReloadPlan) -> Result<()> {
    use std::os::unix::process::CommandExt;

    let executable = plan
        .validated_exec_path()
        .map_err(|reason| anyhow::anyhow!("reload_server refused final handoff: {reason}"))?;
    let error = std::process::Command::new(executable)
        .args(&plan.arguments)
        .exec();
    Err(anyhow::anyhow!(
        "reload_server failed to exec {}: {error}",
        plan.binary_path.display()
    ))
}

/// Help for one subcommand, or the whole program.
fn print_help_for(subcommand: Option<&str>) {
    let clients = || {
        println!("\nCLIENTS:");
        println!("  claude (default)         Claude Code: skills, agents, hooks under ~/.claude");
        println!("  codex                    Codex CLI/desktop: skills under ~/.agents/skills");
        print_installer_presets();
    };
    match subcommand {
        Some("init") => {
            println!("copperpour init [--client <client>] [--skills-dir <path>]\n");
            println!("Install Copperpour's skills and agents for an AI client.");
            println!("Writes to that client's configuration directory.");
            clients();
            println!(
                "\n--skills-dir <absolute path>: portable skills only; no client profile writes."
            );
            println!("Defaults to COPPERPOUR_SKILLS_DIR when set; explicit flag takes precedence.");
        }
        Some("uninstall") => {
            println!("copperpour uninstall [--client <client>] [--skills-dir <path>]\n");
            println!("Remove the skills and agents Copperpour installed for a client.");
            println!("Only Copperpour's own named assets are removed.");
            clients();
            println!(
                "\n--skills-dir <absolute path>: portable skills only; no client profile writes."
            );
            println!("Defaults to COPPERPOUR_SKILLS_DIR when set; explicit flag takes precedence.");
        }
        Some("status") => {
            println!(
                "copperpour status [--client <client>] [--skills-dir <path>] [--check-update]\n"
            );
            println!("Report what is installed for a client. Writes nothing.");
            println!("--check-update: also ask GitHub for the latest Copperpour release.");
            clients();
            println!(
                "\n--skills-dir <absolute path>: portable skills only; no client profile writes."
            );
            println!("Defaults to COPPERPOUR_SKILLS_DIR when set; explicit flag takes precedence.");
        }
        Some("skill") => {
            println!("copperpour skill <name>\n");
            println!("Print bundled guidance as human-readable text. Writes nothing.");
        }
        Some("hook") => {
            println!("copperpour hook <name>\n");
            println!("Print one structured Claude hook response as JSON. Writes nothing.");
        }
        Some("settings") => {
            println!("copperpour settings [--config <settings.json>] [--no-browser]\n");
            println!("Open the Copperpour settings page on loopback.");
        }
        Some("mcp-config") => settings::client_setup::print_mcp_config_help(),
        Some("transaction") => {
            println!("copperpour transaction status <project-dir>");
            println!("copperpour transaction recover <project-dir>");
            println!("copperpour transaction abandon <project-dir> <transaction-id> --force\n");
            println!("Inspect and resolve write-ahead journals left by multi-file");
            println!("schematic changes. 'status' writes nothing.");
        }
        _ => print_help(),
    }
}

fn print_installer_presets() {
    println!("  gemini                   Skills only under ~/.gemini/skills");
    println!("  cursor                   Skills only under ~/.cursor/skills");
    println!("  antigravity (alias agy)   Skills only under ~/.gemini/config/skills");
    println!("  These three presets apply to init/status/uninstall, not server startup.");
}

fn print_help() {
    println!("Copperpour v{}", env!("CARGO_PKG_VERSION"));
    println!("MCP server for KiCad EDA with embedded guidance.\n");
    println!("USAGE:");
    println!("  copperpour               Start MCP server (pipe) or install (TTY)");
    println!("  copperpour [--client <client>] [--config <path>] [--stdio]");
    println!("  copperpour init [--client <client>] [--skills-dir <path>]");
    println!("  copperpour uninstall [--client <client>] [--skills-dir <path>]");
    println!("  copperpour status [--client <client>] [--skills-dir <path>] [--check-update]");
    println!(
        "Installer --skills-dir <absolute path> (or COPPERPOUR_SKILLS_DIR) selects portable skills only."
    );
    println!("  copperpour skill <name>  Print skill content (for hooks)");
    println!("  copperpour hook <name>   Print structured Claude hook JSON");
    println!("  copperpour settings [--config <settings.json>] [--no-browser]");
    println!("  copperpour mcp-config [--client <client>]");
    println!("  copperpour transaction status <project-dir>");
    println!("  copperpour transaction recover <project-dir>");
    println!("  copperpour transaction abandon <project-dir> <id> --force");
    println!("  copperpour --version     Print version");
    println!("  copperpour --help        This message");
    println!("\nCLIENTS:");
    println!("  claude (default)         Claude Code: skills, agents, hooks under ~/.claude");
    println!("  codex                    Codex CLI/desktop: skills under ~/.agents/skills");
    print_installer_presets();
}

#[cfg(test)]
mod cli_dispatch_tests {
    use super::*;

    fn cli(argv: &[&str]) -> Vec<String> {
        std::iter::once("copperpour")
            .chain(argv.iter().copied())
            .map(String::from)
            .collect()
    }

    /// The whole of #238: `copperpour init --help` ran the Claude installer and
    /// rewrote `~/.claude`, because the `init` arm was matched before the
    /// `--help` arm and `client_from_args` then discarded the `--help`.
    ///
    /// `uninstall --help` was the same code path. The reporter did not run it.
    #[test]
    fn subcommand_help_is_help_and_never_the_subcommand() {
        for name in [
            "init",
            "uninstall",
            "status",
            "skill",
            "hook",
            "transaction",
            "mcp-config",
        ] {
            for flag in ["--help", "-h"] {
                assert_eq!(
                    classify(&cli(&[name, flag])),
                    Cli::Help(Some(name)),
                    "copperpour {name} {flag}"
                );
            }
        }
    }

    /// Including when it trails other arguments, which is where a user who has
    /// half-written a command actually puts it.
    #[test]
    fn help_is_answered_wherever_it_appears() {
        assert_eq!(
            classify(&cli(&["init", "--client", "codex", "--help"])),
            Cli::Help(Some("init"))
        );
        assert_eq!(
            classify(&cli(&["--client", "codex", "--help"])),
            Cli::Help(None)
        );
        assert_eq!(
            classify(&cli(&[
                "transaction",
                "abandon",
                "dir",
                "id",
                "--force",
                "-h"
            ])),
            Cli::Help(Some("transaction"))
        );
    }

    #[test]
    fn the_subcommands_still_dispatch_without_a_help_flag() {
        assert_eq!(classify(&cli(&["init"])), Cli::Subcommand("init"));
        assert_eq!(
            classify(&cli(&["init", "--client", "codex"])),
            Cli::Subcommand("init")
        );
        assert_eq!(
            classify(&cli(&["skill", "copperpour"])),
            Cli::Subcommand("skill")
        );
        assert_eq!(
            classify(&cli(&["hook", "pre-pcb-ipc"])),
            Cli::Subcommand("hook")
        );
        assert_eq!(
            classify(&cli(&["transaction", "status", "dir"])),
            Cli::Subcommand("transaction")
        );
        assert_eq!(
            classify(&cli(&["mcp-config"])),
            Cli::Subcommand("mcp-config")
        );
        assert_eq!(classify(&cli(&["--version"])), Cli::Version);
        assert_eq!(classify(&cli(&["-V"])), Cli::Version);
        assert_eq!(classify(&cli(&["help"])), Cli::Help(None));
        assert_eq!(classify(&cli(&["help", "init"])), Cli::Help(Some("init")));
    }

    /// Everything else is a server launch, including the `--config` form the
    /// bundled `examples/*.json` tell users to write.
    #[test]
    fn anything_else_starts_the_server() {
        assert_eq!(classify(&cli(&[])), Cli::Server);
        assert_eq!(
            classify(&cli(&["--config", "C:/copperpour.json"])),
            Cli::Server
        );
        assert_eq!(classify(&cli(&["--client", "codex"])), Cli::Server);
    }

    #[test]
    fn server_options_accepts_config_and_stdio_and_rejects_repeated_flags() {
        let args = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_server_options(&args(&[])).unwrap(), (None, false));
        assert_eq!(
            parse_server_options(&args(&["--config", "a.toml"])).unwrap(),
            (Some(PathBuf::from("a.toml")), false)
        );
        assert_eq!(
            parse_server_options(&args(&["--client", "codex", "--config", "a.toml"])).unwrap(),
            (Some(PathBuf::from("a.toml")), false)
        );
        assert_eq!(
            parse_server_options(&args(&["--stdio", "--config", "a.toml"])).unwrap(),
            (Some(PathBuf::from("a.toml")), true)
        );
        assert_eq!(
            parse_server_options(&args(&["--config", "--stdio"])).unwrap(),
            (Some(PathBuf::from("--stdio")), false)
        );
        assert!(parse_server_options(&args(&["--stdio", "--stdio"])).is_err());
        assert!(parse_server_options(&args(&["--config"])).is_err());
        assert!(
            parse_server_options(&args(&["--config", "a.toml", "--config", "b.toml"])).is_err()
        );
    }
}
