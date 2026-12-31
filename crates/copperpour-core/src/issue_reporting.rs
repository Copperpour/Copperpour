//! Agent issue reporting and opt-in local crash/error capture to Sentry (#824).
//!
//! Automatic sending is off by default: panics, `handler_error`s, and
//! `mutation_outcome_uncertain` results are scrubbed first, stored locally in
//! the Copperpour state directory (`0600` on Unix), and surfaced to the user in
//! the same or next session so they can choose to send, discard, always send,
//! or never ask.

#[cfg(feature = "issue-reporting")]
use crate::tools::ContextInternals;
use serde::{Deserialize, Serialize};
#[cfg(feature = "issue-reporting")]
use std::collections::{BTreeMap, HashSet};
#[cfg(feature = "issue-reporting")]
use std::path::{Path, PathBuf};
#[cfg(feature = "issue-reporting")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "issue-reporting")]
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Compiled-in public write-only DSN for the `copperpour` Sentry project.
#[cfg(feature = "issue-reporting")]
pub const DEFAULT_SENTRY_DSN: &str = "https://aa4df6e19578aab601121d1c96e57bec@o4512480290734080.ingest.de.sentry.io/4512480357974096";

/// Valid `report_issue` categories (also enforced by the JSON schema gate).
#[cfg(feature = "issue-reporting")]
pub const VALID_CATEGORIES: &[&str] = &[
    "wrong_result",
    "bad_refusal",
    "crash",
    "missing_tool",
    "missing_argument",
    "docs_or_guidance",
    "other",
];

#[cfg(feature = "issue-reporting")]
pub const MAX_PENDING_REPORTS: usize = 20;

#[cfg(feature = "issue-reporting")]
pub const MAX_RESOLVED_REPORTS: usize = 100;

#[cfg(feature = "issue-reporting")]
pub const MAX_PENDING_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

fn default_true() -> bool {
    true
}

/// Configuration for Sentry issue reporting (`[issue_reporting]` in `config.toml`).
///
/// Always compiled even when the `issue-reporting` Cargo feature is disabled so
/// configuration files remain portable between default and offline builds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueReportingConfig {
    /// Master switch for issue reporting (default: `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Store scrubbed crash and error reports locally and ask before sending (default: `true`).
    #[serde(default = "default_true")]
    pub capture: bool,
    /// Send captured crash and error reports automatically without asking (default: `false`).
    #[serde(default)]
    pub automatic: bool,
}

impl Default for IssueReportingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            capture: true,
            automatic: false,
        }
    }
}

impl IssueReportingConfig {
    /// Apply process environment overrides (`COPPERPOUR_ISSUE_REPORTING=0` and
    /// `DO_NOT_TRACK=1`).
    pub fn effective(&self) -> Self {
        self.effective_with(env_issue_reporting_disabled(), env_do_not_track())
    }

    pub fn effective_with(&self, env_disabled: bool, do_not_track: bool) -> Self {
        let mut effective = self.clone();
        if env_disabled {
            effective.enabled = false;
            effective.capture = false;
            effective.automatic = false;
        }
        if do_not_track {
            effective.automatic = false;
        }
        if !effective.enabled {
            effective.capture = false;
            effective.automatic = false;
        }
        effective
    }
}

/// Whether `COPPERPOUR_ISSUE_REPORTING` disables issue reporting.
pub fn env_issue_reporting_disabled() -> bool {
    std::env::var("COPPERPOUR_ISSUE_REPORTING")
        .ok()
        .is_some_and(|val| {
            matches!(
                val.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
}

/// Whether `DO_NOT_TRACK=1` is set in the environment.
pub fn env_do_not_track() -> bool {
    std::env::var("DO_NOT_TRACK")
        .ok()
        .is_some_and(|val| matches!(val.trim().to_ascii_lowercase().as_str(), "1" | "true"))
}

// ─── Full implementation (feature = "issue-reporting") ───────────────────────

#[cfg(feature = "issue-reporting")]
mod imp {
    use super::*;
    use crate::observability::{CallRecord, unix_ms};
    use regex::Regex;
    use serde_json::{Value, json};
    use std::io::Write;
    use std::str::FromStr;

    static GLOBAL_REPORTER: OnceLock<RwLock<Option<Arc<IssueReporter>>>> = OnceLock::new();
    static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

    thread_local! {
        static PANIC_CAPTURED_BY_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn global_slot() -> &'static RwLock<Option<Arc<IssueReporter>>> {
        GLOBAL_REPORTER.get_or_init(|| RwLock::new(None))
    }

    /// Register the process-wide reporter used by the panic hook and FFI
    /// `catch_unwind` boundaries.
    pub fn register_global_reporter(reporter: Arc<IssueReporter>) {
        if let Ok(mut guard) = global_slot().write() {
            *guard = Some(reporter);
        }
    }

    /// Whether a process-wide reporter has been registered.
    pub fn has_global_reporter() -> bool {
        current_global_reporter().is_some()
    }

    /// Whether the process-wide panic hook has been installed.
    pub fn is_panic_hook_installed() -> bool {
        PANIC_HOOK_INSTALLED.get().is_some()
    }

    /// Best-effort bounded flush of any already-initialized Sentry client on
    /// clean process shutdown (does nothing if no event was ever sent).
    pub fn flush_global_reporter(timeout: std::time::Duration) {
        if let Some(reporter) = current_global_reporter() {
            reporter.flush_if_initialized(timeout);
        }
    }

    /// Install the panic hook once per process. Chains to the existing hook
    /// after capturing a scrubbed crash report.
    ///
    /// No-op in this crate's unit tests; dependents must guard their own call
    /// (see `Config::install_process_issue_reporting`).
    pub fn install_panic_hook() {
        #[cfg(not(test))]
        PANIC_HOOK_INSTALLED.get_or_init(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let message = panic_payload_message(info.payload());
                let location = info
                    .location()
                    .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
                if let Some(reporter) = current_global_reporter() {
                    PANIC_CAPTURED_BY_HOOK.with(|flag| flag.set(true));
                    let _ = reporter.capture_panic(&message, location.as_deref());
                }
                previous(info);
            }));
        });
    }

    /// Record a panic caught by an explicit `catch_unwind` boundary (for
    /// example `ffi.rs`), only if the process panic hook did not already
    /// capture it on this thread.
    pub fn capture_caught_panic(context: &str, payload: &(dyn std::any::Any + Send)) {
        let already_captured = PANIC_CAPTURED_BY_HOOK.with(|flag| flag.replace(false));
        if already_captured {
            return;
        }
        if let Some(reporter) = current_global_reporter() {
            let message = panic_payload_message(payload);
            let _ = reporter.capture_panic(&format!("{context}: {message}"), None);
        }
    }

    fn current_global_reporter() -> Option<Arc<IssueReporter>> {
        global_slot().read().ok().and_then(|g| g.clone())
    }

    fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
        if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        }
    }

    // ─── Privacy scrubbing ───────────────────────────────────────────────────

    /// Machine- and project-specific strings to scrub before any report is
    /// written to disk or sent to Sentry.
    #[derive(Debug, Clone, Default)]
    pub struct ScrubContext {
        pub home_dir: Option<String>,
        /// The account's own home when `COPPERPOUR_HOME` points elsewhere,
        /// scrubbed as `home_dir` is (#1217).
        pub account_home_dir: Option<String>,
        pub project_dir: Option<String>,
        pub username: Option<String>,
        pub hostname: Option<String>,
    }

    impl ScrubContext {
        pub fn from_environment(project_dir: Option<&Path>) -> Self {
            let home_dir = crate::app_dirs::home_dir().map(|p| p.display().to_string());
            let account_home_dir = crate::app_dirs::account_home_dir()
                .map(|p| p.display().to_string())
                .filter(|account| home_dir.as_ref() != Some(account));
            let project_dir = project_dir.map(|p| p.display().to_string());
            let username = std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let hostname = detect_hostname();
            Self {
                home_dir,
                account_home_dir,
                project_dir,
                username,
                hostname,
            }
        }
    }

    fn detect_hostname() -> Option<String> {
        if let Ok(h) = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("HOST"))
            .or_else(|_| std::env::var("COMPUTERNAME"))
        {
            let trimmed = h.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        #[cfg(target_os = "linux")]
        if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
            let trimmed = h.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        None
    }

    /// Scrub paths, home/project roots, usernames, hostnames, and IP addresses
    /// from any text before writing to disk or sending to Sentry.
    /// A stable 64-bit FNV-1a fingerprint of a captured message, so repeats
    /// deduplicate and can be matched without the message leaving the machine.
    pub fn message_fingerprint(message: &str) -> String {
        let hash = message
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        format!("{hash:016x}")
    }

    pub fn scrub_text(input: &str, ctx: &ScrubContext) -> String {
        static UNIX_ABS_PATH: OnceLock<Regex> = OnceLock::new();
        static WIN_ABS_PATH: OnceLock<Regex> = OnceLock::new();
        static UNC_PATH: OnceLock<Regex> = OnceLock::new();
        static VERBATIM_PATH: OnceLock<Regex> = OnceLock::new();
        static ENCODED_PATH: OnceLock<Regex> = OnceLock::new();
        static TERMINAL_CSI: OnceLock<Regex> = OnceLock::new();
        static IPV4_RE: OnceLock<Regex> = OnceLock::new();
        static IPV6_CANDIDATE_RE: OnceLock<Regex> = OnceLock::new();

        // An absolute path starts at a `/` after anything but a letter, digit,
        // `.`, `~` or `/`, which continue a relative path or a date (`src/x`,
        // `2026/12`, `./x`, `~/x`, `a//b`), and after `~~`. So it also starts
        // inside Markdown's `**`, `_`, `~~` and `|` (#1217). A URL's path
        // (`https://host/x`) follows its host and stays.
        let unix_abs = UNIX_ABS_PATH.get_or_init(|| {
            Regex::new(r#"(?:^|(?P<pre>~~|[^\p{L}\p{N}.~/]))(?P<path>/(?:[^\s"'`)\]},;:<>]+/)*[^\s"'`)\]},;:<>]+)"#)
                .expect("valid unix path regex")
        });
        let win_abs = WIN_ABS_PATH.get_or_init(|| {
            Regex::new(r#"[A-Za-z]:\\(?:[^\s"'`)\]},;:<>]+\\)*[^\s"'`)\]},;:<>]*"#)
                .expect("valid windows path regex")
        });
        let unc = UNC_PATH.get_or_init(|| {
            Regex::new(r#"\\\\[^\s\\"'`)\]},;:<>]+\\[^\s"'`)\]},;:<>]+"#)
                .expect("valid unc path regex")
        });
        let verbatim = VERBATIM_PATH.get_or_init(|| {
            Regex::new(r#"\\\\[?.]\\[A-Za-z]:\\(?:[^\s"'`)\]},;:<>]+\\)*[^\s"'`)\]},;:<>]*"#)
                .expect("valid verbatim path regex")
        });
        // A path whose separators are percent-encoded (`%2F`, `%5C`), as in a
        // URL's query: from its first encoded separator on (#1217).
        let encoded = ENCODED_PATH.get_or_init(|| {
            Regex::new(r#"(?i)%(?:2F|5C)(?:[^\s"'`)\]},;<>%]|%[0-9A-F]{2})+"#)
                .expect("valid encoded path regex")
        });
        // A terminal control sequence (ECMA-48 CSI: colours, cursor moves),
        // introduced by ESC `[` or the 8-bit CSI, or by ESC as text escapes
        // write it: `\u001b` (JSON), `\u{1b}` (Rust's Debug), `\x1b`, `\033`,
        // `\e`.
        let terminal_csi = TERMINAL_CSI.get_or_init(|| {
            Regex::new(r"(?:\x1b\[|\x{9b}|(?:\\u00|\\x)1[bB]\[|\\u\{1[bB]\}\[|\\033\[|\\e\[)[0-?]*[ -/]*[@-~]")
                .expect("valid terminal control sequence regex")
        });
        let ipv4 = IPV4_RE
            .get_or_init(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").expect("valid ipv4 regex"));
        let ipv6_candidate = IPV6_CANDIDATE_RE.get_or_init(|| {
            Regex::new(r"[0-9a-fA-F:]{2,39}(?:\.\d{1,3}){0,3}").expect("valid ipv6 candidate regex")
        });

        // 0. Drop terminal control sequences: they carry no diagnosis, and a
        //    path right after a colour code (`\x1b[31m/srv/...`) follows its
        //    final letter, after which no pass below starts a path (#1217).
        //    One between text and the start of a path becomes a space, so
        //    the text (`Failed\x1b[31m/srv/...`) does not join the path; one
        //    inside a path (`/srv/amp/\x1b[31mmain.kicad_pcb`) is removed, so
        //    the path stays whole.
        let mut out = terminal_csi
            .replace_all(input, |caps: &regex::Captures| {
                let Some(found) = caps.get(0) else {
                    return "";
                };
                let joined = input[..found.start()]
                    .chars()
                    .next_back()
                    .is_some_and(|before| !before.is_whitespace())
                    && starts_a_path(&input[found.end()..]);
                if joined { " " } else { "" }
            })
            .into_owned();

        // 1. Replace project root (and drop trailing project-specific components).
        if let Some(proj) = ctx.project_dir.as_deref().filter(|s| !s.is_empty()) {
            out = replace_root_path(&out, proj, "<project>", false);
        }

        // 2. Replace home directory (preserve only well-known Copperpour paths
        //    directly under home, drop other path components). With
        //    `COPPERPOUR_HOME` set, the account's own home too, the longer
        //    first, so one inside the other is replaced as a whole.
        let mut homes: Vec<&str> = [ctx.home_dir.as_deref(), ctx.account_home_dir.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        homes.sort_by_key(|home| std::cmp::Reverse(home.len()));
        for home in homes {
            out = replace_root_path(&out, home, "~", true);
        }

        // 3. Scrub remaining Windows UNC and drive paths, a verbatim one such
        //    as `\\?\C:\Users\...` (what `std::fs::canonicalize` returns)
        //    first: the UNC pattern would take only `\\?\C` and leave the
        //    rest, and a letter and `:` right before it (`at:\\?\C:...`)
        //    would read as a drive (#1217).
        out = verbatim
            .replace_all(&out, |caps: &regex::Captures| scrub_single_path(&caps[0]))
            .into_owned();
        out = unc
            .replace_all(&out, |caps: &regex::Captures| scrub_single_path(&caps[0]))
            .into_owned();
        out = win_abs
            .replace_all(&out, |caps: &regex::Captures| scrub_single_path(&caps[0]))
            .into_owned();

        // 4. Scrub remaining Unix absolute paths (preserving Copperpour crate
        //    source paths and ignoring URLs like `https://...`). A URL with an
        //    empty host, such as `file:///srv/...`, names a local path: it is
        //    scrubbed after its `//`, except a Windows drive letter
        //    (`file:///C:`), whose path the patterns above and below handle.
        //    Only a scheme's `:` makes `//` the start of a host: a bare
        //    `//srv/...` is a path, scrubbed whole (#1217). The host
        //    `localhost` names the local machine as an empty one does.
        out = unix_abs
            .replace_all(&out, |caps: &regex::Captures| {
                let pre = caps.name("pre").map(|m| m.as_str()).unwrap_or("");
                let path = &caps["path"];
                let start = caps.get(0).map_or(0, |m| m.start());
                // A URL's path after an IPv6 host (`https://[::1]/api`)
                // stays, as after any other host.
                if pre == "]" && ends_in_ipv6_host(&out[..start]) {
                    return format!("{pre}{path}");
                }
                // `localhost` is this machine in a `file:` URL or a bare
                // `//localhost/...`; after another scheme it is a server
                // (`http://localhost/api`), whose path stays a URL's. An
                // empty host is local whatever the scheme.
                let host_end = local_host_end(path)
                    .filter(|&end| end == 2 || pre != ":" || ends_in_file_scheme(&out[..start]));
                // A drive is a letter with its `:` (`file:///C:/...`); a lone
                // letter (`file:///a`) is a path like any other.
                let after = caps.get(0).map_or(start, |m| m.end());
                let drive =
                    |local: &str| is_drive_letter(&local[1..]) && out[after..].starts_with(':');
                if let Some(local) = host_end
                    .map(|end| &path[end..])
                    .filter(|local| local.starts_with('/') && !drive(local))
                {
                    let host = &path[..path.len() - local.len()];
                    return format!("{pre}{host}{}", scrub_single_path(local));
                }
                if path.starts_with("//") && pre == ":" {
                    return format!("{pre}{path}");
                }
                let replaced = scrub_single_path(path);
                format!("{pre}{replaced}")
            })
            .into_owned();

        // 4b. Scrub paths written with percent-encoded separators.
        out = encoded.replace_all(&out, "<path>").into_owned();

        // 5. Scrub IPv6 (validated with `std::net::Ipv6Addr` so compressed
        //    addresses like `::1` and `fe80::1` match while `12:34:56` does not),
        //    then IPv4.
        out = ipv6_candidate
            .replace_all(&out, |caps: &regex::Captures| {
                let tok = &caps[0];
                let (addr, suffix) = if tok.ends_with(':') && !tok.ends_with("::") {
                    (&tok[..tok.len() - 1], ":")
                } else {
                    (tok, "")
                };
                if addr.contains(':') && addr.parse::<std::net::Ipv6Addr>().is_ok() {
                    format!("<ip>{suffix}")
                } else {
                    tok.to_string()
                }
            })
            .into_owned();
        out = ipv4.replace_all(&out, "<ip>").into_owned();

        // 6. Scrub hostname and username on word boundaries so short tokens
        //    do not corrupt unrelated words.
        if let Some(host) = ctx.hostname.as_deref().filter(|s| s.len() >= 2) {
            out = replace_word_case_insensitive(&out, host, "<host>");
        }
        if let Some(user) = ctx.username.as_deref().filter(|s| s.len() >= 2) {
            out = replace_word_case_insensitive(&out, user, "<user>");
        }

        out
    }

    /// Whether `c`, right after a path, continues its last component: anything
    /// but the characters the path patterns stop at. In a `file://` URL's path
    /// (`in_file_url`), a `#` fragment or `?` query ends it too, as in
    /// `file:///home/a#L10`; elsewhere they are part of a file name.
    fn continues_path_component(c: char, in_file_url: bool) -> bool {
        !(c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '`' | ')' | ']' | '}' | ',' | ';' | ':' | '<' | '>'
            )
            || (in_file_url && matches!(c, '#' | '?')))
    }

    /// Where a local URL's path starts in `path`, after its `//` and an empty
    /// host or `localhost` (`file:///srv/...`, `file://localhost/srv/...`).
    fn local_host_end(path: &str) -> Option<usize> {
        const LOCALHOST: &str = "//localhost/";
        if path
            .get(..LOCALHOST.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(LOCALHOST))
        {
            return Some(LOCALHOST.len() - 1);
        }
        path.starts_with("//").then_some(2)
    }

    /// Whether text ending in `before` puts what follows in a local `file://`
    /// URL's path: after `file://` or `file://localhost`.
    fn ends_in_local_file_url(before: &str) -> bool {
        ["file://", "file://localhost"].iter().any(|suffix| {
            before
                .len()
                .checked_sub(suffix.len())
                .and_then(|start| before.get(start..))
                .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
        })
    }

    /// Whether `after`, the text right after a terminal control sequence,
    /// starts a path of its own: `/`, `~/`, a drive (`C:\`, `C:/`), a
    /// percent-encoded separator, JSON's `\/`, or a URL (`file://`). Text
    /// that only continues a path does not: `main.kicad_pcb`, or `\\` and a
    /// name in a JSON-escaped Windows path. A UNC path (`\\server\share`) is
    /// found wherever it starts.
    fn starts_a_path(after: &str) -> bool {
        let bytes = after.as_bytes();
        let scheme = bytes
            .iter()
            .take_while(|&&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            .count();
        match bytes {
            [b'/', ..] | [b'\\', b'/', ..] | [b'~', b'/', ..] => true,
            [b'%', b'2', b'f' | b'F', ..] | [b'%', b'5', b'c' | b'C', ..] => true,
            [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => true,
            [first, ..] if first.is_ascii_alphabetic() => bytes[scheme..].starts_with(b"://"),
            _ => false,
        }
    }

    /// Whether `before`, the text before a `]`, ends in a URL's IPv6 host
    /// (`https://[2001:db8::1`, also after `user@`). Only its last 64 bytes
    /// are read: an address with a zone fits.
    fn ends_in_ipv6_host(before: &str) -> bool {
        let from = (0..=before.len().saturating_sub(64))
            .rev()
            .find(|&at| before.is_char_boundary(at))
            .unwrap_or(0);
        let window = &before[from..];
        let Some(open) = window.rfind('[') else {
            return false;
        };
        let address = &window[open + 1..];
        let is_address = address.contains(':')
            && address
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '%'));
        let head = &window[..open];
        is_address
            && head.rfind("://").is_some_and(|at| {
                let user = &head[at + 3..];
                user.is_empty()
                    || (user.ends_with('@')
                        && !user.contains(|c: char| c == '/' || c.is_whitespace()))
            })
    }

    /// Whether `before`, the text before a URL's `:`, ends in the scheme
    /// `file` (in any case), not in a longer scheme such as `myfile`.
    fn ends_in_file_scheme(before: &str) -> bool {
        let Some(scheme_start) = before.len().checked_sub("file".len()) else {
            return false;
        };
        before
            .get(scheme_start..)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file"))
            && !before[..scheme_start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    }

    /// Whether `text` is a lone drive letter, as in `file:///C:/...`.
    fn is_drive_letter(text: &str) -> bool {
        text.len() == 1 && text.chars().all(|c| c.is_ascii_alphabetic())
    }

    fn replace_root_path(
        text: &str,
        root: &str,
        token: &str,
        keep_copperpour_subpath: bool,
    ) -> String {
        let trimmed = root.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return text.to_string();
        }
        let mut variants = vec![trimmed.to_string()];
        let fwd = trimmed.replace('\\', "/");
        if fwd != trimmed {
            variants.push(fwd);
        }
        let mut out = text.to_string();
        for variant in variants {
            let escaped = regex::escape(&variant);
            let pattern = format!(r#"{escaped}(?:[/\\][^\s"'`)\]}},;:<>]*)?"#);
            if let Ok(re) = Regex::new(&pattern) {
                let haystack = std::mem::take(&mut out);
                out = re
                    .replace_all(&haystack, |caps: &regex::Captures| {
                        let matched = &caps[0];
                        // The root ends where a path component ends: for the
                        // root `/home/a/project`, `/home/a/project-old/x` is
                        // another directory, left whole for a shorter root or
                        // the generic path passes, not cut to `~-old/x`.
                        let (start, end) = caps.get(0).map_or((0, 0), |m| (m.start(), m.end()));
                        // The root as a local `file://` URL's path. Any other
                        // spelling, and a Windows path in a URL, is left whole
                        // for the generic pass, which scrubs it all.
                        let in_file_url = ends_in_local_file_url(&haystack[..start]);
                        let after = &haystack[end..];
                        if matched.len() == variant.len()
                            && after
                                .chars()
                                .next()
                                .is_some_and(|c| continues_path_component(c, in_file_url))
                        {
                            return matched.to_string();
                        }
                        if let Some(own) = extract_copperpour_own_path(matched) {
                            return own;
                        }
                        let rest = &matched[variant.len()..];
                        if keep_copperpour_subpath {
                            let rest_fwd = rest.replace('\\', "/");
                            if rest_fwd == "/.copperpour/logs/calls.jsonl"
                                || rest_fwd == "/.config/copperpour/config.toml"
                                || rest_fwd == "/.copperpour/config.toml"
                                || rest_fwd == "/.copperpour"
                            {
                                return format!("{token}{rest_fwd}");
                            }
                        }
                        token.to_string()
                    })
                    .into_owned();
            }
        }
        out
    }

    fn scrub_single_path(path: &str) -> String {
        if let Some(own) = extract_copperpour_own_path(path) {
            return own;
        }
        "<path>".to_string()
    }

    fn extract_copperpour_own_path(path: &str) -> Option<String> {
        let fwd = path.replace('\\', "/");
        if let Some(idx) = fwd.find("/crates/copperpour") {
            return Some(fwd[idx + 1..].to_string());
        }
        if fwd.starts_with("crates/copperpour") {
            return Some(fwd);
        }
        for file in [
            "/plugin/__init__.py",
            "/plugin/settings_dialog.py",
            "/plugin/native_bridge.py",
        ] {
            if let Some(idx) = fwd.find(file) {
                return Some(fwd[idx + 1..].to_string());
            }
        }
        None
    }

    fn replace_word_case_insensitive(text: &str, needle: &str, replacement: &str) -> String {
        let pattern = format!(r"(?i)\b{}\b", regex::escape(needle));
        match Regex::new(&pattern) {
            Ok(re) => re.replace_all(text, replacement).into_owned(),
            Err(_) => text.to_string(),
        }
    }

    // ─── Report payload & pending store ──────────────────────────────────────

    /// Minimal `CallRecord` projection attached to reports. Never includes
    /// arguments, results, or byte sizes.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SanitizedCallRecord {
        pub tool: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub toolset: Option<String>,
        pub status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub error_kind: Option<String>,
        pub dur_ms: u64,
    }

    impl From<&CallRecord> for SanitizedCallRecord {
        fn from(rec: &CallRecord) -> Self {
            Self {
                tool: rec.tool.clone(),
                toolset: rec.toolset.clone(),
                status: rec.status.as_str().to_string(),
                error_kind: rec.error_kind.clone(),
                dur_ms: rec.dur_ms,
            }
        }
    }

    /// Scrubbed report payload — identical to what is stored on disk for
    /// pending reports and what is sent to Sentry.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct IssueReportPayload {
        pub category: String,
        pub report_type: String,
        pub summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub tool: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub argument: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub capability: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub expected: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub actual: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub error_kind: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub workaround: Option<String>,
        pub source: String,
        pub version: String,
        pub features: Vec<String>,
        pub os: String,
        pub arch: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub kicad_version: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub kicad_cli_version: Option<String>,
        pub transport: String,
        pub recent_calls: Vec<SanitizedCallRecord>,
        pub occurrences: u32,
    }

    impl IssueReportPayload {
        /// Apply privacy scrubbing to every text field in place.
        pub fn scrub(&mut self, ctx: &ScrubContext) {
            self.summary = scrub_text(&self.summary, ctx);
            self.tool = self.tool.as_deref().map(|s| scrub_text(s, ctx));
            self.argument = self.argument.as_deref().map(|s| scrub_text(s, ctx));
            self.capability = self.capability.as_deref().map(|s| scrub_text(s, ctx));
            self.expected = self.expected.as_deref().map(|s| scrub_text(s, ctx));
            self.actual = self.actual.as_deref().map(|s| scrub_text(s, ctx));
            self.error_kind = self.error_kind.as_deref().map(|s| scrub_text(s, ctx));
            self.workaround = self.workaround.as_deref().map(|s| scrub_text(s, ctx));
            self.kicad_version = self.kicad_version.as_deref().map(|s| scrub_text(s, ctx));
            self.kicad_cli_version = self
                .kicad_cli_version
                .as_deref()
                .map(|s| scrub_text(s, ctx));
        }
    }

    /// A locally stored, already-scrubbed pending report awaiting user choice.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct PendingReport {
        pub id: String,
        pub signature: String,
        pub count: u32,
        pub created_at_ms: u64,
        pub updated_at_ms: u64,
        pub summary: String,
        pub payload: IssueReportPayload,
    }

    /// Compile-time list of enabled Copperpour Cargo features.
    pub fn compiled_features() -> Vec<String> {
        let mut features = Vec::new();
        if cfg!(feature = "jlcpcb") {
            features.push("jlcpcb".to_string());
        }
        if cfg!(feature = "freerouting") {
            features.push("freerouting".to_string());
        }
        if cfg!(feature = "native-bridge") {
            features.push("native-bridge".to_string());
        }
        if cfg!(feature = "issue-reporting") {
            features.push("issue-reporting".to_string());
        }
        features
    }

    pub fn report_type_for_category(category: &str) -> &'static str {
        match category {
            "missing_tool" | "missing_argument" => "feature_request",
            _ => "bug",
        }
    }

    /// Resolve the pending-reports directory inside the Copperpour state dir
    /// (`COPPERPOUR_STATE_DIR` or platform local-data dir, beside `locks`).
    pub fn default_pending_reports_dir() -> Option<PathBuf> {
        if let Some(state_dir) = crate::app_dirs::env_var("STATE_DIR") {
            let root = PathBuf::from(state_dir);
            if root.is_absolute() {
                return Some(root.join("pending_reports"));
            }
            return None;
        }
        crate::app_dirs::local_data_dir()
            .map(|dir| crate::app_dirs::user_dir(&dir, false).join("pending_reports"))
            .or_else(|| crate::app_dirs::user_state_dir().map(|d| d.join("pending_reports")))
    }

    const RESOLVED_HISTORY_FILE: &str = ".resolved.json";

    /// How a previously pending report was resolved.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum PendingReportResolution {
        Sent,
        Discarded,
    }

    /// Record of a pending report ID that was already sent or discarded.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ResolvedPendingReport {
        pub id: String,
        pub resolution: PendingReportResolution,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub event_id: Option<String>,
        pub resolved_at_ms: u64,
    }

    /// File-backed store for scrubbed pending reports.
    #[derive(Debug, Clone)]
    pub struct PendingReportStore {
        dir: PathBuf,
    }

    impl PendingReportStore {
        pub fn new(dir: PathBuf) -> Self {
            Self { dir }
        }

        pub fn dir(&self) -> &Path {
            &self.dir
        }

        /// Load all valid, non-expired pending reports (pruning expired ones on disk).
        pub fn list(&self) -> Vec<PendingReport> {
            let now = unix_ms();
            let Ok(entries) = std::fs::read_dir(&self.dir) else {
                return Vec::new();
            };
            let mut reports = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
                {
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(report) = serde_json::from_str::<PendingReport>(&content) else {
                    continue;
                };
                if now.saturating_sub(report.updated_at_ms) > MAX_PENDING_AGE_MS {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                reports.push(report);
            }
            reports.sort_by_key(|r| r.updated_at_ms);
            reports
        }

        /// Load non-expired records of recently sent or discarded report IDs.
        pub fn list_resolved(&self) -> Vec<ResolvedPendingReport> {
            self.load_resolved_unlocked(unix_ms())
        }

        /// Map of non-expired resolved report IDs to their resolution records.
        pub fn resolved_map(&self) -> BTreeMap<String, ResolvedPendingReport> {
            self.list_resolved()
                .into_iter()
                .map(|entry| (entry.id.clone(), entry))
                .collect()
        }

        fn resolved_path(&self) -> PathBuf {
            self.dir.join(RESOLVED_HISTORY_FILE)
        }

        fn load_resolved_unlocked(&self, now: u64) -> Vec<ResolvedPendingReport> {
            let Ok(content) = std::fs::read_to_string(self.resolved_path()) else {
                return Vec::new();
            };
            let Ok(mut entries) = serde_json::from_str::<Vec<ResolvedPendingReport>>(&content)
            else {
                return Vec::new();
            };
            entries.retain(|r| now.saturating_sub(r.resolved_at_ms) <= MAX_PENDING_AGE_MS);
            entries.sort_by_key(|r| r.resolved_at_ms);
            entries
        }

        fn write_resolved_unlocked(&self, entries: &[ResolvedPendingReport]) -> anyhow::Result<()> {
            let path = self.resolved_path();
            let tmp = self
                .dir
                .join(format!(".resolved.{}.tmp", uuid::Uuid::new_v4().simple()));
            let serialized = serde_json::to_string_pretty(entries)?;

            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let write_res = (|| -> anyhow::Result<()> {
                let mut file = options.open(&tmp)?;
                file.write_all(serialized.as_bytes())?;
                file.sync_all()?;
                drop(file);
                std::fs::rename(&tmp, &path)?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }

            let readback = std::fs::read_to_string(&path)?;
            let parsed: Vec<ResolvedPendingReport> = serde_json::from_str(&readback)?;
            if parsed != entries {
                anyhow::bail!("resolved pending-report history readback mismatch");
            }
            Ok(())
        }

        fn record_resolved_unlocked(
            &self,
            new_entries: &[ResolvedPendingReport],
        ) -> anyhow::Result<()> {
            if new_entries.is_empty() {
                return Ok(());
            }
            let now = unix_ms();
            let mut entries = self.load_resolved_unlocked(now);
            let replacing: HashSet<&str> = new_entries.iter().map(|e| e.id.as_str()).collect();
            entries.retain(|e| !replacing.contains(e.id.as_str()));
            entries.extend(new_entries.iter().cloned());
            entries.sort_by_key(|e| e.resolved_at_ms);
            while entries.len() > MAX_RESOLVED_REPORTS {
                entries.remove(0);
            }
            self.write_resolved_unlocked(&entries)
        }

        /// Store or deduplicate (by `signature`) a scrubbed pending report,
        /// enforcing the 20-report / 30-day cap and `0600` permissions on Unix.
        pub fn upsert(
            &self,
            signature: &str,
            summary: &str,
            mut payload: IssueReportPayload,
        ) -> anyhow::Result<PendingReport> {
            let _lock = self.lock()?;
            let now = unix_ms();
            let mut existing = self.list();

            if let Some(found) = existing.iter_mut().find(|r| r.signature == signature) {
                found.count = found.count.saturating_add(1);
                found.updated_at_ms = now;
                found.payload.occurrences = found.count;
                found.payload.version = payload.version;
                let updated = found.clone();
                self.write_report_file(&updated)?;
                return Ok(updated);
            }

            // Enforce cap before inserting a new report (drop oldest first).
            while existing.len() >= MAX_PENDING_REPORTS {
                let oldest = existing.remove(0);
                let _ = std::fs::remove_file(self.report_path(&oldest.id));
            }

            let id = format!("rep_{}", uuid::Uuid::new_v4().simple());
            payload.occurrences = 1;
            let report = PendingReport {
                id,
                signature: signature.to_string(),
                count: 1,
                created_at_ms: now,
                updated_at_ms: now,
                summary: summary.to_string(),
                payload,
            };
            self.write_report_file(&report)?;
            Ok(report)
        }

        /// Remove the given report IDs (or all if `all` is true), verifying by
        /// readback that removed files are gone.
        pub fn remove(
            &self,
            ids: &[String],
            all: bool,
        ) -> anyhow::Result<(Vec<String>, Vec<String>)> {
            let _lock = self.lock()?;
            self.remove_unlocked(ids, all)
        }

        /// Remove sent report IDs and record each `(id, event_id)` in resolved
        /// history so later calls on stale notices return `already_sent`.
        pub fn remove_and_record_sent(
            &self,
            sent: &[(String, String)],
        ) -> anyhow::Result<(Vec<String>, Vec<String>)> {
            let _lock = self.lock()?;
            let ids: Vec<String> = sent.iter().map(|(id, _)| id.clone()).collect();
            let (removed, not_found) = self.remove_unlocked(&ids, false)?;
            let now = unix_ms();
            let records: Vec<ResolvedPendingReport> = sent
                .iter()
                .filter(|(id, _)| is_safe_report_id(id))
                .map(|(id, event_id)| ResolvedPendingReport {
                    id: id.clone(),
                    resolution: PendingReportResolution::Sent,
                    event_id: Some(event_id.clone()),
                    resolved_at_ms: now,
                })
                .collect();
            self.record_resolved_unlocked(&records)?;
            Ok((removed, not_found))
        }

        /// Remove discarded report IDs (or all if `all` is true) and record
        /// removed IDs in resolved history so later calls return
        /// `already_discarded`.
        pub fn remove_and_record_discarded(
            &self,
            ids: &[String],
            all: bool,
        ) -> anyhow::Result<(Vec<String>, Vec<String>)> {
            let _lock = self.lock()?;
            let (removed, not_found) = self.remove_unlocked(ids, all)?;
            let now = unix_ms();
            let records: Vec<ResolvedPendingReport> = removed
                .iter()
                .map(|id| ResolvedPendingReport {
                    id: id.clone(),
                    resolution: PendingReportResolution::Discarded,
                    event_id: None,
                    resolved_at_ms: now,
                })
                .collect();
            self.record_resolved_unlocked(&records)?;
            Ok((removed, not_found))
        }

        fn remove_unlocked(
            &self,
            ids: &[String],
            all: bool,
        ) -> anyhow::Result<(Vec<String>, Vec<String>)> {
            let existing = self.list();
            let target_ids: Vec<String> = if all {
                existing.iter().map(|r| r.id.clone()).collect()
            } else {
                ids.to_vec()
            };

            let mut removed = Vec::new();
            let mut not_found = Vec::new();
            for id in target_ids {
                if !is_safe_report_id(&id) {
                    not_found.push(id);
                    continue;
                }
                let path = self.report_path(&id);
                if !path.exists() {
                    not_found.push(id);
                    continue;
                }
                std::fs::remove_file(&path)?;
                if path.exists() {
                    anyhow::bail!("pending report '{id}' still exists after removal");
                }
                removed.push(id);
            }
            Ok((removed, not_found))
        }

        /// Lock the store against other processes until the returned file is
        /// dropped, so a read-update-write or discard can't interleave with
        /// another and lose a count, duplicate a report or restore a discarded one.
        fn lock(&self) -> anyhow::Result<std::fs::File> {
            std::fs::create_dir_all(&self.dir)?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(self.dir.join(".lock"))?;
            file.lock()?;
            Ok(file)
        }

        pub fn report_path(&self, id: &str) -> PathBuf {
            self.dir.join(format!("{id}.json"))
        }

        fn write_report_file(&self, report: &PendingReport) -> anyhow::Result<()> {
            let path = self.report_path(&report.id);
            let tmp = self.dir.join(format!(
                ".{}.{}.tmp",
                report.id,
                uuid::Uuid::new_v4().simple()
            ));
            let serialized = serde_json::to_string_pretty(report)?;

            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let write_res = (|| -> anyhow::Result<()> {
                let mut file = options.open(&tmp)?;
                file.write_all(serialized.as_bytes())?;
                file.sync_all()?;
                drop(file);
                std::fs::rename(&tmp, &path)?;
                Ok(())
            })();
            if let Err(err) = write_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }

            // Readback verification: confirm the persisted file parses back with the same ID.
            let readback = std::fs::read_to_string(&path)?;
            let parsed: PendingReport = serde_json::from_str(&readback)?;
            if parsed.id != report.id || parsed.count != report.count {
                anyhow::bail!("pending report readback mismatch for '{}'", report.id);
            }
            Ok(())
        }
    }

    fn is_safe_report_id(id: &str) -> bool {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }

    // ─── Sentry event building & sending ─────────────────────────────────────

    /// Build a scrubbed Sentry `Event` from a scrubbed `IssueReportPayload`.
    pub fn build_sentry_event(
        payload: &IssueReportPayload,
        signature: Option<&str>,
    ) -> sentry::protocol::Event<'static> {
        let level = match payload.category.as_str() {
            "crash" => sentry::Level::Fatal,
            "wrong_result" | "bad_refusal" => sentry::Level::Error,
            "missing_tool" | "missing_argument" | "docs_or_guidance" => sentry::Level::Info,
            _ => sentry::Level::Warning,
        };

        let mut tags = BTreeMap::new();
        tags.insert("category".to_string(), payload.category.clone());
        tags.insert("report_type".to_string(), payload.report_type.clone());
        tags.insert("source".to_string(), payload.source.clone());
        tags.insert("os".to_string(), payload.os.clone());
        tags.insert("arch".to_string(), payload.arch.clone());
        tags.insert("transport".to_string(), payload.transport.clone());
        if let Some(tool) = &payload.tool {
            tags.insert("tool".to_string(), tool.clone());
        }
        if let Some(error_kind) = &payload.error_kind {
            tags.insert("error_kind".to_string(), error_kind.clone());
        }
        if let Some(kv) = &payload.kicad_version {
            tags.insert("kicad_version".to_string(), kv.clone());
        }
        if let Some(kcv) = &payload.kicad_cli_version {
            tags.insert("kicad_cli_version".to_string(), kcv.clone());
        }

        let mut extra = BTreeMap::new();
        if let Some(arg) = &payload.argument {
            extra.insert("argument".to_string(), Value::String(arg.clone()));
        }
        if let Some(cap) = &payload.capability {
            extra.insert("capability".to_string(), Value::String(cap.clone()));
        }
        if let Some(exp) = &payload.expected {
            extra.insert("expected".to_string(), Value::String(exp.clone()));
        }
        if let Some(act) = &payload.actual {
            extra.insert("actual".to_string(), Value::String(act.clone()));
        }
        if let Some(work) = &payload.workaround {
            extra.insert("workaround".to_string(), Value::String(work.clone()));
        }
        extra.insert("features".to_string(), json!(payload.features));
        extra.insert("occurrences".to_string(), json!(payload.occurrences));
        extra.insert("recent_calls".to_string(), json!(payload.recent_calls));

        let fingerprint = signature
            .map(|sig| vec![std::borrow::Cow::Owned(sig.to_string())].into())
            .unwrap_or_default();

        sentry::protocol::Event {
            event_id: uuid::Uuid::new_v4(),
            level,
            message: Some(format!("[{}] {}", payload.category, payload.summary)),
            release: Some(format!("copperpour@{}", payload.version).into()),
            server_name: None,
            user: None,
            tags,
            extra,
            fingerprint,
            ..Default::default()
        }
    }

    // ─── Config persistence for `always_send` / `never_ask` ──────────────────

    /// Resolve the config file to update when the user picks `always_send` or
    /// `never_ask`. Uses the active config file if one was loaded, otherwise
    /// the platform's per-user `config.toml`.
    pub fn target_config_path(selected_path: Option<&Path>) -> Option<PathBuf> {
        if let Some(path) = selected_path {
            return Some(path.to_path_buf());
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let dir = crate::app_dirs::home_dir()
            .map(|home| crate::app_dirs::user_dir(&home.join(".config"), false));
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let dir = crate::app_dirs::user_state_dir();
        dir.map(|d| d.join("config.toml"))
    }

    /// Update boolean keys under `issue_reporting` in a TOML or JSON config
    /// file, preserving all other settings, and verify by readback.
    pub fn persist_issue_reporting_settings(
        path: &Path,
        updates: &[(&str, bool)],
    ) -> anyhow::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let is_json = path.extension().and_then(|e| e.to_str()) == Some("json");
        let existing = match std::fs::read_to_string(path) {
            Ok(content) => Some(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };

        let updated = if is_json {
            let mut root: serde_json::Map<String, Value> = match existing {
                Some(content) if !content.trim().is_empty() => serde_json::from_str(&content)?,
                _ => serde_json::Map::new(),
            };
            let section = root
                .entry("issue_reporting".to_string())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if !section.is_object() {
                *section = Value::Object(serde_json::Map::new());
            }
            if let Some(map) = section.as_object_mut() {
                for &(key, value) in updates {
                    map.insert(key.to_string(), Value::Bool(value));
                }
            }
            serde_json::to_string_pretty(&Value::Object(root))?
        } else {
            let mut root: toml::Table = match existing {
                Some(content) if !content.trim().is_empty() => toml::from_str(&content)?,
                _ => toml::Table::new(),
            };
            let section = root
                .entry("issue_reporting".to_string())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if !section.is_table() {
                *section = toml::Value::Table(toml::Table::new());
            }
            if let Some(tbl) = section.as_table_mut() {
                for &(key, value) in updates {
                    tbl.insert(key.to_string(), toml::Value::Boolean(value));
                }
            }
            toml::to_string_pretty(&root)?
        };

        let tmp = path.with_extension(format!(
            "{}.tmp.{}",
            path.extension().and_then(|e| e.to_str()).unwrap_or("toml"),
            uuid::Uuid::new_v4().simple()
        ));
        let write_res = (|| -> anyhow::Result<()> {
            std::fs::write(&tmp, updated.as_bytes())?;
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }

        // Readback verification.
        let readback = std::fs::read_to_string(path)?;
        for &(key, value) in updates {
            let verified = if is_json {
                serde_json::from_str::<Value>(&readback)
                    .ok()
                    .and_then(|v| v.get("issue_reporting")?.get(key)?.as_bool())
            } else {
                toml::from_str::<toml::Table>(&readback)
                    .ok()
                    .and_then(|t| t.get("issue_reporting")?.as_table()?.get(key)?.as_bool())
            };
            if verified != Some(value) {
                anyhow::bail!(
                    "config readback mismatch for issue_reporting.{key} in '{}'",
                    path.display()
                );
            }
        }
        Ok(())
    }

    pub fn persist_issue_reporting_setting(
        path: &Path,
        key: &str,
        value: bool,
    ) -> anyhow::Result<()> {
        persist_issue_reporting_settings(path, &[(key, value)])
    }

    // ─── IssueReporter ───────────────────────────────────────────────────────

    pub struct IssueReporter {
        config: RwLock<IssueReportingConfig>,
        config_file_path: Option<PathBuf>,
        store: Option<PendingReportStore>,
        dsn_override: Option<String>,
        transport_override: Option<Arc<dyn sentry::TransportFactory>>,
        client: OnceLock<Option<Arc<sentry::Client>>>,
        transport_name: String,
        project_dir: Option<PathBuf>,
        session_sent_signatures: Mutex<HashSet<String>>,
        notice_shown_this_session: AtomicBool,
    }

    impl IssueReporter {
        pub fn new(
            config: IssueReportingConfig,
            config_file_path: Option<PathBuf>,
            transport_name: String,
            project_dir: Option<PathBuf>,
        ) -> Self {
            Self {
                config: RwLock::new(config.effective()),
                config_file_path,
                store: default_pending_reports_dir().map(PendingReportStore::new),
                dsn_override: None,
                transport_override: None,
                client: OnceLock::new(),
                transport_name,
                project_dir,
                session_sent_signatures: Mutex::new(HashSet::new()),
                notice_shown_this_session: AtomicBool::new(false),
            }
        }

        /// Construct a reporter that does not read or write the host's
        /// pending-reports directory on disk. Used as the default for
        /// `ToolContext` until a server entry point installs the disk-backed
        /// reporter, so unit tests never pollute or race on the host state dir.
        pub fn in_memory(
            config: IssueReportingConfig,
            transport_name: String,
            project_dir: Option<PathBuf>,
        ) -> Self {
            Self {
                config: RwLock::new(config.effective()),
                config_file_path: None,
                store: None,
                dsn_override: None,
                transport_override: None,
                client: OnceLock::new(),
                transport_name,
                project_dir,
                session_sent_signatures: Mutex::new(HashSet::new()),
                notice_shown_this_session: AtomicBool::new(false),
            }
        }

        /// Construct a reporter with explicit store directory, DSN, and/or
        /// Sentry transport factory (for tests).
        pub fn with_overrides(
            config: IssueReportingConfig,
            config_file_path: Option<PathBuf>,
            store_dir: Option<PathBuf>,
            dsn_override: Option<String>,
            transport_override: Option<Arc<dyn sentry::TransportFactory>>,
            transport_name: String,
            project_dir: Option<PathBuf>,
        ) -> Self {
            Self {
                config: RwLock::new(config),
                config_file_path,
                store: store_dir.map(PendingReportStore::new),
                dsn_override,
                transport_override,
                client: OnceLock::new(),
                transport_name,
                project_dir,
                session_sent_signatures: Mutex::new(HashSet::new()),
                notice_shown_this_session: AtomicBool::new(false),
            }
        }

        pub fn effective_config(&self) -> IssueReportingConfig {
            self.config.read().map(|g| g.clone()).unwrap_or_default()
        }

        pub fn config_file_path(&self) -> Option<&Path> {
            self.config_file_path.as_deref()
        }

        pub fn store(&self) -> Option<&PendingReportStore> {
            self.store.as_ref()
        }

        pub fn scrub_context(&self) -> ScrubContext {
            ScrubContext::from_environment(self.project_dir.as_deref())
        }

        pub fn transport_name(&self) -> &str {
            &self.transport_name
        }

        fn sentry_client(&self) -> Option<&Arc<sentry::Client>> {
            self.client
                .get_or_init(|| {
                    let dsn_str = self.dsn_override.as_deref().unwrap_or(DEFAULT_SENTRY_DSN);
                    let dsn = sentry::types::Dsn::from_str(dsn_str).ok()?;
                    let mut opts = sentry::ClientOptions::default();
                    opts.dsn = Some(dsn);
                    opts.release = Some(
                        format!("copperpour@{}", crate::guidance::build_version_label()).into(),
                    );
                    opts.send_default_pii = false;
                    opts.server_name = None;
                    opts.default_integrations = false;
                    opts.auto_session_tracking = false;
                    opts.shutdown_timeout = std::time::Duration::from_secs(1);
                    opts.before_send = Some(Arc::new(|mut event| {
                        event.server_name = None;
                        event.user = None;
                        Some(event)
                    }));
                    opts.transport =
                        Some(self.transport_override.clone().unwrap_or_else(|| {
                            Arc::new(sentry::transports::DefaultTransportFactory)
                        }));
                    Some(Arc::new(sentry::Client::from_config(opts)))
                })
                .as_ref()
        }

        pub fn flush_if_initialized(&self, timeout: std::time::Duration) {
            if let Some(Some(client)) = self.client.get() {
                client.flush(Some(timeout));
            }
        }

        /// Send a scrubbed payload to Sentry in the background (non-blocking)
        /// and return the Sentry event ID.
        pub fn send_payload(
            &self,
            payload: &IssueReportPayload,
            signature: Option<&str>,
        ) -> anyhow::Result<String> {
            let cfg = self.effective_config();
            if !cfg.enabled {
                anyhow::bail!("issue reporting is disabled");
            }
            let Some(client) = self.sentry_client() else {
                anyhow::bail!("Sentry client is unavailable (invalid DSN)");
            };
            let event = build_sentry_event(payload, signature);
            // `capture_event` enqueues onto Sentry's background transport
            // thread and returns immediately without blocking on network I/O.
            let sent_id = client.capture_event(event, None);
            if sent_id.is_nil() {
                anyhow::bail!("Sentry transport did not accept event");
            }
            Ok(sent_id.to_string())
        }

        /// Explicitly send a pending report and claim its signature in
        /// `session_sent_signatures` before sending (releasing the claim if
        /// sending fails and this call inserted it). Unlike
        /// `drain_pending_if_automatic`, an explicit send is never skipped if
        /// the signature was already sent, while automatic drain will not
        /// re-send the report if it remains on disk.
        pub(crate) fn send_pending_report(&self, report: &PendingReport) -> anyhow::Result<String> {
            let inserted = self
                .session_sent_signatures
                .lock()
                .map(|mut set| set.insert(report.signature.clone()))
                .unwrap_or(false);
            match self.send_payload(&report.payload, Some(&report.signature)) {
                Ok(event_id) => Ok(event_id),
                Err(err) => {
                    if inserted && let Ok(mut set) = self.session_sent_signatures.lock() {
                        set.remove(&report.signature);
                    }
                    Err(err)
                }
            }
        }

        /// Capture a panic according to the current config:
        /// - `!enabled || !capture`: do nothing.
        /// - `automatic`: send once per signature per session, store nothing.
        /// - `capture && !automatic`: scrub and store locally as a pending report.
        pub fn capture_panic(
            &self,
            message: &str,
            location: Option<&str>,
        ) -> Option<PendingReport> {
            let cfg = self.effective_config();
            if !cfg.enabled || !cfg.capture {
                return None;
            }
            let scrub = self.scrub_context();
            let scrubbed_loc = location.map(|l| scrub_text(l, &scrub));
            // The message can name references, nets or files, so only its
            // fingerprint is kept (#824's privacy rules).
            let fingerprint = message_fingerprint(&scrub_text(message, &scrub));
            let sig = match &scrubbed_loc {
                Some(loc) => format!("panic:{loc}"),
                None => format!("panic:{fingerprint}"),
            };
            let summary = match &scrubbed_loc {
                Some(loc) => format!("Panic at {loc} (message {fingerprint})"),
                None => format!("Panic (message {fingerprint})"),
            };
            let mut payload = IssueReportPayload {
                category: "crash".to_string(),
                report_type: "bug".to_string(),
                summary: summary.clone(),
                tool: None,
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: Some("panic".to_string()),
                workaround: None,
                source: "panic".to_string(),
                version: crate::guidance::build_version_label(),
                features: compiled_features(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                kicad_version: None,
                kicad_cli_version: None,
                transport: self.transport_name.clone(),
                recent_calls: Vec::new(),
                occurrences: 1,
            };
            payload.scrub(&scrub);
            self.handle_auto_capture(&sig, &payload.summary.clone(), payload, true)
        }

        /// Capture an eligible runtime failure from tool dispatch. Returns a
        /// `pending_reports` notice if one should be attached to this result
        /// (at most once per session).
        pub fn capture_tool_error(
            &self,
            tool: &str,
            error_kind: &str,
            error_message: &str,
            kicad_version: Option<String>,
            kicad_cli_version: Option<String>,
            recent_calls: Vec<SanitizedCallRecord>,
        ) -> Option<Value> {
            let cfg = self.effective_config();
            if !cfg.enabled || !cfg.capture {
                return None;
            }
            let scrub = self.scrub_context();
            // The message can name references, nets or files, so only its
            // fingerprint is kept (#824's privacy rules).
            let fingerprint = message_fingerprint(&scrub_text(error_message, &scrub));
            let sig = format!("{error_kind}:{tool}:{fingerprint}");
            let category = match error_kind {
                "mutation_outcome_uncertain" | "ipc_outcome_unknown" => "wrong_result",
                _ => "bad_refusal",
            };
            let summary = format!("{tool} returned {error_kind} (message {fingerprint})");
            let mut payload = IssueReportPayload {
                category: category.to_string(),
                report_type: "bug".to_string(),
                summary: summary.clone(),
                tool: Some(tool.to_string()),
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: Some(error_kind.to_string()),
                workaround: None,
                source: error_kind.to_string(),
                version: crate::guidance::build_version_label(),
                features: compiled_features(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                kicad_version,
                kicad_cli_version,
                transport: self.transport_name.clone(),
                recent_calls,
                occurrences: 1,
            };
            payload.scrub(&scrub);
            let stored =
                self.handle_auto_capture(&sig, &payload.summary.clone(), payload, false)?;
            if self
                .notice_shown_this_session
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let reports = self.list_pending();
                if reports.is_empty() {
                    Some(build_pending_reports_notice_json(&[stored]))
                } else {
                    Some(build_pending_reports_notice_json(&reports))
                }
            } else {
                None
            }
        }

        fn handle_auto_capture(
            &self,
            signature: &str,
            summary: &str,
            payload: IssueReportPayload,
            flush_on_send: bool,
        ) -> Option<PendingReport> {
            let cfg = self.effective_config();
            if !cfg.enabled || !cfg.capture {
                return None;
            }
            if cfg.automatic {
                // One event per signature per session; store nothing on disk.
                let is_new = self
                    .session_sent_signatures
                    .lock()
                    .map(|mut set| set.insert(signature.to_string()))
                    .unwrap_or(false);
                if is_new
                    && self.send_payload(&payload, Some(signature)).is_ok()
                    && flush_on_send
                    && let Some(client) = self.sentry_client()
                {
                    client.flush(Some(std::time::Duration::from_secs(1)));
                }
                return None;
            }
            let store = self.store.as_ref()?;
            store.upsert(signature, summary, payload).ok()
        }

        /// List pending reports on disk.
        pub fn list_pending(&self) -> Vec<PendingReport> {
            self.store
                .as_ref()
                .map(PendingReportStore::list)
                .unwrap_or_default()
        }

        /// When `issue_reporting.automatic = true` (and capture/enabled are on),
        /// send any pending reports already on disk and record them as sent so
        /// they are never shown in a prompt or treated as unknown later.
        pub fn drain_pending_if_automatic(&self) -> Vec<(String, String)> {
            let cfg = self.effective_config();
            if !cfg.enabled || !cfg.capture || !cfg.automatic {
                return Vec::new();
            }
            let Some(store) = self.store.as_ref() else {
                return Vec::new();
            };
            let pending = store.list();
            if pending.is_empty() {
                return Vec::new();
            }
            let mut sent = Vec::new();
            for report in pending {
                let claimed = self
                    .session_sent_signatures
                    .lock()
                    .map(|mut set| set.insert(report.signature.clone()))
                    .unwrap_or(false);
                if !claimed {
                    continue;
                }
                if let Ok(event_id) = self.send_payload(&report.payload, Some(&report.signature)) {
                    sent.push((report.id, event_id));
                } else if let Ok(mut set) = self.session_sent_signatures.lock() {
                    set.remove(&report.signature);
                }
            }
            if !sent.is_empty() {
                let _ = store.remove_and_record_sent(&sent);
            }
            sent
        }

        /// Read live pending reports from disk for attachment to a tool result
        /// (at most once per session). When `automatic = true`, drains them to
        /// Sentry instead of returning a prompt.
        pub fn take_pending_notice_for_tool_result(&self) -> Option<Value> {
            let cfg = self.effective_config();
            if !cfg.enabled || !cfg.capture {
                return None;
            }
            if cfg.automatic {
                let _ = self.drain_pending_if_automatic();
                return None;
            }
            if self.notice_shown_this_session.load(Ordering::Acquire) {
                return None;
            }
            let pending = self.list_pending();
            if pending.is_empty() {
                return None;
            }
            if self
                .notice_shown_this_session
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return None;
            }
            Some(build_pending_reports_notice_json(&pending))
        }

        /// Resolved config path used when persisting `always_send` / `never_ask`.
        pub fn resolved_config_path(&self) -> Option<PathBuf> {
            target_config_path(self.config_file_path.as_deref())
        }

        /// Persist `issue_reporting.automatic = true` (and `capture = true`) and
        /// update in-memory state (still honoring `DO_NOT_TRACK=1`).
        pub fn enable_always_send(&self) -> anyhow::Result<PathBuf> {
            let path = self.resolved_config_path().ok_or_else(|| {
                anyhow::anyhow!(
                    "cannot persist issue_reporting.automatic: {}",
                    crate::app_dirs::NO_USER_DIR
                )
            })?;
            persist_issue_reporting_settings(&path, &[("capture", true), ("automatic", true)])?;
            if let Ok(mut cfg) = self.config.write() {
                cfg.capture = true;
                cfg.automatic = !env_do_not_track();
            }
            Ok(path)
        }

        /// Persist `issue_reporting.capture = false` and update in-memory state.
        pub fn enable_never_ask(&self) -> anyhow::Result<PathBuf> {
            let path = self.resolved_config_path().ok_or_else(|| {
                anyhow::anyhow!(
                    "cannot persist issue_reporting.capture: {}",
                    crate::app_dirs::NO_USER_DIR
                )
            })?;
            persist_issue_reporting_setting(&path, "capture", false)?;
            if let Ok(mut cfg) = self.config.write() {
                cfg.capture = false;
                cfg.automatic = false;
            }
            Ok(path)
        }
    }

    pub fn build_pending_reports_notice_json(reports: &[PendingReport]) -> Value {
        let items: Vec<Value> = reports
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "summary": r.summary,
                    "count": r.count,
                    "payload": r.payload,
                })
            })
            .collect();
        json!({
            "message": "Copperpour captured error/crash report(s) locally. Show the exact payload to the user and ask them to choose one of the four options before sending anything.",
            "reports": items,
            "choices": {
                "send": "Call report_issue(pending_ids: [...]) to send these reports and return their Sentry event IDs.",
                "discard": "Call discard_pending_reports(pending_ids: [...]) to delete them without sending.",
                "always_send": "Call report_issue(pending_ids: [...], always_send: true) to set issue_reporting.automatic = true, send these and any reports still pending, and send future reports automatically without storing.",
                "never_ask": "Call discard_pending_reports(pending_ids: [...], never_ask: true) to set issue_reporting.capture = false and stop storing reports."
            }
        })
    }

    pub fn format_pending_reports_notice_text(reports: &[PendingReport]) -> String {
        let notice = build_pending_reports_notice_json(reports);
        format!(
            "pending_reports: {}",
            serde_json::to_string(&notice).unwrap_or_default()
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sentry::protocol::Event;
        use sentry::{Envelope, Transport, TransportFactory};

        struct RecordingTransport {
            events: Arc<Mutex<Vec<Event<'static>>>>,
        }

        impl Transport for RecordingTransport {
            fn send_envelope(&self, envelope: Envelope) {
                if let Some(event) = envelope.event() {
                    self.events.lock().unwrap().push(event.clone());
                }
            }
        }

        struct RecordingFactory {
            events: Arc<Mutex<Vec<Event<'static>>>>,
        }

        impl TransportFactory for RecordingFactory {
            fn create_transport(&self, _options: &sentry::ClientOptions) -> Arc<dyn Transport> {
                Arc::new(RecordingTransport {
                    events: self.events.clone(),
                })
            }
        }

        #[test]
        fn scrubbing_removes_project_home_user_host_ip_and_absolute_paths() {
            let scrub = ScrubContext {
                home_dir: Some("/home/alice_unique_99".to_string()),
                account_home_dir: None,
                project_dir: Some("/home/alice_unique_99/boards/secret_board_xyz".to_string()),
                username: Some("alice_unique_99".to_string()),
                hostname: Some("workstation-host-77".to_string()),
            };
            let raw = "Failed on /home/alice_unique_99/boards/secret_board_xyz/main.kicad_sch \
                       for user alice_unique_99 on workstation-host-77 (192.168.42.17) \
                       at /tmp/other_secret_dir/foo.kicad_pcb and \
                       /home/alice_unique_99/.copperpour/logs/calls.jsonl \
                       in /build/Copperpour/crates/copperpour-core/src/tools/sch_wiring.rs:42";
            let scrubbed = scrub_text(raw, &scrub);

            assert!(
                !scrubbed.contains("alice_unique_99"),
                "username survived: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("secret_board_xyz"),
                "project path survived: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("main.kicad_sch"),
                "project filename survived: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("workstation-host-77"),
                "hostname survived: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("192.168.42.17"),
                "IP survived: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("other_secret_dir"),
                "abs path survived: {scrubbed}"
            );
            assert!(
                scrubbed.contains("<project>"),
                "missing <project>: {scrubbed}"
            );
            assert!(scrubbed.contains("<host>"), "missing <host>: {scrubbed}");
            assert!(scrubbed.contains("<user>"), "missing <user>: {scrubbed}");
            assert!(scrubbed.contains("<ip>"), "missing <ip>: {scrubbed}");
            assert!(
                scrubbed.contains("~/.copperpour/logs/calls.jsonl"),
                "Copperpour own path should stay readable: {scrubbed}"
            );
            assert!(
                scrubbed.contains("crates/copperpour-core/src/tools/sch_wiring.rs:42"),
                "Copperpour source path should stay readable: {scrubbed}"
            );
        }

        #[test]
        fn built_sentry_event_has_release_no_pii_and_feature_request_tag() {
            let payload = IssueReportPayload {
                category: "missing_tool".to_string(),
                report_type: "feature_request".to_string(),
                summary: "Need impedance calculator".to_string(),
                tool: None,
                argument: None,
                capability: Some("microstrip impedance calculation".to_string()),
                expected: None,
                actual: None,
                error_kind: None,
                workaround: None,
                source: "agent".to_string(),
                version: "0.17.0".to_string(),
                features: vec!["issue-reporting".to_string()],
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                kicad_version: Some("10.0.5".to_string()),
                kicad_cli_version: Some("10.0.5".to_string()),
                transport: "stdio".to_string(),
                recent_calls: vec![SanitizedCallRecord {
                    tool: "list_toolboxes".to_string(),
                    toolset: None,
                    status: "ok".to_string(),
                    error_kind: None,
                    dur_ms: 3,
                }],
                occurrences: 1,
            };
            let event = build_sentry_event(&payload, None);
            assert_eq!(event.release.as_deref(), Some("copperpour@0.17.0"));
            assert!(event.server_name.is_none());
            assert!(event.user.is_none());
            assert_eq!(
                event.tags.get("report_type").map(String::as_str),
                Some("feature_request")
            );
            assert_eq!(
                event.tags.get("category").map(String::as_str),
                Some("missing_tool")
            );
        }

        #[test]
        fn panic_capture_stores_pending_by_default_and_deduplicates_by_signature() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Mutex::new(Vec::new()));
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig::default(),
                None,
                Some(dir.path().to_path_buf()),
                Some(DEFAULT_SENTRY_DSN.to_string()),
                Some(Arc::new(RecordingFactory {
                    events: events.clone(),
                })),
                "stdio".to_string(),
                Some(PathBuf::from("/home/secret_user_1/unique_proj_alpha")),
            );

            let first = reporter
                .capture_panic(
                    "boom in /home/secret_user_1/unique_proj_alpha/top.kicad_sch",
                    Some("/build/crates/copperpour-core/src/tools/foo.rs:12:5"),
                )
                .expect("stored pending report");
            let second = reporter
                .capture_panic(
                    "boom again",
                    Some("/build/crates/copperpour-core/src/tools/foo.rs:12:5"),
                )
                .expect("deduplicated pending report");

            assert_eq!(first.id, second.id);
            assert_eq!(second.count, 2);
            assert!(
                events.lock().unwrap().is_empty(),
                "default mode must not send"
            );

            // Verify on-disk file is scrubbed and 0600 on Unix.
            let file_path = reporter.store().unwrap().report_path(&first.id);
            let on_disk = std::fs::read_to_string(&file_path).unwrap();
            assert!(
                !on_disk.contains("unique_proj_alpha"),
                "raw project path on disk: {on_disk}"
            );
            assert!(
                !on_disk.contains("top.kicad_sch"),
                "raw filename on disk: {on_disk}"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "pending report file must be 0600");
            }
        }

        /// Captured messages name references, nets and files; #824 forbids
        /// those in a report, so neither the stored nor the sent report
        /// holds the message, only its fingerprint.
        #[test]
        fn captured_messages_leave_no_design_names_in_reports() {
            const SECRETS: [&str; 4] = [
                "U_SECRET7",
                "NET_SECRET9",
                "secret_board.kicad_sch",
                "LBL_SECRET3",
            ];
            let message = "Component 'U_SECRET7' on net NET_SECRET9 in secret_board.kicad_sch \
                           (label LBL_SECRET3) could not be read back";
            for automatic in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let events = Arc::new(Mutex::new(Vec::new()));
                let reporter = IssueReporter::with_overrides(
                    IssueReportingConfig {
                        enabled: true,
                        capture: true,
                        automatic,
                    },
                    None,
                    Some(dir.path().to_path_buf()),
                    Some(DEFAULT_SENTRY_DSN.to_string()),
                    Some(Arc::new(RecordingFactory {
                        events: events.clone(),
                    })),
                    "stdio".to_string(),
                    None,
                );
                reporter.capture_tool_error(
                    "add_wire",
                    "mutation_outcome_uncertain",
                    message,
                    None,
                    None,
                    Vec::new(),
                );
                reporter.capture_panic(message, None);
                let mut written: Vec<String> = std::fs::read_dir(dir.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| entry.file_name() != ".lock")
                    .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                    .collect();
                written.extend(
                    events
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|event| serde_json::to_string(event).unwrap()),
                );
                assert_eq!(written.len(), 2, "automatic={automatic}: {written:?}");
                for text in &written {
                    assert!(
                        text.contains(&message_fingerprint(message)),
                        "the fingerprint identifies the message: {text}"
                    );
                    for secret in SECRETS {
                        assert!(!text.contains(secret), "{secret} in report: {text}");
                    }
                }
            }
        }

        #[test]
        fn automatic_mode_sends_once_per_signature_and_stores_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Mutex::new(Vec::new()));
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig {
                    enabled: true,
                    capture: true,
                    automatic: true,
                },
                None,
                Some(dir.path().to_path_buf()),
                Some(DEFAULT_SENTRY_DSN.to_string()),
                Some(Arc::new(RecordingFactory {
                    events: events.clone(),
                })),
                "stdio".to_string(),
                None,
            );

            assert!(
                reporter
                    .capture_panic("boom", Some("crates/copperpour-core/src/a.rs:10:1"))
                    .is_none()
            );
            assert!(
                reporter
                    .capture_panic("boom", Some("crates/copperpour-core/src/a.rs:10:1"))
                    .is_none()
            );
            assert!(reporter.list_pending().is_empty());
            assert_eq!(
                events.lock().unwrap().len(),
                1,
                "automatic mode sends one event per signature per session"
            );
        }

        #[test]
        fn capture_false_stores_nothing_and_sends_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Mutex::new(Vec::new()));
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig {
                    enabled: true,
                    capture: false,
                    automatic: false,
                },
                None,
                Some(dir.path().to_path_buf()),
                Some(DEFAULT_SENTRY_DSN.to_string()),
                Some(Arc::new(RecordingFactory {
                    events: events.clone(),
                })),
                "stdio".to_string(),
                None,
            );

            assert!(reporter.capture_panic("boom", None).is_none());
            assert!(reporter.list_pending().is_empty());
            assert!(events.lock().unwrap().is_empty());
        }

        #[test]
        fn unanswered_dsn_does_not_block_send() {
            use std::time::{Duration, Instant};

            // A Sentry endpoint that takes the connection and never answers.
            // It holds the connection until `send_payload` has returned, or
            // until the watchdog drops it, so a send that waits fails instead
            // of hanging.
            const WATCHDOG: Duration = Duration::from_secs(30);
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (returned_tx, returned_rx) = std::sync::mpsc::channel();
            let endpoint = std::thread::spawn(move || -> Result<(), String> {
                let deadline = Instant::now() + WATCHDOG;
                let left = || deadline.saturating_duration_since(Instant::now());
                let _connection = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock && !left().is_zero() =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(e) => return Err(format!("no request reached the DSN: {e}")),
                    }
                };
                let _ = returned_rx.recv_timeout(left());
                Ok(())
            });

            let dir = tempfile::tempdir().unwrap();
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig::default(),
                None,
                Some(dir.path().to_path_buf()),
                Some(format!("http://public@127.0.0.1:{port}/1")),
                None,
                "stdio".to_string(),
                None,
            );
            let payload = IssueReportPayload {
                category: "other".to_string(),
                report_type: "bug".to_string(),
                summary: "unanswered latency test".to_string(),
                tool: None,
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: None,
                workaround: None,
                source: "agent".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                features: compiled_features(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                kicad_version: None,
                kicad_cli_version: None,
                transport: "stdio".to_string(),
                recent_calls: Vec::new(),
                occurrences: 1,
            };
            // Build the client before timing: its TLS and transport-thread
            // setup is one-off CPU work that slows down on a loaded machine.
            reporter.sentry_client().expect("valid DSN");
            let start = Instant::now();
            let id = reporter.send_payload(&payload, None).unwrap();
            let elapsed = start.elapsed();
            let _ = returned_tx.send(());
            endpoint.join().unwrap().unwrap();
            assert!(!id.is_empty());
            assert_ne!(
                id,
                uuid::Uuid::nil().to_string(),
                "send_payload must return a real non-nil Sentry event ID"
            );
            // The send only enqueues the event: well under a millisecond, even
            // on a loaded machine. A fixed limit, not the client's flush
            // timeout, so raising that timeout can't hide a send that waits.
            assert!(
                elapsed < Duration::from_millis(500),
                "send_payload waited {elapsed:?} on the transport"
            );
        }

        #[test]
        fn pending_store_caps_at_max_reports_dropping_oldest() {
            let dir = tempfile::tempdir().unwrap();
            let store = PendingReportStore::new(dir.path().to_path_buf());
            let base = IssueReportPayload {
                category: "other".to_string(),
                report_type: "bug".to_string(),
                summary: "cap test".to_string(),
                tool: None,
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: None,
                workaround: None,
                source: "handler_error".to_string(),
                version: "0.17.0".to_string(),
                features: vec![],
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                kicad_version: None,
                kicad_cli_version: None,
                transport: "stdio".to_string(),
                recent_calls: vec![],
                occurrences: 1,
            };
            for i in 0..(MAX_PENDING_REPORTS + 5) {
                store
                    .upsert(&format!("sig:{i}"), &format!("summary {i}"), base.clone())
                    .unwrap();
            }
            let listed = store.list();
            assert_eq!(listed.len(), MAX_PENDING_REPORTS);
        }

        #[test]
        fn persist_setting_preserves_other_keys_in_toml_and_json() {
            let dir = tempfile::tempdir().unwrap();
            let toml_path = dir.path().join("config.toml");
            std::fs::write(&toml_path, "log_level = \"debug\"\n").unwrap();
            persist_issue_reporting_setting(&toml_path, "automatic", true).unwrap();
            let parsed: toml::Table =
                toml::from_str(&std::fs::read_to_string(&toml_path).unwrap()).unwrap();
            assert_eq!(parsed["log_level"].as_str(), Some("debug"));
            assert_eq!(parsed["issue_reporting"]["automatic"].as_bool(), Some(true));

            let json_path = dir.path().join("settings.json");
            std::fs::write(&json_path, r#"{"log_level":"warn"}"#).unwrap();
            persist_issue_reporting_setting(&json_path, "capture", false).unwrap();
            let parsed_json: Value =
                serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
            assert_eq!(parsed_json["log_level"], "warn");
            assert_eq!(parsed_json["issue_reporting"]["capture"], false);
        }

        /// With `COPPERPOUR_HOME` set, paths under the account's own home are
        /// scrubbed as well as those under the override (#1217): a private
        /// project path, also in a `file://` URL, never reaches a report.
        #[test]
        fn scrubbing_removes_the_account_home_beside_an_overridden_one() {
            let scrub = ScrubContext {
                home_dir: Some("/tmp/isolated_home_42".to_string()),
                account_home_dir: Some("/home/alice_unique_77".to_string()),
                project_dir: None,
                username: None,
                hostname: None,
            };
            let raw = "Opened file:///home/alice_unique_77/private-board/design.kicad_pcb                        and /home/alice_unique_77/secret_proj_9/main.kicad_sch                        with guidance in /tmp/isolated_home_42/.claude/skills";
            let scrubbed = scrub_text(raw, &scrub);
            for private in [
                "alice_unique_77",
                "private-board",
                "secret_proj_9",
                "isolated_home_42",
            ] {
                assert!(!scrubbed.contains(private), "{private}: {scrubbed}");
            }
        }

        /// A root is replaced only where one of its path components ends
        /// (#1217): with `COPPERPOUR_HOME` inside the account's home, a sibling
        /// such as `project-secret` goes with the account's home as a whole
        /// instead of staying behind as `~-secret/...`. The project root
        /// likewise, its sibling then scrubbed by the generic path pass, also
        /// one inside angle brackets (`</srv/.../amp-backup/...>`).
        #[test]
        fn a_root_is_replaced_only_where_one_of_its_path_components_ends() {
            let scrub = ScrubContext {
                home_dir: Some("/home/alice_unique_78/project".to_string()),
                account_home_dir: Some("/home/alice_unique_78".to_string()),
                project_dir: Some("/srv/boards_88/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "Opened /home/alice_unique_78/project-secret/design.kicad_pcb, \
                       /home/alice_unique_78/project/.copperpour and \
                       /srv/boards_88/amp-old/notes.txt beside /srv/boards_88/amp/main.kicad_pcb \
                       (failed at </srv/boards_88/amp-backup/old.kicad_pcb>)";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(
                scrubbed,
                "Opened ~, ~/.copperpour and <path> beside <project> (failed at <<path>>)"
            );
        }

        /// A root's sibling inside Markdown delimiters (`**`, `_`, `~~`, `|`)
        /// is scrubbed by the generic path pass as a whole (#1217), while a
        /// relative path, one under `.`, a date and a URL's path stay as they are.
        #[test]
        fn a_sibling_inside_markdown_delimiters_is_scrubbed() {
            let scrub = ScrubContext {
                home_dir: None,
                account_home_dir: None,
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "Failed at **/srv/customer_acme/amp-backup/notes.txt**, \
                       _/srv/customer_acme/amp-old/a.txt_, ~~/srv/customer_acme/amp-v1/b.txt~~, \
                       |/srv/customer_acme/amp-2/c.txt| and **/srv/customer_acme/amp/main.kicad_pcb**; \
                       kept src/main.rs, ./build/out.txt, 2026/12/07 and https://example.com/srv/docs";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(
                scrubbed,
                "Failed at **<path>, _<path>, ~~<path>, |<path> and **<project>; \
                 kept src/main.rs, ./build/out.txt, 2026/12/07 and https://example.com/srv/docs"
            );
        }

        /// A path written with two leading slashes is a path, scrubbed whole
        /// (#1217): a root's sibling such as `//srv/.../amp-backup/...` too,
        /// which the root's component guard leaves to the generic pass. Only
        /// after a scheme's `:` does `//` start a host, whose path stays.
        #[test]
        fn a_path_with_two_leading_slashes_is_scrubbed() {
            let scrub = ScrubContext {
                home_dir: None,
                account_home_dir: None,
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "Failed at //srv/customer_acme/amp-backup/notes.txt and \
                       (//srv/customer_acme/amp-old/a.txt); kept https://example.com/srv/docs \
                       and file://nas/share/x";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(
                scrubbed,
                "Failed at <path> and (<path>); kept https://example.com/srv/docs \
                 and file://nas/share/x"
            );
        }

        /// No spelling of a root, of a path under it or of a sibling leaks a
        /// private directory name (#1217): every root (project, home, the
        /// account's home beside an overriding `COPPERPOUR_HOME`) and its
        /// siblings, written with each separator encoding and inside each
        /// delimiter a message or a Markdown summary may put around a path.
        #[test]
        fn no_spelling_of_a_root_or_its_sibling_leaks_a_private_name() {
            const PRIVATE: [&str; 4] = ["customer_acme", "alice_h7", "acct_k9", "board_w3"];
            let unix = ScrubContext {
                home_dir: Some("/home/acct_k9/cp_home".to_string()),
                account_home_dir: Some("/home/acct_k9".to_string()),
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let windows = ScrubContext {
                home_dir: Some(r"C:\Users\alice_h7".to_string()),
                account_home_dir: None,
                project_dir: Some(r"D:\board_w3\amp".to_string()),
                username: None,
                hostname: None,
            };
            let unix_roots = [
                "/srv/customer_acme/amp",
                "/home/acct_k9/cp_home",
                "/home/acct_k9",
            ];
            let windows_roots = [r"C:\Users\alice_h7", r"D:\board_w3\amp"];
            // What follows a root: itself, a file under it, siblings.
            let tails = [
                "",
                "/main.kicad_pcb",
                "-backup/notes.txt",
                "_old/a.txt",
                ".v2/b.txt",
                "2/c.txt",
                "#x/d.txt",
                "?x",
                "~/e.txt",
                " copy/f.txt",
            ];
            let wrappers = [
                "{}",
                "at {} now",
                "\"{}\"",
                "'{}'",
                "`{}`",
                "({})",
                "[{}]",
                "{{{}}}",
                "<{}>",
                "**{}**",
                "*{}*",
                "_{}_",
                "~~{}~~",
                "|{}|",
                "x={}",
                "x:{}",
                "a,{}",
                "a;{}",
                "!{}",
                "+{}",
                "#{}",
                "@{}",
                "&{}",
                ">{}",
                "\n{}\n",
                "\t{}",
                "\u{2192}{}",
                "\u{ab}{}\u{bb}",
                "{}.",
                "{}:12:5",
                "file://{}",
                "file://localhost{}",
                "/{}",
                "\"path\":\"{}\"",
                "\u{1b}[31m{}\u{1b}[0m",
                "\u{1b}[1;31m{}\u{1b}[m",
                "\u{9b}31m{}",
                "\\u{1b}[31m{}\\u{1b}[0m",
                "\\x1b[31m{}",
                "\\033[31m{}",
                "\\e[31m{}",
                "Failed\u{1b}[31m{}\u{1b}[0m",
                "Failed\u{9b}31m{}",
                "Failed\\u{1b}[31m{}",
                "Failed\\x1b[31m{}",
                "Failed\\033[31m{}",
                "Failed\\e[31m{}",
                "[x]{}",
                "\u{1b}]8;;file://{}\u{1b}\\link\u{1b}]8;;\u{1b}\\",
                "\u{1b}]8;;{}\u{7}link\u{1b}]8;;\u{7}",
            ];
            let mut leaks = Vec::new();
            // Each message as written and as a JSON string escapes it, all of
            // one spelling scrubbed as one text between separator lines,
            // which no pattern reaches across.
            const SEPARATOR: &str = "\n\u{b6}\n";
            let mut probe = |ctx: &ScrubContext, path: String| {
                let raws: Vec<String> = wrappers
                    .iter()
                    .map(|wrapper| wrapper.replace("{}", &path))
                    .flat_map(|raw| {
                        let json = raw
                            .replace('\\', r"\\")
                            .replace('/', r"\/")
                            .replace('\u{1b}', r"\u001b")
                            .replace('\u{7}', r"\u0007");
                        [raw, json]
                    })
                    .collect();
                let scrubbed = scrub_text(&raws.join(SEPARATOR), ctx);
                let pieces: Vec<&str> = scrubbed.split(SEPARATOR).collect();
                assert_eq!(pieces.len(), raws.len(), "{scrubbed}");
                for (raw, scrubbed) in raws.iter().zip(pieces) {
                    if PRIVATE.iter().any(|name| scrubbed.contains(name)) {
                        leaks.push(format!("{raw:?} -> {scrubbed:?}"));
                    }
                }
            };
            for root in unix_roots {
                for tail in tails {
                    let path = format!("{root}{tail}");
                    let cut = path.rfind('/').unwrap_or(0);
                    for spelled in [
                        path.clone(),
                        format!("{}\u{1b}[31m{}", &path[..=cut], &path[cut + 1..]),
                        format!("{}\u{1b}[31m{}", &path[..cut], &path[cut..]),
                        path.replace('/', "%2F"),
                        path.replace('/', "%2f"),
                        path.replace(' ', "%20"),
                    ] {
                        probe(&unix, spelled);
                    }
                }
            }
            for root in windows_roots {
                for tail in tails {
                    let path = format!("{root}{}", tail.replace('/', r"\"));
                    let cut = path.rfind('\\').unwrap_or(0);
                    for spelled in [
                        path.clone(),
                        format!("{}\u{1b}[31m{}", &path[..=cut], &path[cut + 1..]),
                        format!("{}\u{1b}[31m{}", &path[..cut], &path[cut..]),
                        path.replace('\\', "/"),
                        path.to_lowercase(),
                        format!(r"\\?\{path}"),
                        format!(r"\\.\{path}"),
                        path.replace('\\', "%5C").replace(':', "%3A"),
                    ] {
                        probe(&windows, spelled);
                    }
                }
            }
            assert!(
                leaks.is_empty(),
                "{} leaks:\n{}",
                leaks.len(),
                leaks.join("\n")
            );
        }

        /// In a `file://` URL (#1217), a `#` fragment or `?` query ends the
        /// root's last component, and a local path no root covers, such as a
        /// sibling of the project, is scrubbed like any other; a Windows one
        /// keeps its drive letter. In a `file:` URL, in any case, the host
        /// `localhost` is the local machine, as an empty host is; after another
        /// scheme it is a server, and a URL with another host or scheme keeps
        /// its path.
        #[test]
        fn local_file_urls_are_scrubbed_up_to_their_fragment() {
            let scrub = ScrubContext {
                home_dir: Some("/srv/private_profile_42".to_string()),
                account_home_dir: None,
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "See file:///srv/private_profile_42#L10, \
                       file:///srv/private_profile_42?line=3, \
                       file:///srv/customer_acme/amp-backup/notes.txt, \
                       file:///srv/customer_acme/amp/main.kicad_pcb, \
                       file:///C:/Users/ed_secret/board.kicad_pcb, file:///a, file://localhost/a, \
                       file://localhost/srv/private_profile_42#L10, \
                       file://localhost/srv/customer_acme/amp-backup/notes.txt, \
                       FILE://LOCALHOST/srv/customer_acme/amp-backup/notes.txt, \
                       http://localhost/api/boards, HTTP://LOCALHOST/api/v1, \
                       myfile://localhost/api/v2, \
                       \u{e9}abcdefghfile:///srv/customer_acme/amp/main.kicad_pcb, \
                       https://[2001:db8::1]/api/boards, http://user@[fe80::1%25eth0]/status, \
                       [2001:db8::1]/srv/customer_acme/amp-backup/notes.txt and \
                       https://example.com/srv/docs";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(
                scrubbed,
                "See file://~#L10, file://~?line=3, file://<path>, file://<project>, \
                 file:///C:<path>, file://<path>, file://localhost<path>, file://localhost~#L10, \
                 file://localhost<path>, \
                 FILE://LOCALHOST<path>, http://localhost/api/boards, \
                 HTTP://LOCALHOST/api/v1, myfile://localhost/api/v2, \
                 \u{e9}abcdefghfile://<project>, https://[<ip>]/api/boards, http://user@[<ip>%25eth0]/status, [<ip>]<path> and \
                 https://example.com/srv/docs"
            );
        }

        /// A terminal colour code before a path (#1217), as written, as JSON
        /// escapes it and as Rust's Debug writes it, is dropped, so a sibling
        /// of the project right after one is scrubbed like any other path.
        #[test]
        fn terminal_colour_codes_do_not_hide_a_path() {
            let scrub = ScrubContext {
                home_dir: Some("/srv/private_profile_42".to_string()),
                account_home_dir: None,
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "\u{1b}[31m/srv/customer_acme/amp-backup/notes.txt\u{1b}[0m failed; \
                       \"msg\":\"\\u001b[1;31m/srv/customer_acme/amp-backup/a.txt\\u001b[0m\"; \
                       \\u{1b}[31m/srv/customer_acme/amp/main.kicad_pcb; \
                       Failed\u{1b}[31m/srv/customer_acme/amp-backup/notes.txt\u{1b}[0m; \
                       \"msg\":\"Failed\\u001b[31m/srv/customer_acme/amp-backup/b.txt\"; \
                       Failed \u{1b}[31m/srv/customer_acme/amp-backup/c.txt";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(
                scrubbed,
                "<path> failed; \"msg\":\" <path>\"; <project>; Failed <path>; \
                 \"msg\":\"Failed <path>\"; Failed <path>"
            );
        }

        /// Outside a `file://` URL, `#` and `?` are part of a file name
        /// (#1217): a name that continues a root with them is another
        /// directory, scrubbed whole by the generic path pass, not cut after
        /// the root with its private rest left behind.
        #[test]
        fn a_hash_or_question_mark_after_a_root_outside_a_url_is_part_of_the_name() {
            let scrub = ScrubContext {
                home_dir: Some("/srv/private_profile_42".to_string()),
                account_home_dir: None,
                project_dir: Some("/srv/customer_acme/amp".to_string()),
                username: None,
                hostname: None,
            };
            let raw = "Saved /srv/private_profile_42#customer_secret/design.kicad_pcb, \
                       /srv/private_profile_42?draft_secret.txt and \
                       /srv/customer_acme/amp#old_secret/notes.txt";
            let scrubbed = scrub_text(raw, &scrub);
            assert_eq!(scrubbed, "Saved <path>, <path> and <path>");
        }

        #[test]
        fn scrubbing_handles_compressed_ipv6_timestamps_windows_paths_and_user_copperpour_dirs() {
            let scrub = ScrubContext {
                home_dir: Some("/home/ed".to_string()),
                account_home_dir: None,
                project_dir: None,
                username: Some("ed".to_string()),
                hostname: Some("pi".to_string()),
            };
            let raw = "At 12:34:56 failed for ed on pi from ::1 and fe80::1: \
                       /tmp/copperpour/secret_client/board.kicad_sch \
                       /home/ed/my_plugin/secret_board.kicad_sch \
                       C:\\Users\\ed\\SecretBoard\\main.kicad_pcb \
                       \\\\fileserver\\share\\secret.kicad_sch";
            let scrubbed = scrub_text(raw, &scrub);

            assert!(
                scrubbed.contains("12:34:56"),
                "timestamp must survive: {scrubbed}"
            );
            assert!(
                scrubbed.contains("failed"),
                "short username must not corrupt words: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("::1"),
                "compressed IPv6 leaked: {scrubbed}"
            );
            assert!(!scrubbed.contains("fe80::1"), "IPv6 leaked: {scrubbed}");
            assert!(
                !scrubbed.contains("secret_client"),
                "user /copperpour/ path leaked: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("secret_board.kicad_sch"),
                "user plugin/ path leaked: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("SecretBoard"),
                "Windows path leaked: {scrubbed}"
            );
            assert!(
                !scrubbed.contains("fileserver"),
                "UNC path leaked: {scrubbed}"
            );
        }

        #[test]
        fn invalid_dsn_returns_error_instead_of_fabricating_event_id() {
            let dir = tempfile::tempdir().unwrap();
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig::default(),
                None,
                Some(dir.path().to_path_buf()),
                Some("not-a-valid-dsn".to_string()),
                None,
                "stdio".to_string(),
                None,
            );
            let payload = IssueReportPayload {
                category: "other".to_string(),
                report_type: "bug".to_string(),
                summary: "bad dsn".to_string(),
                tool: None,
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: None,
                workaround: None,
                source: "agent".to_string(),
                version: "0.17.0".to_string(),
                features: vec![],
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                kicad_version: None,
                kicad_cli_version: None,
                transport: "stdio".to_string(),
                recent_calls: vec![],
                occurrences: 1,
            };
            assert!(reporter.send_payload(&payload, None).is_err());
        }

        #[test]
        fn expired_pending_reports_are_pruned_on_list() {
            let dir = tempfile::tempdir().unwrap();
            let store = PendingReportStore::new(dir.path().to_path_buf());
            let mut old = PendingReport {
                id: "rep_expired_1".to_string(),
                signature: "sig:old".to_string(),
                count: 1,
                created_at_ms: 1,
                updated_at_ms: 1,
                summary: "old report".to_string(),
                payload: IssueReportPayload {
                    category: "other".to_string(),
                    report_type: "bug".to_string(),
                    summary: "old report".to_string(),
                    tool: None,
                    argument: None,
                    capability: None,
                    expected: None,
                    actual: None,
                    error_kind: None,
                    workaround: None,
                    source: "panic".to_string(),
                    version: "0.17.0".to_string(),
                    features: vec![],
                    os: "linux".to_string(),
                    arch: "x86_64".to_string(),
                    kicad_version: None,
                    kicad_cli_version: None,
                    transport: "stdio".to_string(),
                    recent_calls: vec![],
                    occurrences: 1,
                },
            };
            let path = store.report_path(&old.id);
            std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
            assert!(store.list().is_empty(), "expired report must be pruned");
            assert!(!path.exists(), "expired file must be deleted from disk");

            old.updated_at_ms = unix_ms();
            std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
            assert_eq!(store.list().len(), 1);
        }

        #[test]
        fn sentry_client_and_captured_reports_record_full_build_version() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Mutex::new(Vec::new()));
            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig::default(),
                None,
                Some(dir.path().to_path_buf()),
                Some(DEFAULT_SENTRY_DSN.to_string()),
                Some(Arc::new(RecordingFactory { events })),
                "stdio".to_string(),
                None,
            );
            let expected_version = crate::guidance::build_version_label();
            let expected_release = format!("copperpour@{expected_version}");

            let client = reporter.sentry_client().expect("valid DSN");
            assert_eq!(
                client.options().release.as_deref(),
                Some(expected_release.as_str())
            );

            let panic_report = reporter
                .capture_panic("test panic", Some("src/lib.rs:1:1"))
                .expect("panic report stored");
            assert_eq!(panic_report.payload.version, expected_version);

            reporter
                .capture_tool_error(
                    "get_pcb_info",
                    "handler_error",
                    "simulated failure",
                    None,
                    None,
                    vec![],
                )
                .expect("tool error notice");
            let stored = reporter.list_pending();
            let tool_report = stored
                .iter()
                .find(|r| r.payload.tool.as_deref() == Some("get_pcb_info"))
                .expect("tool error report stored");
            assert_eq!(tool_report.payload.version, expected_version);

            let formatted_dev =
                crate::guidance::format_build_version("0.19.0", Some("A1B2C3D49999"));
            assert_eq!(formatted_dev, "0.19.0+a1b2c3d4");
            let dev_event = build_sentry_event(
                &IssueReportPayload {
                    version: formatted_dev,
                    ..panic_report.payload.clone()
                },
                None,
            );
            assert_eq!(
                dev_event.release.as_deref(),
                Some("copperpour@0.19.0+a1b2c3d4")
            );
        }

        #[test]
        fn upsert_deduplication_updates_payload_version_to_latest_build() {
            let dir = tempfile::tempdir().unwrap();
            let store = PendingReportStore::new(dir.path().to_path_buf());
            let base_payload = IssueReportPayload {
                category: "tool_error".to_string(),
                report_type: "bug".to_string(),
                summary: "same failure across dev builds".to_string(),
                tool: Some("get_pcb_info".to_string()),
                argument: None,
                capability: None,
                expected: None,
                actual: None,
                error_kind: Some("handler_error".to_string()),
                workaround: None,
                source: "tool_error".to_string(),
                version: "0.19.0+aaaa1111".to_string(),
                features: vec![],
                os: "linux".to_string(),
                arch: "x86_64".to_string(),
                kicad_version: None,
                kicad_cli_version: None,
                transport: "stdio".to_string(),
                recent_calls: vec![],
                occurrences: 1,
            };

            let first = store
                .upsert("sig:dup-version", "same failure", base_payload.clone())
                .expect("first upsert");
            assert_eq!(first.count, 1);
            assert_eq!(first.payload.version, "0.19.0+aaaa1111");

            let second = store
                .upsert(
                    "sig:dup-version",
                    "same failure",
                    IssueReportPayload {
                        version: "0.19.0+bbbb2222".to_string(),
                        ..base_payload
                    },
                )
                .expect("second upsert");
            assert_eq!(second.id, first.id);
            assert_eq!(second.count, 2);
            assert_eq!(second.payload.occurrences, 2);
            assert_eq!(second.payload.version, "0.19.0+bbbb2222");

            let persisted = store.list();
            assert_eq!(persisted.len(), 1);
            assert_eq!(persisted[0].payload.version, "0.19.0+bbbb2222");
            let event = build_sentry_event(&persisted[0].payload, Some(&persisted[0].signature));
            assert_eq!(event.release.as_deref(), Some("copperpour@0.19.0+bbbb2222"));
        }

        #[test]
        fn install_panic_hook_is_noop_in_unit_tests() {
            install_panic_hook();
            assert!(
                !is_panic_hook_installed(),
                "unit tests must not install the process-global Sentry panic hook"
            );
        }

        #[test]
        fn resolved_history_is_ignored_by_list_bounded_and_prunes_expired() {
            let dir = tempfile::tempdir().unwrap();
            let store = PendingReportStore::new(dir.path().to_path_buf());

            // Record MAX_RESOLVED_REPORTS + 5 sent entries; oldest 5 must be pruned.
            let entries: Vec<(String, String)> = (0..(MAX_RESOLVED_REPORTS + 5))
                .map(|i| (format!("rep_{i:04}"), format!("evt_{i:04}")))
                .collect();
            for pair in &entries {
                store
                    .remove_and_record_sent(std::slice::from_ref(pair))
                    .expect("record sent");
            }

            assert!(
                store.list().is_empty(),
                ".resolved.json must not appear as a pending report in list()"
            );

            // A dotfile holding a valid PendingReport JSON must also be skipped by list().
            let sample = store
                .upsert(
                    "sig:dotfile-check",
                    "dotfile check",
                    IssueReportPayload {
                        category: "tool_error".to_string(),
                        report_type: "bug".to_string(),
                        summary: "dotfile check".to_string(),
                        tool: Some("get_pcb_info".to_string()),
                        argument: None,
                        capability: None,
                        expected: None,
                        actual: None,
                        error_kind: Some("handler_error".to_string()),
                        workaround: None,
                        source: "tool_error".to_string(),
                        version: "0.19.0".to_string(),
                        features: vec![],
                        os: "linux".to_string(),
                        arch: "x86_64".to_string(),
                        kicad_version: None,
                        kicad_cli_version: None,
                        transport: "stdio".to_string(),
                        recent_calls: vec![],
                        occurrences: 1,
                    },
                )
                .expect("sample upsert");
            let sample_json = serde_json::to_string_pretty(&sample).unwrap();
            store.remove(&[sample.id], false).expect("remove sample");
            std::fs::write(store.dir().join(".hidden.json"), sample_json).unwrap();
            assert!(
                store.list().is_empty(),
                "dotfiles must be ignored by list() even if they hold valid PendingReport JSON"
            );
            let resolved = store.list_resolved();
            assert_eq!(resolved.len(), MAX_RESOLVED_REPORTS);
            assert!(
                !resolved.iter().any(|r| r.id == "rep_0000"),
                "oldest entries must be evicted beyond MAX_RESOLVED_REPORTS"
            );
            assert!(
                resolved
                    .iter()
                    .any(|r| r.id == format!("rep_{:04}", MAX_RESOLVED_REPORTS + 4)),
                "newest entry must be retained"
            );

            // Expired entries in .resolved.json are filtered out by list_resolved().
            let mut with_expired = resolved;
            with_expired.push(ResolvedPendingReport {
                id: "rep_expired".to_string(),
                resolution: PendingReportResolution::Discarded,
                event_id: None,
                resolved_at_ms: 1,
            });
            std::fs::write(
                store.resolved_path(),
                serde_json::to_string_pretty(&with_expired).unwrap(),
            )
            .unwrap();
            assert!(
                !store.resolved_map().contains_key("rep_expired"),
                "expired resolved entry must be filtered out"
            );

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Re-write through store so mode 0600 is enforced.
                store
                    .remove_and_record_sent(&[("rep_perm".to_string(), "evt_perm".to_string())])
                    .expect("record perm");
                let mode = std::fs::metadata(store.resolved_path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(mode, 0o600, ".resolved.json must have 0600 permissions");
            }
        }

        #[test]
        fn send_pending_report_releases_claim_on_failure_and_preserves_prior_claim() {
            let dir = tempfile::tempdir().unwrap();
            let store = PendingReportStore::new(dir.path().to_path_buf());
            let make_report = |sig: &str| {
                store
                    .upsert(
                        sig,
                        "test failure",
                        IssueReportPayload {
                            category: "crash".to_string(),
                            report_type: "bug".to_string(),
                            summary: "test failure".to_string(),
                            tool: None,
                            argument: None,
                            capability: None,
                            expected: None,
                            actual: None,
                            error_kind: Some("panic".to_string()),
                            workaround: None,
                            source: "panic".to_string(),
                            version: "0.17.0".to_string(),
                            features: vec!["issue-reporting".to_string()],
                            os: "linux".to_string(),
                            arch: "x86_64".to_string(),
                            kicad_version: None,
                            kicad_cli_version: None,
                            transport: "stdio".to_string(),
                            recent_calls: vec![],
                            occurrences: 1,
                        },
                    )
                    .expect("upsert")
            };

            let report_new = make_report("sig-release-on-fail");
            let report_existing = make_report("sig-already-claimed");

            let reporter = IssueReporter::with_overrides(
                IssueReportingConfig {
                    enabled: false,
                    capture: true,
                    automatic: false,
                },
                None,
                Some(dir.path().to_path_buf()),
                None,
                None,
                "stdio".to_string(),
                None,
            );
            reporter
                .session_sent_signatures
                .lock()
                .unwrap()
                .insert(report_existing.signature.clone());

            assert!(reporter.send_pending_report(&report_new).is_err());
            assert!(
                !reporter
                    .session_sent_signatures
                    .lock()
                    .unwrap()
                    .contains(&report_new.signature),
                "failed send_pending_report must release a signature it newly claimed"
            );

            assert!(reporter.send_pending_report(&report_existing).is_err());
            assert!(
                reporter
                    .session_sent_signatures
                    .lock()
                    .unwrap()
                    .contains(&report_existing.signature),
                "failed send_pending_report must not release a signature claimed earlier"
            );
        }
    }
}

#[cfg(feature = "issue-reporting")]
pub use imp::*;

#[cfg(feature = "issue-reporting")]
struct IssueReporterSlot(std::sync::RwLock<std::sync::Arc<IssueReporter>>);

#[cfg(feature = "issue-reporting")]
impl IssueReporterSlot {
    fn get(&self) -> std::sync::Arc<IssueReporter> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set(&self, reporter: std::sync::Arc<IssueReporter>) {
        let previous = {
            let mut guard = self
                .0
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *guard, reporter)
        };
        drop(previous);
    }
}

#[cfg(feature = "issue-reporting")]
impl copperpour_tool_api::hooks::IssueReportingHook for IssueReporterSlot {
    fn on_initialize(&self) {
        let _ = self.get().drain_pending_if_automatic();
    }

    fn capture_tool_error(
        &self,
        ctx: &crate::tools::ToolContext,
        tool: &str,
        error_kind: &str,
        message: &str,
        recent_calls: &[crate::observability::CallRecord],
    ) -> Option<serde_json::Value> {
        let (kicad_version, kicad_cli_version) =
            crate::runtime_info::prerequisites::for_context(ctx).cached_kicad_versions();
        let sanitized = recent_calls.iter().map(SanitizedCallRecord::from).collect();
        self.get().capture_tool_error(
            tool,
            error_kind,
            message,
            kicad_version,
            kicad_cli_version,
            sanitized,
        )
    }

    fn take_pending_notice(&self) -> Option<serde_json::Value> {
        self.get().take_pending_notice_for_tool_result()
    }
}

#[cfg(feature = "issue-reporting")]
pub(crate) fn reporting_hook(
    ctx: &crate::tools::ToolContext,
) -> Arc<dyn copperpour_tool_api::hooks::IssueReportingHook> {
    ctx.get_or_init_extension_with(|| {
        let reporter = IssueReporter::in_memory(
            IssueReportingConfig::default(),
            "unknown".to_string(),
            ctx.config.project_dir.clone(),
        );
        IssueReporterSlot(RwLock::new(Arc::new(reporter)))
    })
}

#[cfg(feature = "issue-reporting")]
fn reporter_slot(ctx: &crate::tools::ToolContext) -> Arc<IssueReporterSlot> {
    ctx.extension::<IssueReporterSlot>()
        .expect("core context installs a reporter slot")
}

/// The issue reporter of a full-catalogue context.
/// Panics on a context whose catalogue has no reporting hook.
#[cfg(feature = "issue-reporting")]
pub trait ContextIssueReporter {
    fn issue_reporter(&self) -> Arc<IssueReporter>;
    fn set_issue_reporter(&self, reporter: Arc<IssueReporter>);
}

#[cfg(feature = "issue-reporting")]
impl ContextIssueReporter for crate::tools::ToolContext {
    fn issue_reporter(&self) -> Arc<IssueReporter> {
        reporter_slot(self).get()
    }

    fn set_issue_reporter(&self, reporter: Arc<IssueReporter>) {
        reporter_slot(self).set(reporter);
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn env_overrides_disable_and_respect_do_not_track() {
        let cfg = IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: true,
        };
        let dnt = cfg.effective_with(false, true);
        assert!(dnt.enabled);
        assert!(dnt.capture);
        assert!(!dnt.automatic, "DO_NOT_TRACK=1 must force automatic=false");

        let disabled = cfg.effective_with(true, false);
        assert!(!disabled.enabled);
        assert!(!disabled.capture);
        assert!(!disabled.automatic);
    }
}
