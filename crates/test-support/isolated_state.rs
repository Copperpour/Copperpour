/// Run the test body in a child with isolated document locks and leave the
/// parallel test runner's environment alone.
pub(crate) fn ran_in_child(test_module: &str, test: &str) -> bool {
    const CHILD: &str = "COPPERPOUR_TEST_ISOLATED_STATE";
    let module = test_module.split_once("::").unwrap().1;
    let name = format!("{module}::{test}");
    if std::env::var(CHILD).as_deref() == Ok(&name) {
        return false;
    }

    let state = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .env(CHILD, &name)
        .env("COPPERPOUR_STATE_DIR", state.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.lines().any(|line| line == "running 1 test"),
        "{name} exited with {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
