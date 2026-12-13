use std::path::Path;
use std::time::{Duration, SystemTime};
/// KiCad 10.0.6 loads these ranges and resets anything outside them to the
/// default (measured with pcbnew's loader, see the PRs and #152). They are the
/// promise, not a mirror of the code.
pub const RANGES: [(&str, f64, f64); 10] = [
    ("min_clearance", 0.0, 25.0),
    ("min_trace_width", 0.0, 25.0),
    ("min_via_drill", 0.0, 25.0),
    ("min_via_size", 0.0, 25.0),
    ("min_hole_to_hole", 0.0, 10.0),
    ("min_via_annular_width", 0.0, 25.0),
    ("min_hole_clearance", 0.0, 100.0),
    ("min_copper_edge_clearance", -0.01, 25.0),
    ("min_text_height", 0.0, 100.0),
    ("min_text_thickness", 0.0, 25.0),
];

/// Backdate the file, so a rewrite with identical bytes still shows.
pub fn backdate(path: &Path) -> SystemTime {
    let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(then)
        .unwrap();
    then
}

pub fn assert_untouched(path: &Path, bytes: &[u8], mtime: SystemTime, why: &str) {
    assert_eq!(std::fs::read(path).unwrap(), bytes, "{why}");
    assert_eq!(
        std::fs::metadata(path).unwrap().modified().unwrap(),
        mtime,
        "{why}: the project file was rewritten"
    );
}
