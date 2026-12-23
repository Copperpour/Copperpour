//! Process-wide per-endpoint serialization for KiCad IPC commit windows.
//!
//! KiCad tracks at most one open commit per IPC `client_name`, and every
//! [`KiCadIpcClient`](super::KiCadIpcClient) in this process shares
//! `copperpour-<pid>`. Over concurrent transports (HTTP or mixed stdio+HTTP),
//! overlapping tool calls against the same KiCad endpoint would otherwise stage
//! writes into another call's open commit, fail `BeginCommit` with "commit
//! already in progress", or observe half-staged commit state.
//!
//! Each normalized endpoint dial URL gets one [`EndpointGate`]:
//! - `run_commit*` holds an exclusive [`CommitGuard`] from pre-commit snapshot
//!   / `BeginCommit` until publish, drop, or late-reply recovery completes.
//! - `run_exclusive` holds the same guard around a read, a standalone write and
//!   its readback.
//! - Outside-commit requests (`send_command_impl`) hold a shared
//!   [`RequestGuard`] for the round trip, waiting while any commit is active or
//!   queued (writer preference prevents starvation).
//! - Requests issued on the thread that owns the active commit pass through
//!   re-entrantly without blocking, and nested `acquire_commit` on the same
//!   thread increments a depth counter.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Instant;

static ENDPOINT_GATES: OnceLock<Mutex<HashMap<String, Arc<EndpointGate>>>> = OnceLock::new();

pub(super) struct EndpointGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    commit_owner: Option<ThreadId>,
    commit_depth: usize,
    waiting_commits: usize,
    active_requests: usize,
    instance: String,
    pending: Option<super::commit::PendingCommit>,
}

pub(super) struct CommitGuard {
    gate: Arc<EndpointGate>,
}

pub(super) enum RequestGuard {
    Reentrant,
    Active(Arc<EndpointGate>),
}

impl EndpointGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            changed: Condvar::new(),
        }
    }

    pub(super) fn for_endpoint(dial_url: &str) -> Arc<Self> {
        let mut gates = ENDPOINT_GATES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(gate) = gates.get(dial_url) {
            return Arc::clone(gate);
        }
        // A later tool call constructs a fresh client for the same endpoint.
        gates.retain(|_, gate| Arc::strong_count(gate) > 1 || gate.pending().is_some());
        let gate = Arc::new(Self::new());
        gates.insert(dial_url.to_string(), Arc::clone(&gate));
        gate
    }

    pub(super) fn pending(&self) -> Option<super::commit::PendingCommit> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .clone()
    }

    pub(super) fn consume_drop_permission(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = &mut state.pending {
            pending.busy_drop = false;
        }
    }

    pub(super) fn take_instance(&self) -> String {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut state.instance)
    }

    pub(super) fn observe_instance(&self, token: &str, before_begin: Option<&str>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let previous = before_begin.unwrap_or(&state.instance);
        if !previous.is_empty() && previous != token {
            state.pending = None;
        }
        token.clone_into(&mut state.instance);
    }

    pub(super) fn acquire_commit(self: &Arc<Self>) -> CommitGuard {
        let me = std::thread::current().id();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.commit_owner == Some(me) {
            state.commit_depth += 1;
            return CommitGuard {
                gate: Arc::clone(self),
            };
        }
        state.waiting_commits += 1;
        while state.commit_owner.is_some() || state.active_requests > 0 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.waiting_commits -= 1;
        state.commit_owner = Some(me);
        state.commit_depth = 1;
        CommitGuard {
            gate: Arc::clone(self),
        }
    }

    pub(super) fn acquire_request(
        self: &Arc<Self>,
        deadline: Option<Instant>,
    ) -> Result<RequestGuard, ()> {
        let me = std::thread::current().id();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.commit_owner == Some(me) {
            return Ok(RequestGuard::Reentrant);
        }
        while state.commit_owner.is_some() || state.waiting_commits > 0 {
            match deadline {
                Some(end) => {
                    let remaining = end.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(());
                    }
                    let (guard, _) = self
                        .changed
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state = guard;
                }
                None => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(());
        }
        state.active_requests += 1;
        Ok(RequestGuard::Active(Arc::clone(self)))
    }
}

impl CommitGuard {
    pub(super) fn pending(&self) -> Option<super::commit::PendingCommit> {
        self.gate.pending()
    }

    pub(super) fn set_pending(&self, pending: Option<super::commit::PendingCommit>) {
        self.gate
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending = pending;
    }
}

impl Drop for CommitGuard {
    fn drop(&mut self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.commit_depth -= 1;
        if state.commit_depth == 0 {
            state.commit_owner = None;
            self.gate.changed.notify_all();
        }
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let RequestGuard::Active(gate) = self {
            let mut state = gate
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.active_requests -= 1;
            if state.active_requests == 0 && state.waiting_commits > 0 {
                gate.changed.notify_all();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn acquire_commit_waits_for_active_request_and_wakes_on_drop() {
        let gate = EndpointGate::for_endpoint("inproc://gate-unit-active-request");
        let req = gate.acquire_request(None).unwrap();

        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel::<()>();
        let gate_clone = Arc::clone(&gate);
        let commit_thread = std::thread::spawn(move || {
            let _guard = gate_clone.acquire_commit();
            let _ = acquired_tx.send(());
        });

        assert!(
            acquired_rx.recv_timeout(Duration::from_millis(60)).is_err(),
            "acquire_commit must wait while an outside-commit request is active"
        );
        drop(req);
        acquired_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("acquire_commit must wake once the active request drops");
        commit_thread.join().unwrap();
    }

    #[test]
    fn writer_preference_blocks_new_request_while_commit_waits() {
        let gate = EndpointGate::for_endpoint("inproc://gate-unit-writer-pref");
        let req1 = gate.acquire_request(None).unwrap();

        let (commit_done_tx, commit_done_rx) = std::sync::mpsc::channel::<()>();
        let gate_commit = Arc::clone(&gate);
        let commit_thread = std::thread::spawn(move || {
            let _guard = gate_commit.acquire_commit();
            let _ = commit_done_tx.send(());
        });

        // Wait until the commit is queued (waiting_commits == 1).
        let deadline = Instant::now() + Duration::from_secs(2);
        while gate.state.lock().unwrap().waiting_commits == 0 {
            assert!(Instant::now() < deadline, "commit never queued");
            std::thread::sleep(Duration::from_millis(5));
        }

        // A second outside-commit request with a short deadline must not jump
        // ahead of the waiting commit.
        assert!(
            gate.acquire_request(Some(Instant::now() + Duration::from_millis(40)))
                .is_err(),
            "new request must wait behind a queued commit"
        );

        drop(req1);
        commit_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("queued commit must proceed once req1 drops");
        commit_thread.join().unwrap();
    }

    #[test]
    fn expired_deadline_is_refused_even_when_gate_is_free() {
        let gate = EndpointGate::for_endpoint("inproc://gate-unit-expired-deadline");

        // An already-expired deadline must not be admitted even when the gate is free.
        let past = Instant::now() - Duration::from_millis(1);
        assert!(
            gate.acquire_request(Some(past)).is_err(),
            "expired deadline must be refused even when gate is free"
        );

        // A request with remaining time after a commit drops is still admitted.
        let commit_gate = Arc::clone(&gate);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let commit_thread = std::thread::spawn(move || {
            let _guard = commit_gate.acquire_commit();
            let _ = entered_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let waiter_gate = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || {
            waiter_gate
                .acquire_request(Some(Instant::now() + Duration::from_secs(2)))
                .is_ok()
        });
        std::thread::sleep(Duration::from_millis(20));
        release_tx.send(()).unwrap();
        assert!(
            waiter.join().unwrap(),
            "request with remaining budget must be admitted once commit drops"
        );
        commit_thread.join().unwrap();
    }
}
