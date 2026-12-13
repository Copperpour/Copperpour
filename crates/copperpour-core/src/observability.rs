//! Per-call observability: ring buffer of recent calls, per-tool counters,
//! and optional JSONL log file at `<copperpour config dir>/logs/calls.jsonl`.
//!
//! Wired into `McpHandler::execute_tool` — every tool invocation (meta-tool or
//! domain tool) lands a `CallRecord` via `CallObserver::record`. The LLM can
//! introspect via the `get_recent_calls` and `server_stats` meta-tools.
//!
//! Goals:
//! - Zero cost on the hot path: recording is lock-then-push-then-write, no
//!   serialization overhead beyond the single JSON line.
//! - Failure isolation: if the log file can't be opened or written, the tool
//!   call still succeeds; we `tracing::warn!` and move on.
//! - Bounded memory: ring buffer caps at `MAX_RECENT_CALLS`.

use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use tracing::warn;

/// Keep the last N calls in memory for `get_recent_calls`.
pub const MAX_RECENT_CALLS: usize = 100;

/// Maximum size in bytes of `calls.jsonl` before rotating to `calls.jsonl.1`.
/// Keeps total on-disk call-log storage bounded to roughly 2x this limit
/// (one active log plus one backup).
pub const DEFAULT_MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

// ─── Types ───────────────────────────────────────────────────────────────────

/// Outcome of a single tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    /// Tool ran to completion and reported success.
    Ok,
    /// Some requested items or checks completed and others did not.
    Partial,
    /// Persistence may have happened, but readback could not establish it.
    Uncertain,
    /// Tool ran to completion but reported `is_error: true`, or the handler
    /// returned an `anyhow::Error`.
    Error,
    /// Tool not found or in an unloaded toolset.
    NotFound,
}

impl CallStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            CallStatus::Ok => "ok",
            CallStatus::Partial => "partial",
            CallStatus::Uncertain => "uncertain",
            CallStatus::Error => "error",
            CallStatus::NotFound => "not_found",
        }
    }
}

/// One recorded tool invocation. Keep fields compact — this is serialized to
/// JSONL on every call.
#[derive(Debug, Clone, Serialize)]
pub struct CallRecord {
    pub call_id: String,
    /// Unix epoch milliseconds when the call started.
    pub ts: u64,
    pub tool: String,
    /// `None` for meta-tools; otherwise the owning toolset name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolset: Option<String>,
    pub dur_ms: u64,
    pub status: CallStatus,
    /// Short error identifier (e.g., "missing_argument", "ipc_unavailable").
    /// Free-form for now; promoted to a real enum in a follow-up change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// Serialized size of the arguments JSON in bytes.
    pub args_bytes: usize,
    /// Serialized size of the result in bytes (content text + image data).
    pub result_bytes: usize,
}

/// Aggregated counts for a single tool across the session.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ToolStats {
    pub total: u64,
    pub errors: u64,
    pub partial: u64,
    pub uncertain: u64,
    pub total_duration_ms: u64,
    /// Last call's status for quick "is it healthy right now?" checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

// ─── Observer ────────────────────────────────────────────────────────────────

/// Centralized call sink. Cheap to clone — all state is behind `Arc`s.
#[derive(Clone)]
pub struct CallObserver {
    inner: Arc<Inner>,
}

struct Inner {
    recent: Mutex<VecDeque<CallRecord>>,
    per_tool: Mutex<HashMap<String, ToolStats>>,
    total_calls: AtomicU64,
    error_calls: AtomicU64,
    partial_calls: AtomicU64,
    uncertain_calls: AtomicU64,
    started_at_ms: u64,
    started_instant: Instant,
    log_path: Option<PathBuf>,
    max_log_bytes: u64,
    log_lock: Mutex<()>,
}

impl CallObserver {
    /// Create a new observer. If `log_path` is provided and its parent directory
    /// can be created, new records are also appended as JSONL (rotating at
    /// [`DEFAULT_MAX_LOG_BYTES`]); otherwise records are in-memory only.
    pub fn new(log_path: Option<PathBuf>) -> Self {
        Self::new_with_max_log_bytes(log_path, DEFAULT_MAX_LOG_BYTES)
    }

    /// Create a new observer with an explicit rotation threshold in bytes.
    /// When `max_log_bytes > 0`, appending a record that would push the active
    /// non-empty log file over the limit rotates it to `<log_path>.1` first.
    /// `max_log_bytes == 0` disables rotation.
    pub fn new_with_max_log_bytes(log_path: Option<PathBuf>, max_log_bytes: u64) -> Self {
        let now_ms = unix_ms();

        // Best-effort directory setup. If this fails we fall back to in-memory only.
        let resolved_log_path = log_path.and_then(|p| match p.parent() {
            Some(dir) if std::fs::create_dir_all(dir).is_ok() => Some(p),
            Some(dir) => {
                warn!(
                    "[observability] could not create log directory '{}' — JSONL logging disabled",
                    dir.display()
                );
                None
            }
            None => None,
        });

        CallObserver {
            inner: Arc::new(Inner {
                recent: Mutex::new(VecDeque::with_capacity(MAX_RECENT_CALLS)),
                per_tool: Mutex::new(HashMap::new()),
                total_calls: AtomicU64::new(0),
                error_calls: AtomicU64::new(0),
                partial_calls: AtomicU64::new(0),
                uncertain_calls: AtomicU64::new(0),
                started_at_ms: now_ms,
                started_instant: Instant::now(),
                log_path: resolved_log_path,
                max_log_bytes,
                log_lock: Mutex::new(()),
            }),
        }
    }

    /// Record a completed call. Never fails — logs warnings on IO issues.
    pub async fn record(&self, rec: CallRecord) {
        // Update counters.
        self.inner.total_calls.fetch_add(1, Ordering::Relaxed);
        if matches!(rec.status, CallStatus::Error | CallStatus::Uncertain) {
            self.inner.error_calls.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(rec.status, CallStatus::Partial) {
            self.inner.partial_calls.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(rec.status, CallStatus::Uncertain) {
            self.inner.uncertain_calls.fetch_add(1, Ordering::Relaxed);
        }

        // Update per-tool stats.
        {
            let mut per_tool = self.inner.per_tool.lock().await;
            let entry = per_tool.entry(rec.tool.clone()).or_default();
            entry.total += 1;
            entry.total_duration_ms += rec.dur_ms;
            entry.last_status = Some(rec.status.as_str().to_string());
            if matches!(rec.status, CallStatus::Error | CallStatus::Uncertain) {
                entry.errors += 1;
                entry.last_error = rec.error_kind.clone();
            }
            if matches!(rec.status, CallStatus::Partial) {
                entry.partial += 1;
            }
            if matches!(rec.status, CallStatus::Uncertain) {
                entry.uncertain += 1;
            }
        }

        // Push to ring buffer.
        {
            let mut ring = self.inner.recent.lock().await;
            if ring.len() >= MAX_RECENT_CALLS {
                ring.pop_front();
            }
            ring.push_back(rec.clone());
        }

        // Append to JSONL (best effort).
        if let Some(path) = self.inner.log_path.as_ref() {
            if let Err(e) = self.append_jsonl(path, &rec).await {
                warn!("[observability] JSONL write failed: {}", e);
            }
        }
    }

    async fn append_jsonl(&self, path: &std::path::Path, rec: &CallRecord) -> std::io::Result<()> {
        let mut payload = serde_json::to_string(rec)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        payload.push('\n');
        let incoming_bytes = payload.len() as u64;

        let _guard = self.inner.log_lock.lock().await;
        if self.inner.max_log_bytes > 0 {
            if let Ok(meta) = std::fs::metadata(path) {
                let current_bytes = meta.len();
                if current_bytes > 0
                    && current_bytes.saturating_add(incoming_bytes) > self.inner.max_log_bytes
                {
                    rotate_log_file(path);
                }
            }
        }

        // Open per call rather than caching a handle across calls: avoids
        // writing to a stale rotated inode on Unix and avoids holding an open
        // handle that blocks rename-based rotation by sibling processes on
        // Windows.
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(payload.as_bytes())?;
        file.flush()?;
        Ok(())
    }

    /// Return up to `limit` most-recent calls (newest first). `limit == 0` means
    /// the ring's current capacity (up to `MAX_RECENT_CALLS`).
    pub async fn recent(&self, limit: usize) -> Vec<CallRecord> {
        let ring = self.inner.recent.lock().await;
        let n = if limit == 0 {
            ring.len()
        } else {
            limit.min(ring.len())
        };
        ring.iter().rev().take(n).cloned().collect()
    }

    /// Snapshot of current stats for the `server_stats` meta-tool.
    pub async fn snapshot(&self) -> StatsSnapshot {
        let per_tool = self.inner.per_tool.lock().await.clone();
        let uptime_ms = self.inner.started_instant.elapsed().as_millis() as u64;
        StatsSnapshot {
            started_at_ms: self.inner.started_at_ms,
            uptime_ms,
            total_calls: self.inner.total_calls.load(Ordering::Relaxed),
            error_calls: self.inner.error_calls.load(Ordering::Relaxed),
            partial_calls: self.inner.partial_calls.load(Ordering::Relaxed),
            uncertain_calls: self.inner.uncertain_calls.load(Ordering::Relaxed),
            log_path: self
                .inner
                .log_path
                .as_ref()
                .map(|p| p.display().to_string()),
            per_tool,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsSnapshot {
    pub started_at_ms: u64,
    pub uptime_ms: u64,
    pub total_calls: u64,
    pub error_calls: u64,
    pub partial_calls: u64,
    pub uncertain_calls: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    pub per_tool: HashMap<String, ToolStats>,
}

// ─── Path helpers ────────────────────────────────────────────────────────────

/// Sibling backup path for a rotated call log (`calls.jsonl` -> `calls.jsonl.1`).
pub fn rotated_log_path(path: &std::path::Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

fn rotate_log_file(path: &std::path::Path) {
    let backup = rotated_log_path(path);
    if let Err(err) = std::fs::rename(path, &backup) {
        // Another process may have rotated the file between metadata() and rename().
        if err.kind() != std::io::ErrorKind::NotFound {
            warn!(
                "[observability] could not rotate '{}' to '{}': {}",
                path.display(),
                backup.display(),
                err
            );
        }
    }
}

/// Default JSONL path for per-call logs; `None` turns the log off.
///
/// Honors `COPPERPOUR_STATE_DIR` when set to an absolute path
/// (`<COPPERPOUR_STATE_DIR>/logs/calls.jsonl`). A relative
/// `COPPERPOUR_STATE_DIR` returns `None` rather than falling back to the user's
/// home directory. When `COPPERPOUR_STATE_DIR` is unset or empty, falls back to
/// `<user_state_dir>/logs/calls.jsonl`.
pub fn default_calls_log_path() -> Option<PathBuf> {
    if let Some(state_dir) = crate::app_dirs::env_var("STATE_DIR") {
        let root = PathBuf::from(state_dir);
        return root
            .is_absolute()
            .then(|| root.join("logs").join("calls.jsonl"));
    }
    crate::app_dirs::user_state_dir().map(|dir| dir.join("logs").join("calls.jsonl"))
}

// ─── Utilities ───────────────────────────────────────────────────────────────

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Generate a short call id. We don't pull in `uuid` here — 16 hex chars of
/// randomness from the running thread's nanosecond + atomic counter is plenty
/// for disambiguating a few hundred calls per session.
pub fn new_call_id() -> String {
    static CTR: AtomicU64 = AtomicU64::new(0);
    let seq = CTR.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    format!("{:08x}{:08x}", nanos, seq)
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(tool: &str, status: CallStatus) -> CallRecord {
        CallRecord {
            call_id: new_call_id(),
            ts: unix_ms(),
            tool: tool.to_string(),
            toolset: Some("test".to_string()),
            dur_ms: 5,
            status,
            error_kind: if matches!(status, CallStatus::Error | CallStatus::Uncertain) {
                Some("boom".to_string())
            } else {
                None
            },
            args_bytes: 10,
            result_bytes: 20,
        }
    }

    #[tokio::test]
    async fn ring_buffer_bounds_at_max() {
        let obs = CallObserver::new(None);
        for _ in 0..(MAX_RECENT_CALLS + 50) {
            obs.record(sample_record("t", CallStatus::Ok)).await;
        }
        let recent = obs.recent(0).await;
        assert_eq!(recent.len(), MAX_RECENT_CALLS);
    }

    #[tokio::test]
    async fn per_tool_stats_track_errors() {
        let obs = CallObserver::new(None);
        obs.record(sample_record("add_wire", CallStatus::Ok)).await;
        obs.record(sample_record("add_wire", CallStatus::Ok)).await;
        obs.record(sample_record("add_wire", CallStatus::Error))
            .await;
        obs.record(sample_record("route_trace", CallStatus::Error))
            .await;

        let snap = obs.snapshot().await;
        assert_eq!(snap.total_calls, 4);
        assert_eq!(snap.error_calls, 2);

        let aw = snap.per_tool.get("add_wire").unwrap();
        assert_eq!(aw.total, 3);
        assert_eq!(aw.errors, 1);
        assert_eq!(aw.last_status.as_deref(), Some("error"));
        assert_eq!(aw.last_error.as_deref(), Some("boom"));

        let rt = snap.per_tool.get("route_trace").unwrap();
        assert_eq!(rt.errors, 1);
    }

    #[tokio::test]
    async fn partial_and_uncertain_calls_are_accounted_separately() {
        let obs = CallObserver::new(None);
        obs.record(sample_record("batch_place_components", CallStatus::Partial))
            .await;
        obs.record(sample_record(
            "batch_place_components",
            CallStatus::Uncertain,
        ))
        .await;

        let snap = obs.snapshot().await;
        assert_eq!(snap.total_calls, 2);
        assert_eq!(snap.partial_calls, 1);
        assert_eq!(snap.uncertain_calls, 1);
        assert_eq!(snap.error_calls, 1, "uncertain is still error-like");
        let stats = snap.per_tool.get("batch_place_components").unwrap();
        assert_eq!(stats.partial, 1);
        assert_eq!(stats.uncertain, 1);
        assert_eq!(stats.last_status.as_deref(), Some("uncertain"));
    }

    #[tokio::test]
    async fn jsonl_append_roundtrip() {
        // Use a tempdir so the observer can freely create + append to a file
        // inside it without fighting Windows delete-on-close semantics.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("calls.jsonl");
        let obs = CallObserver::new(Some(path.clone()));

        obs.record(sample_record("add_wire", CallStatus::Ok)).await;
        obs.record(sample_record("add_wire", CallStatus::Error))
            .await;

        let contents = std::fs::read_to_string(&path).expect("log read");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"status\":\"ok\""));
        assert!(lines[1].contains("\"status\":\"error\""));
        assert!(lines[1].contains("\"error_kind\":\"boom\""));
    }

    #[test]
    fn call_ids_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            assert!(seen.insert(new_call_id()));
        }
    }

    /// `COPPERPOUR_STATE_DIR` redirects `default_calls_log_path()` when
    /// absolute, disables it when relative, and falls back to `user_state_dir`
    /// when empty/unset. Run in child processes because env vars are
    /// process-wide.
    #[test]
    fn default_calls_log_path_honors_state_dir_override() {
        const CHILD: &str = "COPPERPOUR_TEST_CALLS_LOG_STATE_DIR_CASE";
        match std::env::var(CHILD).ok().as_deref() {
            None => {
                let home = tempfile::tempdir().unwrap();
                let state = tempfile::tempdir().unwrap();
                for (case, state_val) in [
                    ("absolute", state.path().as_os_str()),
                    ("relative", std::ffi::OsStr::new("relative-state")),
                    ("empty", std::ffi::OsStr::new("")),
                ] {
                    let output = std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "observability::tests::default_calls_log_path_honors_state_dir_override",
                            "--nocapture",
                        ])
                        .env(CHILD, case)
                        .env("COPPERPOUR_STATE_DIR", state_val)
                        .env("COPPERPOUR_HOME", home.path())
                        .env("HOME", home.path())
                        .env("APPDATA", home.path())
                        .output()
                        .unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains("1 passed"),
                        "case={case}: {stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
            Some("absolute") => {
                let expected = PathBuf::from(std::env::var_os("COPPERPOUR_STATE_DIR").unwrap())
                    .join("logs")
                    .join("calls.jsonl");
                assert_eq!(default_calls_log_path(), Some(expected));
            }
            Some("relative") => {
                assert_eq!(default_calls_log_path(), None);
            }
            Some("empty") => {
                let expected = crate::app_dirs::user_state_dir()
                    .map(|dir| dir.join("logs").join("calls.jsonl"));
                assert!(expected.is_some());
                assert_eq!(default_calls_log_path(), expected);
            }
            Some(other) => panic!("unexpected case: {other}"),
        }
    }

    /// Building `McpHandler::new` and serving a tool call must not write
    /// `calls.jsonl` under the user state directory (#1401).
    #[tokio::test]
    async fn handler_new_does_not_write_user_calls_log() {
        const CHILD: &str = "COPPERPOUR_TEST_HANDLER_NO_USER_LOG";
        if std::env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            let state = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "observability::tests::handler_new_does_not_write_user_calls_log",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("COPPERPOUR_HOME", home.path())
                .env("HOME", home.path())
                .env("APPDATA", home.path())
                .env("COPPERPOUR_STATE_DIR", state.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !home.path().join(".copperpour").join("logs").exists(),
                "handler wrote under user home dir"
            );
            assert!(
                !home.path().join("copperpour").join("logs").exists(),
                "handler wrote under APPDATA dir"
            );
            assert!(
                !home
                    .path()
                    .join("Library")
                    .join("Application Support")
                    .join("copperpour")
                    .join("logs")
                    .exists(),
                "handler wrote under macOS Application Support dir"
            );
            assert!(
                !state.path().join("logs").exists(),
                "handler wrote under COPPERPOUR_STATE_DIR"
            );
            return;
        }

        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig::default())
            .await
            .unwrap();
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "server_stats",
                "arguments": {}
            }
        });
        let resp = handler.handle_message(req).await.unwrap();
        let parsed = serde_json::to_value(&resp).unwrap();
        let text = parsed["result"]["content"][0]["text"].as_str().unwrap();
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(
            body.get("log_path").is_none(),
            "McpHandler::new should be in-memory only, got: {body}"
        );
    }

    #[tokio::test]
    async fn jsonl_rotates_when_write_exceeds_max_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("calls.jsonl");
        // The backup name is a documented promise (DEV.md and
        // docs/API_MIGRATIONS.md#callsjsonl-honors-copperpour_state_dir-and-rotates-at-10-mib-patch-release),
        // so pin the literal instead of taking it from rotated_log_path().
        let backup = dir.path().join("calls.jsonl.1");

        let rec = sample_record("add_wire", CallStatus::Ok);
        let one_line_len = serde_json::to_string(&rec).unwrap().len() as u64 + 1;
        // Allow two lines per file; the third write rotates 1..2 into `.1`.
        let max_bytes = one_line_len * 2 + 10;
        let obs = CallObserver::new_with_max_log_bytes(Some(path.clone()), max_bytes);

        obs.record(sample_record("tool_1", CallStatus::Ok)).await;
        obs.record(sample_record("tool_2", CallStatus::Ok)).await;
        assert!(
            !backup.exists(),
            "log should not rotate while still under cap"
        );

        // Third record exceeds max_bytes -> rotates [tool_1, tool_2] to `.1`.
        obs.record(sample_record("tool_3", CallStatus::Ok)).await;
        assert!(
            backup.exists(),
            "expected rotated backup {}",
            backup.display()
        );
        let first_backup = std::fs::read_to_string(&backup).unwrap();
        let active_after_first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(first_backup.lines().count(), 2);
        assert!(first_backup.contains("\"tool\":\"tool_1\""));
        assert!(first_backup.contains("\"tool\":\"tool_2\""));
        assert_eq!(active_after_first.lines().count(), 1);
        assert!(active_after_first.contains("\"tool\":\"tool_3\""));

        // Write two more records -> second rotation replaces `.1` with [tool_3, tool_4].
        obs.record(sample_record("tool_4", CallStatus::Ok)).await;
        obs.record(sample_record("tool_5", CallStatus::Ok)).await;
        let second_backup = std::fs::read_to_string(&backup).unwrap();
        let active_after_second = std::fs::read_to_string(&path).unwrap();
        assert_eq!(second_backup.lines().count(), 2);
        assert!(second_backup.contains("\"tool\":\"tool_3\""));
        assert!(second_backup.contains("\"tool\":\"tool_4\""));
        assert!(
            !second_backup.contains("\"tool\":\"tool_1\""),
            "second rotation must overwrite previous backup"
        );
        assert_eq!(active_after_second.lines().count(), 1);
        assert!(active_after_second.contains("\"tool\":\"tool_5\""));

        // Every line in both files is valid JSON and no `.2` file is created.
        for line in second_backup.lines().chain(active_after_second.lines()) {
            let parsed: serde_json::Value = serde_json::from_str(line).unwrap();
            assert!(parsed["tool"].is_string());
        }
        assert!(!dir.path().join("calls.jsonl.2").exists());
    }

    #[tokio::test]
    async fn jsonl_oversized_single_record_writes_without_empty_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("calls.jsonl");
        // Documented backup name, pinned as a literal (see the rotation test
        // above).
        let backup = dir.path().join("calls.jsonl.1");

        // Smaller than one JSONL record: first write on an existing 0-byte file
        // must still land without rotating an empty file; the second write
        // rotates the first out to `.1`.
        std::fs::write(&path, b"").unwrap();
        let obs = CallObserver::new_with_max_log_bytes(Some(path.clone()), 16);
        obs.record(sample_record("big_1", CallStatus::Ok)).await;
        assert!(!backup.exists(), "must not create backup from empty file");
        let active = std::fs::read_to_string(&path).unwrap();
        assert_eq!(active.lines().count(), 1);
        assert!(active.contains("\"tool\":\"big_1\""));

        obs.record(sample_record("big_2", CallStatus::Ok)).await;
        assert!(backup.exists(), "second record must rotate oversized first");
        assert!(std::fs::read_to_string(&backup)
            .unwrap()
            .contains("\"tool\":\"big_1\""));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("\"tool\":\"big_2\""));
    }

    #[test]
    fn default_max_log_bytes_is_the_documented_ten_mib() {
        // DEV.md and
        // docs/API_MIGRATIONS.md#callsjsonl-honors-copperpour_state_dir-and-rotates-at-10-mib-patch-release
        // promise a 10 MiB rotation cap; restate the literal so changing the
        // constant fails here instead of silently drifting from the docs.
        assert_eq!(DEFAULT_MAX_LOG_BYTES, 10 * 1024 * 1024);
    }

    #[tokio::test]
    async fn jsonl_reopens_after_external_removal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("calls.jsonl");
        let obs = CallObserver::new(Some(path.clone()));

        obs.record(sample_record("before_delete", CallStatus::Ok))
            .await;
        std::fs::remove_file(&path).unwrap();

        obs.record(sample_record("after_delete", CallStatus::Ok))
            .await;
        let contents = std::fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 1);
        assert!(contents.contains("\"tool\":\"after_delete\""));
    }

    #[tokio::test]
    async fn jsonl_rotation_failure_still_appends_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("calls.jsonl");
        let backup = rotated_log_path(&path);

        // Make the backup path a non-empty directory so rename() fails on every
        // platform; the observer must still append the new record without failing.
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("blocker"), b"x").unwrap();

        let obs = CallObserver::new_with_max_log_bytes(Some(path.clone()), 16);
        obs.record(sample_record("first", CallStatus::Ok)).await;
        obs.record(sample_record("second", CallStatus::Ok)).await;

        let contents = std::fs::read_to_string(&path).unwrap();
        assert_eq!(contents.lines().count(), 2);
        assert!(contents.contains("\"tool\":\"first\""));
        assert!(contents.contains("\"tool\":\"second\""));
    }
}
