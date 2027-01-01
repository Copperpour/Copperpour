//! Test seam for a reply that lands after the receive timeout, which the
//! production 30 s makes too slow to play out. Built only with the
//! `test-hooks` feature, which dependents enable for their tests.

use std::sync::{Mutex, PoisonError};

struct Armed {
    endpoint: String,
    command: String,
    /// Requests of `command` still answered in time.
    skip: usize,
}

static ARMED: Mutex<Vec<Armed>> = Mutex::new(Vec::new());

/// Judge one reply to `command` (a short name such as `UpdateItems`) from
/// `endpoint` late: the one after the next `skip`. Its receive timeout becomes
/// zero, so whenever the reply comes it is late, and no test depends on how
/// fast the runner is. Outside a recovering commit, the request times out.
pub fn make_reply_late(endpoint: &str, command: &str, skip: usize) {
    ARMED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Armed {
            endpoint: endpoint.into(),
            command: command.into(),
            skip,
        });
}

/// Count one request, and take the armed entry when this is the one it names.
pub(super) fn reply_is_late(endpoint: &str, command: &str) -> bool {
    let mut armed = ARMED.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(index) = armed
        .iter()
        .position(|entry| entry.endpoint == endpoint && entry.command == command)
    else {
        return false;
    };
    if armed[index].skip > 0 {
        armed[index].skip -= 1;
        return false;
    }
    armed.remove(index);
    true
}
