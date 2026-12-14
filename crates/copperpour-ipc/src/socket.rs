//! Where KiCad's IPC socket lives when the environment does not say.
//!
//! KiCad exports `KICAD_API_SOCKET` only to plugins it launches itself, so a
//! standalone server started by an MCP client sees nothing and every IPC call
//! fails as unconfigured. KiCad's own default is predictable —
//! `<temp dir>/kicad/api.sock` — so look there before giving up.
//!
//! Looking is almost all this module does, and it never dials a candidate
//! outside the NNG protocol: what sits at that path is KiCad's NNG endpoint,
//! and dialling it any other way is what wedged the editor in #498. Whether
//! the endpoint answers is decided by the bounded NNG `Ping` in
//! [`crate::client`]: later for a single candidate, and here only when
//! several qualify and that Ping is the evidence that tells them apart.
//!
//! Where "looking" happens is per-platform, because the endpoint is. On Unix
//! the socket is a filesystem entry and this reads its metadata. On Windows
//! NNG maps `ipc://` to a **named pipe**, which has no filesystem presence at
//! all, so the same path is looked for in the pipe namespace instead (#529).

use std::path::{Path, PathBuf};

/// Socket paths KiCad may have created on this platform, most likely first.
pub fn candidate_socket_paths() -> Vec<PathBuf> {
    candidates_in(&std::env::temp_dir())
}

fn candidates_in(temp_dir: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![temp_dir.join("kicad").join("api.sock")];
    // macOS resolves the temp dir under /var/folders/…, but KiCad has been
    // seen on /tmp there; try both rather than betting on one. Only there:
    // /tmp is shared and world-writable, and on Linux the temp dir already
    // *is* /tmp unless TMPDIR says otherwise, so the fallback would buy no
    // coverage while letting any local user pre-bind the path we adopt.
    if cfg!(target_os = "macos") {
        let shared_tmp = PathBuf::from("/tmp/kicad/api.sock");
        if !candidates.contains(&shared_tmp) {
            candidates.push(shared_tmp);
        }
    }
    candidates
}

/// The IPC address to use when `KICAD_API_SOCKET` is unset, or `None` when
/// this platform's default path holds nothing this user could talk to.
///
/// Returning `None` rather than a guess keeps the "socket path not configured"
/// guidance in place instead of replacing it with a dial failure against an
/// address nobody chose.
///
/// What is returned is a *candidate*, not a proven endpoint. KiCad does not
/// unlink `api.sock` when it exits, so a socket file left by a finished
/// session is indistinguishable from a live one by metadata alone, and this
/// function will return it. The `Ping` that follows then fails within its own
/// bound and the session falls back to file editing — the same outcome as a
/// KiCad that was never running, reached without touching the editor. Proving
/// liveness here instead would mean a second, hand-written handshake against
/// the socket, which is exactly what #498 is.
pub fn detect_ipc_address() -> Option<String> {
    match detect_ipc_endpoint() {
        IpcDetection::Found(address) => Some(address),
        IpcDetection::Ambiguous(_) | IpcDetection::NotFound => None,
    }
}

/// What detection found: one endpoint to use, several that qualify and could
/// not be told apart, or none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcDetection {
    Found(String),
    /// More than one socket qualifies and neither the Ping nor the
    /// `GetOpenDocuments(DOCTYPE_PCB)` probe uniquely identifies one PCB
    /// editor. None is adopted: picking one would be a guess, and the wrong
    /// guess hands the board to another KiCad. Every candidate is reported so
    /// the user can set `ipc_address` to the right one (#374, #87).
    Ambiguous(Vec<String>),
    NotFound,
}

/// Whether a responsive endpoint serves PCB documents.
///
/// KiCad's Project Manager listens on `api.sock` and implements only
/// `API_HANDLER_COMMON` (`Ping`, `GetVersion`, ...), answering `AS_UNHANDLED`
/// to `GetOpenDocuments`, while the PCB editor serves `api-<pid>.sock` with
/// `API_HANDLER_PCB` (#87). Schematic editors likewise answer `AS_UNHANDLED`
/// to `DOCTYPE_PCB`. Only `AS_UNHANDLED` proves an endpoint does not serve PCB
/// documents; any other error (`AS_NOT_READY`, `AS_UNIMPLEMENTED`, timeout)
/// leaves the endpoint undecided so detection never guesses past a busy editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcbEndpointProbe {
    ServesPcb,
    NoPcbHandler,
    Undecided,
}

fn probe_pcb_endpoint(address: &str) -> PcbEndpointProbe {
    match crate::KiCadIpcClient::new(address).get_open_documents() {
        Ok(_) => PcbEndpointProbe::ServesPcb,
        Err(error)
            if crate::ApiStatusError::from_error(&error).is_some_and(|status| {
                status.code == crate::proto::kiapi::common::ApiStatusCode::AsUnhandled as i32
            }) =>
        {
            PcbEndpointProbe::NoPcbHandler
        }
        Err(_) => PcbEndpointProbe::Undecided,
    }
}

/// Detect KiCad's endpoint, reporting ambiguity instead of resolving it by
/// guesswork.
///
/// The candidates are this platform's default `api.sock` paths and, beside
/// each, every live `api-<pid>.sock`: KiCad 10 binds `api.sock` only while it
/// holds `api.lock`, and a lock left by a session that did not exit cleanly —
/// or a Project Manager holding `api.sock` while the PCB editor runs in a
/// separate process (#87) — sends the editor to `api-<pid>.sock` (#374, #23).
/// On Unix, KiCad does not unlink these files on exit, so each `<pid>` is
/// checked for a running process and every candidate must pass the ownership
/// and socket-type check. On Windows, NNG binds each `ipc://` path as a named
/// pipe in `\\.\pipe`, which the kernel destroys automatically when the owning
/// process exits, so listing `\\.\pipe` yields only live `api.sock` and
/// `api-<pid>.sock` endpoints without opening any pipe (#498, #529).
///
/// One candidate is returned as before, unproven. Several are told apart first
/// by the bounded NNG Ping of [`crate::client`], the one handshake this crate
/// performs: exactly one answering is evidence, not a guess. When several
/// answer the Ping, each is asked `GetOpenDocuments(DOCTYPE_PCB)`: if exactly
/// one serves PCB documents and every other answering endpoint explicitly
/// answers `AS_UNHANDLED` (as a Project Manager or Schematic Editor does),
/// that PCB editor endpoint is returned. Otherwise the result is
/// [`IpcDetection::Ambiguous`].
pub fn detect_ipc_endpoint() -> IpcDetection {
    detect_ipc_endpoint_from_defaults(candidate_socket_paths())
}

/// Like [`detect_ipc_endpoint`], scoped to a single `kicad` socket directory
/// (`<kicad_dir>/api.sock` and live `<kicad_dir>/api-<pid>.sock` siblings).
#[doc(hidden)]
pub fn detect_ipc_endpoint_in(kicad_dir: &Path) -> IpcDetection {
    detect_ipc_endpoint_from_defaults(vec![kicad_dir.join("api.sock")])
}

fn detect_ipc_endpoint_from_defaults(defaults: Vec<PathBuf>) -> IpcDetection {
    let candidates = adoptable_candidates_from_defaults(defaults)
        .iter()
        .map(|path| format_address(path))
        .collect::<Vec<_>>();
    detect_candidate_endpoints(&candidates)
}

/// Probe a single snapshot from `candidate_endpoints` or `candidate_endpoints_in`.
#[doc(hidden)]
pub fn detect_candidate_endpoints(candidates: &[String]) -> IpcDetection {
    choose_candidate_endpoint(
        candidates,
        |address| {
            crate::KiCadIpcClient::new(address)
                .ping_outcome()
                .is_responsive()
        },
        probe_pcb_endpoint,
    )
}

/// Classify a candidate snapshot without talking to any candidate. Several
/// qualifying sockets need operation-specific evidence before one can be used.
pub fn unprobed_candidate_endpoint(candidates: &[String]) -> IpcDetection {
    match candidates {
        [] => IpcDetection::NotFound,
        [address] => IpcDetection::Found(address.clone()),
        _ => IpcDetection::Ambiguous(candidates.to_vec()),
    }
}

/// Every endpoint [`detect_ipc_endpoint`] chooses among, as addresses, before
/// any is dialled: a caller that can tell them apart by what they hold, rather
/// than by whether they answer, looks at each.
pub fn candidate_endpoints() -> Vec<String> {
    adoptable_candidates_from_defaults(candidate_socket_paths())
        .iter()
        .map(|path| format_address(path))
        .collect()
}

/// Like [`candidate_endpoints`], scoped to a single `kicad` socket directory.
#[doc(hidden)]
pub fn candidate_endpoints_in(kicad_dir: &Path) -> Vec<String> {
    adoptable_candidates_from_defaults(vec![kicad_dir.join("api.sock")])
        .iter()
        .map(|path| format_address(path))
        .collect()
}

fn adoptable_candidates_from_defaults(defaults: Vec<PathBuf>) -> Vec<PathBuf> {
    #[cfg(unix)]
    {
        let fallbacks = pid_socket_fallbacks(&defaults, pid_is_alive);
        defaults
            .into_iter()
            .chain(fallbacks)
            .filter(|path| is_adoptable(path))
            .collect()
    }
    #[cfg(windows)]
    {
        windows_candidates_among(&defaults, &pipe_names())
    }
    #[cfg(not(any(unix, windows)))]
    {
        defaults
            .into_iter()
            .filter(|path| is_adoptable(path))
            .take(1)
            .collect()
    }
}

/// [`detect_ipc_endpoint`]'s decision with the Ping and PCB-handler probe
/// supplied, so a test can state which candidates answer. The Ping runs only
/// when there is a choice, and `probe_pcb` runs only when several candidates
/// answer the Ping.
#[cfg(all(test, unix))]
fn choose_endpoint(
    candidates: &[PathBuf],
    responds: impl Fn(&str) -> bool,
    probe_pcb: impl Fn(&str) -> PcbEndpointProbe,
) -> IpcDetection {
    let addresses: Vec<String> = candidates.iter().map(|path| format_address(path)).collect();
    choose_candidate_endpoint(&addresses, responds, probe_pcb)
}

fn choose_candidate_endpoint(
    addresses: &[String],
    responds: impl Fn(&str) -> bool,
    probe_pcb: impl Fn(&str) -> PcbEndpointProbe,
) -> IpcDetection {
    match addresses {
        [] => IpcDetection::NotFound,
        [only] => IpcDetection::Found(only.clone()),
        _ => {
            let answering: Vec<&String> = addresses.iter().filter(|a| responds(a)).collect();
            match answering.as_slice() {
                [] => IpcDetection::Ambiguous(addresses.to_vec()),
                [one] => IpcDetection::Found((*one).clone()),
                several => {
                    let mut pcb_servers = Vec::new();
                    let mut undecided = false;
                    for address in several {
                        match probe_pcb(address) {
                            PcbEndpointProbe::ServesPcb => pcb_servers.push(*address),
                            PcbEndpointProbe::NoPcbHandler => {}
                            PcbEndpointProbe::Undecided => undecided = true,
                        }
                        if undecided || pcb_servers.len() > 1 {
                            break;
                        }
                    }
                    if !undecided && pcb_servers.len() == 1 {
                        IpcDetection::Found(pcb_servers[0].clone())
                    } else {
                        IpcDetection::Ambiguous(addresses.to_vec())
                    }
                }
            }
        }
    }
}

/// `api-<pid>.sock` beside each candidate whose `<pid>` is a running process.
/// A socket whose process is gone is left out: KiCad does not unlink these.
#[cfg(unix)]
fn pid_socket_fallbacks(candidates: &[PathBuf], is_alive: impl Fn(i32) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for candidate in candidates {
        let Some(dir) = candidate.parent() else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name
                .to_str()
                .and_then(|name| name.strip_prefix("api-"))
                .and_then(|rest| rest.strip_suffix(".sock"))
                .and_then(|digits| digits.parse::<i32>().ok())
            else {
                continue;
            };
            if pid > 0 && is_alive(pid) {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Whether a process with this id exists. Signal 0 checks without sending
/// anything; `EPERM` means it exists under another account.
#[cfg(unix)]
fn pid_is_alive(pid: i32) -> bool {
    // SAFETY: kill with signal 0 performs only the existence and permission
    // checks and touches no memory.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
fn detect_ipc_address_in(
    candidates: &[PathBuf],
    is_adoptable: impl Fn(&Path) -> bool,
) -> Option<String> {
    candidates
        .iter()
        .find(|path| is_adoptable(path))
        .map(|path| format_address(path))
}

/// Whether this socket belongs to the user running Copperpour.
///
/// A detected socket is adopted as the board endpoint unread, so a path
/// another account can create is a path another account can be handed the
/// board through. The shared-/tmp candidate is the one that matters: its
/// directory is world-writable, so ownership is what separates KiCad's socket
/// from a squatter's.
#[cfg(unix)]
fn is_owned_by_us(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    // SAFETY: geteuid() is always successful and touches no memory.
    let euid = unsafe { libc::geteuid() };
    std::fs::metadata(path).is_ok_and(|meta| meta.uid() == euid)
}

/// Whether a candidate path may be adopted as the board endpoint.
///
/// Metadata only, and deliberately so. Existence alone is not enough — KiCad
/// leaves `api.sock` behind when it exits, and a directory anyone can write to
/// is a directory anyone can drop a socket into — so this asks the filesystem
/// three things it already knows: the path exists, it is a socket rather than
/// some other file, and it belongs to this user.
///
/// What it must not do is connect. KiCad's API server is an NNG `REP` socket,
/// and a raw `AF_UNIX` stream that connects and disappears without completing
/// NNG's handshake leaves that server unable to answer *any* client, KiCad's
/// own `kipy` included, until the editor is restarted (#498). Liveness is the
/// job of the bounded `Ping` in [`crate::client`], which speaks the protocol
/// the endpoint expects and is the only handshake this crate performs.
#[cfg(unix)]
fn is_adoptable(path: &Path) -> bool {
    is_adoptable_owned_by(path, is_owned_by_us)
}

/// [`is_adoptable`] with the ownership rule supplied, so a test can prove the
/// gate refuses a socket that is genuinely live. Faking the *owner* is the
/// only way to do that without a second account, and the alternative — trusting
/// that a guard nothing exercises still holds — is how a guard stops holding.
#[cfg(unix)]
fn is_adoptable_owned_by(path: &Path, is_ours: impl Fn(&Path) -> bool) -> bool {
    use std::os::unix::fs::FileTypeExt;

    if !is_ours(path) {
        return false;
    }
    std::fs::metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

/// The Windows pipe namespace. NNG derives a pipe name by prefixing the
/// `ipc://` path with this, verbatim and separators intact, so the candidate
/// list needs no new entries — only a different place to look them up.
#[cfg(windows)]
const PIPE_NAMESPACE: &str = r"\\.\pipe";

/// Whether a candidate path may be adopted as the board endpoint.
///
/// On Windows the endpoint is not a file. NNG maps `ipc://<path>` to the named
/// pipe `\\.\pipe\<path>`, and with KiCad running the path itself does not
/// exist while that pipe does. Probing the path therefore answered "no" on
/// every Windows install, and a client-launched Copperpour — the shipped PCM
/// package registered with an MCP client, with no `ipc_address` and no
/// `KICAD_API_SOCKET` — took the file fallback on every hybrid tool while
/// KiCad held the board open. That is the one outcome `attempt_ipc_write`'s
/// gate exists to prevent, reached because discovery could not see a
/// reachable transport (#529).
///
/// Enumerating the namespace is the whole check. `FindFirstFileW` over
/// `\\.\pipe` lists names without opening any of them, which keeps the
/// metadata-only rule #498 made non-negotiable — and note that
/// `std::fs::metadata` is *not* metadata-only here: on Windows it opens a
/// handle, which against KiCad's endpoint would consume a server instance.
///
/// Matching is case-insensitive because Windows paths are, and the name KiCad
/// derives comes from its own spelling of the temp directory rather than ours.
///
/// One limit, stated rather than papered over: the pipe namespace is
/// machine-global and any local account may create a name in it, so another
/// user could bind this name before KiCad does and be adopted. Unix answers
/// that with an ownership check; the Windows equivalent needs the pipe's
/// security descriptor, which means opening it. An explicitly configured
/// `ipc_address` has always carried the same exposure, so this is the state of
/// the art on this platform rather than something detection introduces.
#[cfg(all(windows, test))]
fn is_adoptable(path: &Path) -> bool {
    is_adoptable_among(path, pipe_names)
}

/// Every name currently bound in the pipe namespace, or nothing when it cannot
/// be read. `file_name()` returns the bound name verbatim, backslashes and
/// drive letter included, which is exactly the candidate path to compare with.
#[cfg(windows)]
fn pipe_names() -> Vec<std::ffi::OsString> {
    std::fs::read_dir(PIPE_NAMESPACE)
        .map(|entries| entries.flatten().map(|entry| entry.file_name()).collect())
        .unwrap_or_default()
}

/// [`is_adoptable`] with the namespace listing supplied, so a test can state
/// what is bound instead of binding it.
#[cfg(all(windows, test))]
fn is_adoptable_among(path: &Path, names: impl Fn() -> Vec<std::ffi::OsString>) -> bool {
    let wanted = normalize_windows_pipe_name(&path.as_os_str().to_string_lossy());
    names()
        .iter()
        .any(|name| normalize_windows_pipe_name(&name.to_string_lossy()) == wanted)
}

#[cfg(any(windows, test))]
fn normalize_windows_pipe_name(name: &str) -> String {
    let mut parts = Vec::new();
    for part in name.replace('/', "\\").split('\\') {
        if part.is_empty() && !parts.is_empty() {
            continue;
        }
        parts.push(part.to_lowercase());
    }
    parts.join("\\")
}

#[cfg(any(windows, test))]
fn split_windows_pipe_name(name: &str) -> Option<(&str, &str)> {
    let idx = name.rfind(['\\', '/'])?;
    let dir = name[..idx].trim_end_matches(['\\', '/']);
    let file = &name[idx + 1..];
    if dir.is_empty() || file.is_empty() {
        return None;
    }
    Some((dir, file))
}

#[cfg(any(windows, test))]
fn parse_windows_pid_socket(file_name: &str) -> Option<u32> {
    let lower = file_name.to_ascii_lowercase();
    let pid = lower
        .strip_prefix("api-")?
        .strip_suffix(".sock")?
        .parse::<u32>()
        .ok()?;
    (pid > 0).then_some(pid)
}

/// Select the bound default `api.sock` pipes and every sibling `api-<pid>.sock`
/// pipe from a snapshot of `\\.\pipe` names.
///
/// Matching is case-insensitive and treats `/` and `\` as equivalent because
/// KiCad's spelling of `%TEMP%` may differ from ours. Matched pipe names are
/// returned verbatim from `bound_pipes` so NNG dials the exact pipe KiCad
/// bound, with default `api.sock` entries before sorted `api-<pid>.sock`
/// siblings.
#[cfg(any(windows, test))]
fn windows_candidates_among(
    defaults: &[PathBuf],
    bound_pipes: &[std::ffi::OsString],
) -> Vec<PathBuf> {
    let mut primary = Vec::new();
    let mut fallbacks = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();

    for default in defaults {
        let default_str = default.as_os_str().to_string_lossy();
        let wanted_default = normalize_windows_pipe_name(&default_str);
        if let Some(matched) = bound_pipes
            .iter()
            .find(|name| normalize_windows_pipe_name(&name.to_string_lossy()) == wanted_default)
            && seen_keys.insert(wanted_default)
        {
            primary.push(PathBuf::from(matched));
        }
    }

    for default in defaults {
        let default_str = default.as_os_str().to_string_lossy();
        let Some((default_dir, _)) = split_windows_pipe_name(&default_str) else {
            continue;
        };
        let wanted_dir = normalize_windows_pipe_name(default_dir);
        for name in bound_pipes {
            let pipe_str = name.to_string_lossy();
            let Some((pipe_dir, pipe_file)) = split_windows_pipe_name(&pipe_str) else {
                continue;
            };
            if normalize_windows_pipe_name(pipe_dir) != wanted_dir {
                continue;
            }
            if parse_windows_pid_socket(pipe_file).is_some() {
                let key = normalize_windows_pipe_name(&pipe_str);
                if seen_keys.insert(key) {
                    fallbacks.push(PathBuf::from(name));
                }
            }
        }
    }

    fallbacks.sort();
    primary.extend(fallbacks);
    primary
}

/// Neither a Unix socket nor a Windows pipe to look for, so nothing is
/// adopted and `IpcAddressSource::Unresolved` keeps its guidance.
#[cfg(not(any(unix, windows)))]
fn is_adoptable(_path: &Path) -> bool {
    false
}

/// Format a socket path the way KiCad prints it, so a detected address and a
/// pasted one are the same string.
fn format_address(path: &Path) -> String {
    format!("ipc://{}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_start_with_the_temp_dir_socket() {
        let candidates = candidates_in(Path::new("/somewhere/tmp"));
        assert_eq!(
            candidates[0],
            PathBuf::from("/somewhere/tmp/kicad/api.sock")
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn shared_tmp_is_a_fallback_candidate_and_is_not_duplicated() {
        let candidates = candidates_in(Path::new("/var/folders/ab/T"));
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[1], PathBuf::from("/tmp/kicad/api.sock"));

        let candidates = candidates_in(Path::new("/tmp"));
        assert_eq!(candidates.len(), 1);
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn the_shared_tmp_fallback_is_macos_only() {
        // On Linux the temp dir already is /tmp unless TMPDIR redirects it, so
        // the fallback adds no coverage — only a world-writable path anyone
        // could have bound first.
        let candidates = candidates_in(Path::new("/somewhere/else"));
        assert_eq!(
            candidates,
            vec![PathBuf::from("/somewhere/else/kicad/api.sock")]
        );
    }

    #[test]
    #[cfg(unix)]
    fn ownership_gates_the_probe() {
        // Ownership is decided before the connect, so a path that cannot be
        // stat'd is refused rather than dialled.
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_owned_by_us(&dir.path().join("absent.sock")));

        let path = dir.path().join("api.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(is_owned_by_us(&path));
    }

    /// A genuinely foreign-owned path, with no second account to create one.
    ///
    /// Every Unix ships files this user does not own, and `/etc/passwd` is
    /// root's on Linux and macOS alike. It is also not a socket, so this test
    /// alone would pass on either gate; `an_owned_regular_file_is_not_adopted`
    /// is what separates them, by owning its file.
    #[test]
    #[cfg(unix)]
    fn a_foreign_owned_path_is_refused() {
        // SAFETY: geteuid() is always successful and touches no memory.
        if unsafe { libc::geteuid() } == 0 {
            // root owns it, so there is nothing foreign to test against.
            return;
        }
        let foreign = Path::new("/etc/passwd");
        assert!(
            foreign.exists() && !is_owned_by_us(foreign),
            "/etc/passwd must exist and belong to another account"
        );
        assert!(
            !is_adoptable(foreign),
            "a path this user does not own must never be adopted as the board endpoint"
        );
    }

    /// The ownership gate is load-bearing over a socket that would otherwise
    /// pass every other check: a real, listening endpoint whose owner fails it
    /// is still refused. This is the shared-`/tmp` squatter, without a second
    /// account.
    #[test]
    #[cfg(unix)]
    fn a_live_socket_that_fails_the_ownership_check_is_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(is_adoptable(&path), "sanity: this socket is ours");

        assert!(
            !is_adoptable_owned_by(&path, |_| false),
            "a live listener must not be adopted when ownership does not check out"
        );
    }

    #[test]
    #[cfg(unix)]
    fn an_owned_regular_file_is_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-socket");
        std::fs::write(&path, b"regular file").unwrap();

        assert!(is_owned_by_us(&path), "sanity: this process owns the file");
        assert!(
            !is_adoptable(&path),
            "an owned regular file must not be adopted as an IPC socket"
        );
    }

    /// Discovery must never open a stream connection to a candidate.
    ///
    /// KiCad's API server is an NNG REP endpoint. A raw `AF_UNIX` connect that
    /// never completes NNG's handshake leaves that server unable to answer any
    /// client afterwards, KiCad's own `kipy` included, until the editor is
    /// restarted (#498). The probe therefore has to answer from metadata
    /// alone, and the place to prove it is the listener's side: once detection
    /// has run, nothing may be waiting in its accept queue.
    #[test]
    #[cfg(unix)]
    fn detection_never_connects_to_a_candidate() {
        use std::io::ErrorKind;
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();

        let candidates = vec![path.clone()];
        let detected = detect_ipc_address_in(&candidates, is_adoptable);
        assert_eq!(
            detected,
            Some(format_address(&path)),
            "sanity: this socket is ours and is the only candidate"
        );

        match listener.accept() {
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Ok(_) => panic!(
                "detection opened a stream connection to the candidate; against KiCad's \
                 NNG endpoint that is the wedge in #498"
            ),
            Err(error) => panic!("unexpected accept error: {error}"),
        }
    }

    #[test]
    fn discovery_picks_the_first_adoptable_candidate() {
        let candidates = vec![
            PathBuf::from("/first/kicad/api.sock"),
            PathBuf::from("/second/kicad/api.sock"),
        ];
        let detected = detect_ipc_address_in(&candidates, |path| path.starts_with("/second"));
        assert_eq!(detected.as_deref(), Some("ipc:///second/kicad/api.sock"));
    }

    #[test]
    fn discovery_finds_nothing_when_no_candidate_is_adoptable() {
        let candidates = vec![PathBuf::from("/first/kicad/api.sock")];
        assert!(detect_ipc_address_in(&candidates, |_| false).is_none());
    }

    /// The cost of not connecting, asserted rather than left to be discovered.
    ///
    /// KiCad does not unlink `api.sock` on exit, and a socket file with no
    /// listener is byte-for-byte the same metadata as one with a listener, so
    /// discovery adopts it. That address then fails its `Ping` within the
    /// bound and the session falls back to file editing — the outcome a
    /// not-running KiCad produces anyway. Rejecting it here would cost a
    /// connect, and the connect is the bug.
    #[test]
    #[cfg(unix)]
    fn a_socket_left_behind_by_a_closed_kicad_is_still_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");

        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(is_adoptable(&path), "sanity: a bound socket is adoptable");

        drop(listener);
        assert!(path.exists(), "sanity: the file outlives the listener");
        assert!(
            is_adoptable(&path),
            "metadata cannot tell a stale socket from a live one, and this \
             check does not connect to find out"
        );
    }

    /// The candidate is adopted when a pipe carries its name — the case that
    /// answered "no" for every Windows install before #529.
    #[test]
    #[cfg(windows)]
    fn a_pipe_named_for_the_candidate_is_adopted() {
        let path = Path::new(r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock");
        let bound = vec![
            std::ffi::OsString::from(r"some-other-pipe"),
            std::ffi::OsString::from(path),
        ];

        assert!(is_adoptable_among(path, || bound.clone()));
    }

    #[test]
    #[cfg(windows)]
    fn a_candidate_with_no_pipe_is_not_adopted() {
        let path = Path::new(r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock");
        let bound = vec![std::ffi::OsString::from(r"C:\elsewhere\kicad\api.sock")];

        assert!(!is_adoptable_among(path, || bound.clone()));
        // An unreadable namespace lists nothing and adopts nothing, which is
        // the same answer as a KiCad that is not running.
        assert!(!is_adoptable_among(path, Vec::new));
    }

    /// Windows paths are case-insensitive, and the bound name is KiCad's
    /// spelling of the temp directory rather than ours.
    #[test]
    #[cfg(windows)]
    fn pipe_matching_ignores_case_as_windows_paths_do() {
        let path = Path::new(r"C:\Users\Someone\AppData\Local\Temp\kicad\api.sock");
        let bound = vec![std::ffi::OsString::from(
            r"c:\users\someone\appdata\local\temp\kicad\API.SOCK",
        )];

        assert!(is_adoptable_among(path, || bound.clone()));
    }

    /// The Windows counterpart of `detection_never_connects_to_a_candidate`,
    /// against a real pipe server: discovery must find it by name and must not
    /// become a client of it. A connect that never completes NNG's handshake
    /// is what wedged KiCad in #498, and on Windows it would also consume a
    /// server instance of the endpoint.
    ///
    /// Note the pipe name embeds a path that does not exist on disk. That is
    /// the whole point: the endpoint is not a filesystem object, so a
    /// filesystem probe can never see it.
    #[tokio::test]
    #[cfg(windows)]
    async fn detection_finds_a_live_pipe_without_connecting_to_it() {
        use tokio::net::windows::named_pipe::ServerOptions;

        let path = std::env::temp_dir()
            .join(format!("copperpour-529-{}", std::process::id()))
            .join("kicad")
            .join("api.sock");
        let pipe_name = format!(r"{PIPE_NAMESPACE}\{}", path.display());
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
            .expect("bind the pipe KiCad's endpoint would bind");
        assert!(!path.exists(), "sanity: the endpoint is not a file");

        let detected = detect_ipc_address_in(std::slice::from_ref(&path), is_adoptable);
        assert_eq!(
            detected,
            Some(format_address(&path)),
            "a bound pipe carrying the candidate's name must be detected"
        );

        // Nothing connected: the server is still waiting for its first client.
        let connected =
            tokio::time::timeout(std::time::Duration::from_millis(100), server.connect()).await;
        assert!(
            connected.is_err(),
            "detection became a client of the endpoint; against KiCad's NNG server \
             that is the wedge in #498"
        );
    }

    #[test]
    fn windows_candidates_collects_default_and_pid_siblings_only() {
        let default = PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock");
        let bound: Vec<std::ffi::OsString> = [
            r"some-other-pipe",
            r"C:\elsewhere\kicad\api-999.sock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-200.sock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-100.sock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-0.sock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-x.sock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-300.lock",
            r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock",
        ]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();

        let found = windows_candidates_among(&[default], &bound);
        assert_eq!(
            found,
            vec![
                PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock"),
                PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\kicad\api-100.sock"),
                PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\kicad\api-200.sock"),
            ]
        );
    }

    #[test]
    fn windows_candidates_matches_case_and_slash_variants_preserving_bound_name() {
        let default = PathBuf::from(r"C:\Users\Someone\AppData\Local\Temp\kicad\api.sock");
        let bound: Vec<std::ffi::OsString> = [
            r"c:/users/someone/appdata/local/temp//kicad/API.SOCK",
            r"c:\users\someone\appdata\local\temp\kicad\API-42.SOCK",
            r"C:\Users\Someone\AppData\Local\Temp\\kicad\api-42.sock",
        ]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();

        let found = windows_candidates_among(&[default], &bound);
        assert_eq!(
            found,
            vec![
                PathBuf::from(r"c:/users/someone/appdata/local/temp//kicad/API.SOCK"),
                PathBuf::from(r"c:\users\someone\appdata\local\temp\kicad\API-42.SOCK"),
            ]
        );
    }

    #[test]
    fn windows_candidates_finds_pid_sibling_without_default_pipe() {
        let default = PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\kicad\api.sock");
        let bound = vec![std::ffi::OsString::from(
            r"C:\Users\someone\AppData\Local\Temp\kicad\api-42.sock",
        )];

        let found = windows_candidates_among(&[default], &bound);
        assert_eq!(
            found,
            vec![PathBuf::from(
                r"C:\Users\someone\AppData\Local\Temp\kicad\api-42.sock"
            )]
        );
    }

    /// Windows multi-instance discovery: both `api.sock` and `api-<pid>.sock`
    /// pipes are returned by `candidate_endpoints_in` without connecting to
    /// either server (#498, #23).
    #[tokio::test]
    #[cfg(windows)]
    async fn detection_finds_default_and_pid_pipes_without_connecting() {
        use tokio::net::windows::named_pipe::ServerOptions;

        let kicad_dir = std::env::temp_dir()
            .join(format!("copperpour-23-{}", std::process::id()))
            .join("kicad");
        let default_path = kicad_dir.join("api.sock");
        let pid_path = kicad_dir.join(format!("api-{}.sock", std::process::id()));

        let default_server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(format!(r"{PIPE_NAMESPACE}\{}", default_path.display()))
            .expect("bind default pipe");
        let pid_server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(format!(r"{PIPE_NAMESPACE}\{}", pid_path.display()))
            .expect("bind pid fallback pipe");

        let candidates = candidate_endpoints_in(&kicad_dir);
        assert_eq!(
            candidates,
            vec![format_address(&default_path), format_address(&pid_path)],
            "both default and api-<pid>.sock pipes must be discovered"
        );

        for (label, server) in [("default", default_server), ("pid", pid_server)] {
            let connected =
                tokio::time::timeout(std::time::Duration::from_millis(100), server.connect()).await;
            assert!(
                connected.is_err(),
                "discovery connected to {label} pipe; against KiCad's NNG server that wedges it"
            );
        }
    }

    /// With KiCad running, detection works with no configuration at all —
    /// the property #529 is about, and the one no offline test can assert.
    ///
    ///     cargo test -p copperpour-ipc --lib live_kicad -- --ignored --nocapture
    #[test]
    #[cfg(windows)]
    #[ignore = "needs a running KiCad with the API server enabled"]
    fn live_kicad_is_discovered_with_no_configuration() {
        let detected = detect_ipc_address();
        assert!(
            detected.is_some(),
            "no KiCad endpoint discovered; candidates were {:?}",
            candidate_socket_paths()
        );
        let address = detected.unwrap();
        assert!(address.starts_with("ipc://"), "{address}");
        println!("discovered {address}");
    }

    #[test]
    fn detected_address_carries_the_ipc_scheme_kicad_prints() {
        assert_eq!(
            format_address(Path::new("/tmp/kicad/api.sock")),
            "ipc:///tmp/kicad/api.sock"
        );
    }

    #[cfg(any(unix, windows))]
    mod pid_sockets {
        use super::super::*;

        #[cfg(unix)]
        fn touch(dir: &Path, name: &str) -> PathBuf {
            let path = dir.join(name);
            std::fs::write(&path, b"").unwrap();
            path
        }

        #[test]
        #[cfg(unix)]
        fn only_live_pid_sockets_are_fallbacks() {
            let dir = tempfile::tempdir().unwrap();
            let primary = dir.path().join("api.sock");
            touch(dir.path(), "api-100.sock");
            touch(dir.path(), "api-200.sock");
            touch(dir.path(), "api-x.sock");
            touch(dir.path(), "api-300.lock");
            let found = pid_socket_fallbacks(&[primary], |pid| pid == 200);
            assert_eq!(found, vec![dir.path().join("api-200.sock")]);
        }

        #[cfg(unix)]
        fn paths(names: &[&str]) -> Vec<PathBuf> {
            names
                .iter()
                .map(|n| PathBuf::from(format!("/k/{n}")))
                .collect()
        }

        #[test]
        #[cfg(unix)]
        fn one_candidate_is_used_without_a_ping() {
            let chosen = choose_endpoint(
                &paths(&["api-42.sock"]),
                |_| panic!("no ping needed"),
                |_| panic!("no pcb probe needed"),
            );
            assert_eq!(chosen, IpcDetection::Found("ipc:///k/api-42.sock".into()));
        }

        #[test]
        #[cfg(unix)]
        fn the_only_candidate_that_answers_is_used() {
            let chosen = choose_endpoint(
                &paths(&["api.sock", "api-42.sock"]),
                |a| a.ends_with("api-42.sock"),
                |_| panic!("single answering candidate needs no pcb probe"),
            );
            assert_eq!(chosen, IpcDetection::Found("ipc:///k/api-42.sock".into()));
        }

        /// Two live PCB KiCads, or none answering: no guess, every candidate is
        /// reported (#374).
        #[test]
        #[cfg(unix)]
        fn several_candidates_without_one_answer_are_all_reported() {
            let all = vec![
                "ipc:///k/api.sock".to_string(),
                "ipc:///k/api-42.sock".to_string(),
                "ipc:///k/api-43.sock".to_string(),
            ];
            let candidates = paths(&["api.sock", "api-42.sock", "api-43.sock"]);
            assert_eq!(
                choose_endpoint(
                    &candidates,
                    |a| a.contains("api-4"),
                    |_| PcbEndpointProbe::ServesPcb,
                ),
                IpcDetection::Ambiguous(all.clone())
            );
            assert_eq!(
                choose_endpoint(
                    &candidates,
                    |_| false,
                    |_| panic!("no pcb probe when nothing answered ping"),
                ),
                IpcDetection::Ambiguous(all)
            );
        }

        #[test]
        #[cfg(unix)]
        fn no_candidate_is_not_found() {
            assert_eq!(
                choose_endpoint(&[], |_| true, |_| PcbEndpointProbe::ServesPcb),
                IpcDetection::NotFound
            );
        }

        struct MockEndpoint {
            control: nng::Socket,
            worker: Option<std::thread::JoinHandle<()>>,
        }

        impl MockEndpoint {
            fn spawn(
                address: String,
                respond: impl Fn(
                        crate::proto::kiapi::common::ApiRequest,
                    ) -> crate::proto::kiapi::common::ApiResponse
                    + Send
                    + 'static,
            ) -> Self {
                use prost::Message;
                let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
                socket.listen(&address).unwrap();
                let control = socket.clone();
                let worker = std::thread::spawn(move || {
                    while let Ok(msg) = socket.recv() {
                        let Ok(req) =
                            crate::proto::kiapi::common::ApiRequest::decode(msg.as_slice())
                        else {
                            break;
                        };
                        let resp = respond(req);
                        let out = nng::Message::from(resp.encode_to_vec().as_slice());
                        if socket.send(out).is_err() {
                            break;
                        }
                    }
                });
                Self {
                    control,
                    worker: Some(worker),
                }
            }
        }

        impl Drop for MockEndpoint {
            fn drop(&mut self) {
                self.control.close();
                if let Some(worker) = self.worker.take() {
                    let _ = worker.join();
                }
            }
        }

        fn mock_reply(
            status: crate::proto::kiapi::common::ApiStatusCode,
            error: &str,
            message: Option<prost_types::Any>,
        ) -> crate::proto::kiapi::common::ApiResponse {
            crate::proto::kiapi::common::ApiResponse {
                status: Some(crate::proto::kiapi::common::ApiResponseStatus {
                    status: status as i32,
                    error_message: error.to_string(),
                }),
                header: None,
                message,
            }
        }

        fn spawn_unhandled_endpoint(path: &Path) -> MockEndpoint {
            use crate::proto::kiapi::common::ApiStatusCode;
            MockEndpoint::spawn(format_address(path), |req| {
                let cmd = req.message.expect("command");
                if cmd.type_url.ends_with("GetOpenDocuments") {
                    mock_reply(
                        ApiStatusCode::AsUnhandled,
                        "no handler available for request of type kiapi.common.commands.GetOpenDocuments",
                        None,
                    )
                } else {
                    mock_reply(ApiStatusCode::AsOk, "", None)
                }
            })
        }

        fn spawn_pcb_endpoint(path: &Path) -> MockEndpoint {
            use crate::proto::kiapi::common::{commands, ApiStatusCode};
            use prost::Message;
            MockEndpoint::spawn(format_address(path), |req| {
                let cmd = req.message.expect("command");
                if cmd.type_url.ends_with("GetOpenDocuments") {
                    let docs = commands::GetOpenDocumentsResponse {
                        documents: Vec::new(),
                    };
                    mock_reply(
                        ApiStatusCode::AsOk,
                        "",
                        Some(prost_types::Any {
                            type_url:
                                "type.googleapis.com/kiapi.common.commands.GetOpenDocumentsResponse"
                                    .to_string(),
                            value: docs.encode_to_vec(),
                        }),
                    )
                } else {
                    mock_reply(ApiStatusCode::AsOk, "", None)
                }
            })
        }

        #[cfg(unix)]
        fn spawn_status_docs_endpoint(
            path: &Path,
            status: crate::proto::kiapi::common::ApiStatusCode,
        ) -> MockEndpoint {
            use crate::proto::kiapi::common::ApiStatusCode;
            MockEndpoint::spawn(format_address(path), move |req| {
                let cmd = req.message.expect("command");
                if cmd.type_url.ends_with("GetOpenDocuments") {
                    mock_reply(status, "docs status", None)
                } else {
                    mock_reply(ApiStatusCode::AsOk, "", None)
                }
            })
        }

        #[test]
        fn project_manager_and_pcb_editor_selects_pcb_editor() {
            let dir = tempfile::tempdir().unwrap();
            let kicad_dir = dir.path().join("kicad");
            std::fs::create_dir_all(&kicad_dir).unwrap();
            let manager_path = kicad_dir.join("api.sock");
            let pcb_path = kicad_dir.join(format!("api-{}.sock", std::process::id()));

            let _manager = spawn_unhandled_endpoint(&manager_path);
            let _pcb = spawn_pcb_endpoint(&pcb_path);

            let detected = detect_ipc_endpoint_in(&kicad_dir);
            assert_eq!(detected, IpcDetection::Found(format_address(&pcb_path)));
        }

        #[test]
        #[cfg(unix)]
        fn probing_keeps_the_candidate_snapshot_when_paths_disappear() {
            let dir = tempfile::tempdir().unwrap();
            let first = dir.path().join("api.sock");
            let second = dir.path().join(format!("api-{}.sock", std::process::id()));
            let listener_a = std::os::unix::net::UnixListener::bind(&first).unwrap();
            let listener_b = std::os::unix::net::UnixListener::bind(&second).unwrap();
            let snapshot = candidate_endpoints_in(dir.path());
            assert_eq!(snapshot.len(), 2);
            drop((listener_a, listener_b));
            std::fs::remove_file(first).unwrap();
            std::fs::remove_file(second).unwrap();
            assert!(candidate_endpoints_in(dir.path()).is_empty());
            assert_eq!(
                detect_candidate_endpoints(&snapshot),
                IpcDetection::Ambiguous(snapshot)
            );
        }

        #[test]
        #[cfg(unix)]
        fn project_manager_schematic_and_pcb_editor_selects_pcb_editor() {
            let dir = tempfile::tempdir().unwrap();
            let kicad_dir = dir.path().join("kicad");
            std::fs::create_dir_all(&kicad_dir).unwrap();
            let manager_path = kicad_dir.join("api.sock");
            let sch_path = kicad_dir.join("api-1.sock");
            let pcb_path = kicad_dir.join("api-2.sock");

            let _manager = spawn_unhandled_endpoint(&manager_path);
            let _sch = spawn_unhandled_endpoint(&sch_path);
            let _pcb = spawn_pcb_endpoint(&pcb_path);

            let detected = choose_endpoint(
                &[manager_path, sch_path, pcb_path.clone()],
                |address| {
                    crate::KiCadIpcClient::new(address)
                        .ping_outcome()
                        .is_responsive()
                },
                probe_pcb_endpoint,
            );
            assert_eq!(detected, IpcDetection::Found(format_address(&pcb_path)));
        }

        #[test]
        #[cfg(unix)]
        fn two_pcb_editors_beside_project_manager_stay_ambiguous() {
            let dir = tempfile::tempdir().unwrap();
            let kicad_dir = dir.path().join("kicad");
            std::fs::create_dir_all(&kicad_dir).unwrap();
            let manager_path = kicad_dir.join("api.sock");
            let pcb1_path = kicad_dir.join("api-1.sock");
            let pcb2_path = kicad_dir.join("api-2.sock");

            let _manager = spawn_unhandled_endpoint(&manager_path);
            let _pcb1 = spawn_pcb_endpoint(&pcb1_path);
            let _pcb2 = spawn_pcb_endpoint(&pcb2_path);

            let detected = choose_endpoint(
                &[manager_path.clone(), pcb1_path.clone(), pcb2_path.clone()],
                |address| {
                    crate::KiCadIpcClient::new(address)
                        .ping_outcome()
                        .is_responsive()
                },
                probe_pcb_endpoint,
            );
            assert_eq!(
                detected,
                IpcDetection::Ambiguous(vec![
                    format_address(&manager_path),
                    format_address(&pcb1_path),
                    format_address(&pcb2_path),
                ])
            );
        }

        #[test]
        #[cfg(unix)]
        fn undecided_endpoint_prevents_guessing_pcb_editor() {
            use crate::proto::kiapi::common::ApiStatusCode;
            for status in [ApiStatusCode::AsNotReady, ApiStatusCode::AsUnimplemented] {
                let dir = tempfile::tempdir().unwrap();
                let kicad_dir = dir.path().join("kicad");
                std::fs::create_dir_all(&kicad_dir).unwrap();
                let manager_path = kicad_dir.join("api.sock");
                let pcb_path = kicad_dir.join("api-1.sock");
                let busy_path = kicad_dir.join("api-2.sock");

                let _manager = spawn_unhandled_endpoint(&manager_path);
                let _pcb = spawn_pcb_endpoint(&pcb_path);
                let _busy = spawn_status_docs_endpoint(&busy_path, status);

                let detected = choose_endpoint(
                    &[manager_path.clone(), pcb_path.clone(), busy_path.clone()],
                    |address| {
                        crate::KiCadIpcClient::new(address)
                            .ping_outcome()
                            .is_responsive()
                    },
                    probe_pcb_endpoint,
                );
                assert_eq!(
                    detected,
                    IpcDetection::Ambiguous(vec![
                        format_address(&manager_path),
                        format_address(&pcb_path),
                        format_address(&busy_path),
                    ]),
                    "status {status:?} must stay Ambiguous"
                );
            }
        }

        #[test]
        #[cfg(unix)]
        fn project_manager_and_schematic_without_pcb_editor_stay_ambiguous() {
            let dir = tempfile::tempdir().unwrap();
            let kicad_dir = dir.path().join("kicad");
            std::fs::create_dir_all(&kicad_dir).unwrap();
            let manager_path = kicad_dir.join("api.sock");
            let sch_path = kicad_dir.join("api-1.sock");

            let _manager = spawn_unhandled_endpoint(&manager_path);
            let _sch = spawn_unhandled_endpoint(&sch_path);

            let detected = choose_endpoint(
                &[manager_path.clone(), sch_path.clone()],
                |address| {
                    crate::KiCadIpcClient::new(address)
                        .ping_outcome()
                        .is_responsive()
                },
                probe_pcb_endpoint,
            );
            assert_eq!(
                detected,
                IpcDetection::Ambiguous(vec![
                    format_address(&manager_path),
                    format_address(&sch_path),
                ])
            );
        }
    }
}
