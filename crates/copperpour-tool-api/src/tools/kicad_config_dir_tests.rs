use super::{choose_kicad_config_base, select_kicad_config_dir};
use std::ffi::OsStr;
use std::path::PathBuf;

#[test]
fn an_absolute_kicad_config_home_wins() {
    let home = tempfile::tempdir().unwrap();
    let platform = PathBuf::from("/platform/kicad");
    assert_eq!(
        choose_kicad_config_base(Some(home.path().as_os_str()), Some(platform)),
        Some(home.path().to_path_buf())
    );
    assert_eq!(
        choose_kicad_config_base(Some(home.path().as_os_str()), None),
        Some(home.path().to_path_buf())
    );
}

#[test]
fn a_relative_or_unset_kicad_config_home_is_ignored() {
    let platform = tempfile::tempdir().unwrap().path().join("kicad");
    for config_home in [
        Some(OsStr::new("relative/kicad")),
        Some(OsStr::new("")),
        None,
    ] {
        assert_eq!(
            choose_kicad_config_base(config_home, Some(platform.clone())),
            Some(platform.clone())
        );
    }
    assert_eq!(
        choose_kicad_config_base(Some(OsStr::new("relative/kicad")), None),
        None
    );
}

fn base_with(dirs: &[&str]) -> tempfile::TempDir {
    let base = tempfile::tempdir().unwrap();
    for dir in dirs {
        std::fs::create_dir_all(base.path().join(dir)).unwrap();
    }
    base
}

#[test]
fn a_stable_dir_alone_is_selected() {
    let base = base_with(&["9.0", "10.0"]);
    assert_eq!(
        select_kicad_config_dir(base.path(), None),
        base.path().join("10.0")
    );
}

#[test]
fn a_nightly_dir_beats_an_older_stable_dir() {
    let base = base_with(&["10.0", "10.99", "9.0"]);
    assert_eq!(
        select_kicad_config_dir(base.path(), None),
        base.path().join("10.99")
    );
}

#[test]
fn the_running_version_is_used_with_or_without_its_dir() {
    let base = base_with(&["10.0", "10.99"]);
    for (running, dir) in [((10, 0), "10.0"), ((10, 99), "10.99"), ((9, 0), "9.0")] {
        assert_eq!(
            select_kicad_config_dir(base.path(), Some(running)),
            base.path().join(dir)
        );
    }
}

#[test]
fn the_next_major_beats_the_nightly() {
    let base = base_with(&["10.99", "11.0"]);
    assert_eq!(
        select_kicad_config_dir(base.path(), None),
        base.path().join("11.0")
    );
}

#[test]
fn non_version_names_and_files_are_ignored() {
    let base = base_with(&["9.0", "99", "10.0.bak", "colors", "11.x", "v12.0"]);
    std::fs::write(base.path().join("12.0"), "not a dir").unwrap();
    assert_eq!(
        select_kicad_config_dir(base.path(), None),
        base.path().join("9.0")
    );
}

#[test]
fn an_empty_or_missing_base_falls_back_to_10_0() {
    let base = base_with(&[]);
    assert_eq!(
        select_kicad_config_dir(base.path(), None),
        base.path().join("10.0")
    );
    let missing = base.path().join("missing");
    assert_eq!(
        select_kicad_config_dir(&missing, None),
        missing.join("10.0")
    );
}
