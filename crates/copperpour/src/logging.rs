//! Process-wide stderr tracing setup that never panics on a closed or broken
//! stderr pipe (#1128).
//!
//! `tracing_subscriber::fmt::SubscriberBuilder` defaults to
//! `log_internal_errors(true)`, which reacts to a `BrokenPipe` error from
//! `std::io::stderr` by calling `eprintln!` — panicking on the same broken
//! pipe (`failed printing to stderr: Broken pipe (os error 32)`). Both the
//! standalone binary (`main.rs`) and the embedded KiCad plugin (`ffi.rs`)
//! initialize tracing through this module so neither can hit that panic.

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::{EnvFilter, fmt};

#[derive(Debug, PartialEq, Eq)]
struct RejectedFilter {
    source: &'static str,
    value: String,
    fallback: &'static str,
}

struct FilterBuild {
    filter: EnvFilter,
    rejected: Vec<RejectedFilter>,
}

/// Build an [`EnvFilter`] from `RUST_LOG` or `config_log_level` without calling
/// `EnvFilter::parse_lossy` (which invokes `eprintln!` on invalid directives).
fn build_env_filter(config_log_level: &str) -> FilterBuild {
    let env_value = std::env::var(EnvFilter::DEFAULT_ENV).ok();
    build_env_filter_from(env_value.as_deref(), config_log_level)
}

fn build_env_filter_from(rust_log: Option<&str>, config_log_level: &str) -> FilterBuild {
    let mut rejected = Vec::new();
    if let Some(value) = rust_log {
        match EnvFilter::try_new(value) {
            Ok(filter) => return FilterBuild { filter, rejected },
            Err(_) => rejected.push(RejectedFilter {
                source: EnvFilter::DEFAULT_ENV,
                value: value.to_string(),
                fallback: "config log_level",
            }),
        }
    }
    match EnvFilter::try_new(config_log_level) {
        Ok(filter) => FilterBuild { filter, rejected },
        Err(_) => {
            rejected.push(RejectedFilter {
                source: "log_level",
                value: config_log_level.to_string(),
                fallback: "\"info\"",
            });
            FilterBuild {
                filter: EnvFilter::default().add_directive(LevelFilter::INFO.into()),
                rejected,
            }
        }
    }
}

fn warn_rejected_filters(rejected: &[RejectedFilter]) {
    use std::io::Write;
    for entry in rejected {
        // Write directly to stderr rather than through tracing so an `error` or
        // `off` fallback filter cannot swallow the notice, while ignoring write
        // errors so a broken stderr pipe still never panics (#1128).
        let _ = writeln!(
            std::io::stderr(),
            "[copperpour] Ignoring invalid {} value {:?}; falling back to {}",
            entry.source,
            entry.value,
            entry.fallback
        );
    }
}

type StderrSubscriberBuilder = fmt::SubscriberBuilder<
    fmt::format::DefaultFields,
    fmt::format::Format,
    EnvFilter,
    fn() -> std::io::Stderr,
>;

fn stderr_subscriber_builder(
    config_log_level: &str,
) -> (StderrSubscriberBuilder, Vec<RejectedFilter>) {
    let built = build_env_filter(config_log_level);
    let builder = fmt::Subscriber::builder()
        .with_writer(std::io::stderr as fn() -> std::io::Stderr)
        .with_env_filter(built.filter)
        .log_internal_errors(false);
    (builder, built.rejected)
}

/// Initialize the global stderr tracing subscriber for the standalone binary.
#[allow(dead_code)] // Called from `main.rs` in the `copperpour` bin target.
pub fn init_stderr_tracing(config_log_level: &str) {
    let (builder, rejected) = stderr_subscriber_builder(config_log_level);
    builder.init();
    warn_rejected_filters(&rejected);
}

/// Best-effort global stderr tracing initialization for the embedded plugin.
/// Leaves any subscriber already installed by the host process intact.
#[allow(dead_code)] // Called from `ffi.rs` in the `copperpour_embedded` lib target.
pub fn try_init_stderr_tracing(config_log_level: &str) {
    let (builder, rejected) = stderr_subscriber_builder(config_log_level);
    if builder.try_init().is_ok() {
        warn_rejected_filters(&rejected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_env_filter_prefers_valid_rust_log_over_config() {
        let built = build_env_filter_from(Some("warn"), "debug");
        assert_eq!(built.filter.max_level_hint(), Some(LevelFilter::WARN));
        assert!(built.rejected.is_empty());
    }

    #[test]
    fn build_env_filter_falls_back_to_config_on_invalid_rust_log() {
        let built = build_env_filter_from(Some("not a valid directive = ["), "debug");
        assert_eq!(built.filter.max_level_hint(), Some(LevelFilter::DEBUG));
        assert_eq!(
            built.rejected,
            vec![RejectedFilter {
                source: "RUST_LOG",
                value: "not a valid directive = [".to_string(),
                fallback: "config log_level",
            }]
        );
    }

    #[test]
    fn build_env_filter_falls_back_to_info_on_invalid_config_level() {
        let built = build_env_filter_from(None, "debug,foo=[");
        assert_eq!(built.filter.max_level_hint(), Some(LevelFilter::INFO));
        assert_eq!(
            built.rejected,
            vec![RejectedFilter {
                source: "log_level",
                value: "debug,foo=[".to_string(),
                fallback: "\"info\"",
            }]
        );
    }
}
