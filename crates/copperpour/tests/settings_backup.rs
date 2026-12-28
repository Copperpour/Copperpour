//! The settings backup (#1993) through the real executable in a plugin folder.

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

fn copperpour(root: &Path, args: &[&str]) -> Command {
    let exe = root.join("plugin/bin/copperpour");
    let mut command = Command::new(exe.with_extension(std::env::consts::EXE_EXTENSION));
    command
        .args(args)
        .current_dir(root)
        .env("COPPERPOUR_HOME", root)
        .env("APPDATA", root)
        .env("COPPERPOUR_STATE_DIR", root.join("state"))
        .env_remove("RUST_LOG")
        .stdin(Stdio::null());
    command
}

/// Start the server, which ends with its input, and return its log.
fn serve(root: &Path, args: &[&str]) -> String {
    let output = copperpour(root, &[&["--stdio"], args].concat())
        .output()
        .unwrap();
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{log}");
    log
}

/// Open Settings, save `fields` if there are any, and return what it showed.
fn open_settings(root: &Path, args: &[&str], fields: Option<Value>) -> Value {
    let args = [&["settings", "--no-browser"], args].concat();
    let mut command = copperpour(root, &args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // Nobody reads its warnings, which must not matter.
    drop(child.stderr.take());
    let mut url = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut url).unwrap();
    let (host, key) = url.trim()["http://".len()..].split_once("/#").unwrap();
    let request = |method: &str, body: &str| -> Value {
        let mut socket = TcpStream::connect(host).unwrap();
        let timeout = Some(Duration::from_secs(60));
        socket.set_read_timeout(timeout).unwrap();
        write!(
            socket,
            "{method} /settings HTTP/1.1\r\nHost: {host}\r\nX-Settings-Token: {key}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let state = request("GET", "");
    if let Some(fields) = fields {
        let changes = json!({"revision": state["revision"], "fields": fields});
        request("PUT", &changes.to_string());
    }
    child.kill().unwrap();
    child.wait().unwrap();
    state
}

#[test]
fn a_restore_is_reported_in_the_log_and_in_settings() {
    // Beside the binary, so a hard link can stand in for a copy.
    let temp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = temp.path();
    let binary = Path::new(env!("CARGO_BIN_EXE_copperpour"));
    let exe = root.join("plugin/bin").join(binary.file_name().unwrap());
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::hard_link(binary, &exe)
        .or_else(|_| fs::copy(binary, &exe).map(drop))
        .unwrap();
    fs::write(root.join("plugin/plugin.json"), "{}").unwrap();
    let state = if cfg!(windows) {
        "copperpour"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/copperpour"
    } else {
        ".copperpour"
    };
    let store = root.join(state).join("plugin-settings");
    let settings = root.join("plugin/settings.json");
    let saved = r#"{ "log_level": "warn" }"#;
    fs::write(&settings, saved).unwrap();

    // A backup that cannot be written costs a warning, not the server.
    fs::create_dir_all(store.parent().unwrap()).unwrap();
    fs::write(&store, "").unwrap();
    assert!(serve(root, &[]).contains("KiCad plugin settings backup"));
    open_settings(root, &[], Some(json!({})));
    fs::remove_file(&store).unwrap();
    assert!(!serve(root, &[]).contains("backup"));

    // What the first start after a retried update finds.
    let copy = fs::read_dir(&store)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let backup = || -> Value { serde_json::from_slice(&fs::read(&copy).unwrap()).unwrap() };
    let mut older = backup();
    older["version"] = json!("0.0.1");
    fs::write(&copy, older.to_string()).unwrap();
    fs::remove_file(&settings).unwrap();
    // With settings from elsewhere, neither Settings nor a server touches it.
    let other = ["--config", "other.json"];
    open_settings(root, &other, Some(json!({"log_level": "info"})));
    assert!(root.join("other.json").exists() && !settings.exists());
    serve(root, &other);
    assert!(!settings.exists());
    let log = serve(root, &[]);
    assert!(log.contains("restored it from its backup"), "{log}");
    assert_eq!(fs::read_to_string(&settings).unwrap(), saved);

    // A page for another file neither shows the notice nor uses it up.
    assert_eq!(open_settings(root, &other, None)["restored"], false);
    let page = open_settings(root, &[], Some(json!({"log_level": "error"})));
    assert_eq!(page["restored"], true);
    let saved = fs::read_to_string(&settings).unwrap();
    assert!(saved.contains("error"));
    assert_eq!(backup()["settings"], saved);
    assert_eq!(open_settings(root, &[], None)["restored"], false);
}
