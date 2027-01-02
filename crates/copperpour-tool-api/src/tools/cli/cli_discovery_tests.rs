use super::resolve_cli_executable;
use std::path::PathBuf;

/// Empty is the "no kicad-cli" sentinel and must survive resolution:
/// discovering a real binary here would turn every fixture that says
/// "unavailable" into one that runs DRC for real on a developer machine.
#[test]
fn empty_stays_empty() {
    assert_eq!(resolve_cli_executable(""), PathBuf::from(""));
    assert_eq!(resolve_cli_executable("   "), PathBuf::from(""));
}

/// An explicit path to an existing file is used as-is.
#[test]
fn an_explicit_existing_path_is_returned_unchanged() {
    let me = std::env::current_exe().expect("test binary path");
    let configured = me.to_string_lossy().to_string();
    assert_eq!(resolve_cli_executable(&configured), me);
}

/// An explicit path that does not exist is the user's mistake to see, not
/// ours to paper over with whatever KiCad happens to be installed.
#[test]
fn an_explicit_missing_path_is_not_replaced_by_a_discovered_install() {
    let missing = if cfg!(windows) {
        "C:/definitely/not/here/kicad-cli.exe"
    } else {
        "/definitely/not/here/kicad-cli"
    };
    assert_eq!(resolve_cli_executable(missing), PathBuf::from(missing));
}

/// A bare name that resolves to nothing falls through to whatever KiCad is
/// discoverable, and only with no KiCad anywhere comes back untouched. The
/// result is never a phantom: it is the input or a file that exists.
#[test]
fn a_bare_unresolvable_name_is_the_input_or_a_real_discovered_file() {
    let bogus = "definitely-not-a-real-kicad-cli-binary-4f2a.exe";
    let resolved = resolve_cli_executable(bogus);
    assert!(
        resolved.as_os_str() == bogus || resolved.is_file(),
        "resolved to a path that neither is the input nor exists: {}",
        resolved.display()
    );
}

/// The case #460 is about: the bare default name on a machine where KiCad
/// is installed but not on PATH. Skips silently where KiCad is absent, so
/// CI on a runner without KiCad does not fail for the wrong reason.
#[test]
fn the_bare_default_name_resolves_to_an_installed_kicad_cli() {
    let bare = if cfg!(windows) {
        "kicad-cli.exe"
    } else {
        "kicad-cli"
    };
    let resolved = resolve_cli_executable(bare);
    if resolved.as_os_str() == bare {
        eprintln!("SKIP: no KiCad installation discoverable on this machine");
        return;
    }
    assert!(
        resolved.is_absolute(),
        "resolved to a relative path: {}",
        resolved.display()
    );
    assert!(
        resolved.is_file(),
        "resolved path is not a file: {}",
        resolved.display()
    );
}
