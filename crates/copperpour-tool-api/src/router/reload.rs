//! One-shot handoff between the MCP handler and the stdio transport for Unix
//! in-place reload (`reload_server`).

use std::ffi::OsString;
#[cfg(unix)]
use std::fs::File;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::os::fd::AsRawFd;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub struct ReloadPlan {
    /// User-facing path of the installed binary. The open handle below is the
    /// executable identity used for both validation and the eventual exec.
    pub binary_path: PathBuf,
    #[cfg(unix)]
    executable: File,
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    identity: ExecutableIdentity,
    pub arguments: Vec<OsString>,
}

#[cfg(any(unix, test, feature = "test-support"))]
pub fn reload_plan(
    binary_path: PathBuf,
    arguments: Vec<OsString>,
    #[cfg(unix)] executable: File,
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    identity: ExecutableIdentity,
) -> ReloadPlan {
    ReloadPlan {
        binary_path,
        arguments,
        #[cfg(unix)]
        executable,
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
        identity,
    }
}

impl ReloadPlan {
    /// Resolve the platform's safest handoff for the candidate that passed the
    /// version probe.
    #[cfg(unix)]
    pub fn validated_exec_path(&self) -> Result<PathBuf, String> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // Linux can execute the open file itself, so a concurrent rename
            // of the installation path cannot change the selected image.
            Ok(executable_handle_path(&self.executable))
        }

        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            // macOS and the remaining Unix targets expose no portable fexecve.
            // Recheck the open file and its pathname at the final handoff so a
            // normal atomic build/install replacement is refused.
            self.identity.verify(&self.executable, &self.binary_path)?;
            Ok(self.binary_path.clone())
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn executable_handle_path(executable: &File) -> PathBuf {
    PathBuf::from("/proc/self/fd").join(executable.as_raw_fd().to_string())
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutableIdentity {
    device: u64,
    inode: u64,
    length: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
impl ExecutableIdentity {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            modified_seconds: metadata.mtime(),
            modified_nanoseconds: metadata.mtime_nsec(),
        }
    }

    pub fn capture(executable: &File, path: &std::path::Path) -> Result<Self, String> {
        let open = Self::from_metadata(
            &executable
                .metadata()
                .map_err(|error| format!("cannot inspect open candidate: {error}"))?,
        );
        let named = Self::from_metadata(
            &std::fs::metadata(path)
                .map_err(|error| format!("cannot inspect candidate path: {error}"))?,
        );
        if open != named {
            return Err("candidate path changed during validation".to_string());
        }
        Ok(open)
    }

    fn verify(&self, executable: &File, path: &std::path::Path) -> Result<(), String> {
        let current = Self::capture(executable, path)?;
        if current != *self {
            return Err("candidate executable changed after its version probe".to_string());
        }
        Ok(())
    }
}

/// One-shot handoff between the core handler and the stdio transport. The
/// handler validates and queues a reload; the transport performs it only after
/// the JSON-RPC response and notifications have been flushed.
#[derive(Debug, Clone, Default)]
pub struct ReloadControl {
    enabled: Arc<AtomicBool>,
    pending: Arc<Mutex<Option<ReloadPlan>>>,
}

impl ReloadControl {
    pub fn enable(&self) {
        self.enabled.store(true, AtomicOrdering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(AtomicOrdering::Acquire)
    }

    pub fn take(&self) -> Option<ReloadPlan> {
        self.pending.lock().ok()?.take()
    }
}

#[cfg(any(unix, test, feature = "test-support"))]
pub fn queue_reload(control: &ReloadControl, plan: ReloadPlan) -> Result<(), &'static str> {
    let mut pending = control
        .pending
        .lock()
        .map_err(|_| "reload state poisoned")?;
    if pending.is_some() {
        return Err("a reload is already pending");
    }
    *pending = Some(plan);
    Ok(())
}
