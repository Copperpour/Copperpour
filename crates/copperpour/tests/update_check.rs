//! Copperpour asks GitHub for the latest release only when the user requests it.

use serde_json::json;
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

#[path = "../../test-support/refusing_proxy.rs"]
mod refusing_proxy;
use refusing_proxy::RefusingProxy;

fn copperpour(home: &Path, proxy: &RefusingProxy) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_copperpour"));
    command
        .env("HOME", home)
        .env("COPPERPOUR_HOME", home)
        .env("COPPERPOUR_STATE_DIR", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("KICAD_CONFIG_HOME", home.join("kicad"))
        .env("APPDATA", home.join("Roaming"))
        .env("LOCALAPPDATA", home.join("Local"))
        .envs(proxy.env())
        .current_dir(home);
    command
}

#[test]
fn status_contacts_github_only_with_the_flag() {
    let temp = tempfile::tempdir().unwrap();
    let proxy = RefusingProxy::start();
    let skills = temp.path().join("skills");
    let status = |flags: &[&str]| {
        copperpour(temp.path(), &proxy)
            .args(["status", "--skills-dir"])
            .arg(&skills)
            .args(flags)
            .output()
            .unwrap()
    };

    let plain = status(&[]);
    assert!(plain.status.success());
    assert_eq!(proxy.requests(), [""; 0]);

    let checked = status(&["--check-update"]);
    let stderr = String::from_utf8(checked.stderr).unwrap();
    assert_eq!(checked.status.code(), Some(1), "{stderr}");
    assert_eq!(checked.stdout, plain.stdout, "the status is still printed");
    if cfg!(feature = "update-check") {
        assert_eq!(proxy.requests(), ["CONNECT api.github.com:443 HTTP/1.1"]);
        assert!(stderr.contains("Could not check for updates"), "{stderr}");
        assert!(stderr.contains("GitHub could not be reached"), "{stderr}");
    } else {
        assert_eq!(proxy.requests(), [""; 0]);
        assert!(stderr.contains("no online update check"), "{stderr}");
    }
}

/// Minimal containers and build sandboxes have no CA certificates.
#[cfg(all(target_os = "linux", feature = "update-check"))]
#[test]
fn missing_ca_certificates_are_named() {
    let temp = tempfile::tempdir().unwrap();
    let proxy = RefusingProxy::start();
    let output = copperpour(temp.path(), &proxy)
        .args(["status", "--skills-dir"])
        .arg(temp.path().join("skills"))
        .arg("--check-update")
        .env("SSL_CERT_FILE", temp.path().join("absent.pem"))
        .env("SSL_CERT_DIR", temp.path().join("absent"))
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("CA certificates"), "{stderr}");
    assert_eq!(proxy.requests(), [""; 0]);
}

#[test]
fn only_status_takes_the_flag_and_only_once() {
    let temp = tempfile::tempdir().unwrap();
    let proxy = RefusingProxy::start();
    for args in [
        &["init", "--check-update"][..],
        &["uninstall", "--check-update"],
        &["status", "--check-update", "--check-update"],
    ] {
        let output = copperpour(temp.path(), &proxy).args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert_eq!(proxy.requests(), [""; 0], "{args:?}");
    }
}

#[test]
fn the_mcp_server_never_checks_for_updates() {
    let temp = tempfile::tempdir().unwrap();
    let proxy = RefusingProxy::start();
    let mut child = copperpour(temp.path(), &proxy)
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "update-check-test", "version": "0"}
            }),
        ),
        (
            2,
            "tools/call",
            json!({"name": "get_installation_info", "arguments": {}}),
        ),
    ] {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").unwrap();
        let answer = stdout
            .by_ref()
            .map(Result::unwrap)
            .find(|line| line.contains(&format!("\"id\":{id}")))
            .expect("the server answers");
        assert!(answer.contains("\"result\""), "{answer}");
    }
    drop(stdin);
    child.wait().unwrap();
    assert_eq!(proxy.requests(), [""; 0]);
}
