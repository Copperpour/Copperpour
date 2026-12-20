use super::{
    compare_page_numbers, load_saved_hierarchy, natural_compare, page_as_integer, read_page_number,
    saved_sheet_instances,
};
use std::cmp::Ordering::{Equal, Greater, Less};

/// One visit per recorded page, in walk order; visit `i` has file `i`.
fn visits(recorded: &[Option<&str>]) -> Vec<(String, usize, Option<String>)> {
    recorded
        .iter()
        .enumerate()
        .map(|(i, page)| (format!("/{i}"), i, page.map(str::to_string)))
        .collect()
}

/// The instances built from `recorded`, as (file, page, sheet number).
#[track_caller]
fn assert_repaired(recorded: &[Option<&str>], expected: &[(usize, &str, i64)]) {
    let instances = saved_sheet_instances(visits(recorded));
    let got: Vec<(usize, &str, i64)> = instances
        .iter()
        .map(|i| (i.file, i.page.as_str(), i.sheet_number))
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn a_page_record_is_read_without_whitespace() {
    assert_eq!(read_page_number(""), "#");
    assert_eq!(read_page_number(" 1\r\n\t2 "), "12");
    assert_eq!(read_page_number(" "), "", "only an empty record is #");
    assert_eq!(read_page_number("A.1"), "A.1");
}

#[test]
fn a_page_is_an_integer_only_when_all_of_it_is() {
    assert_eq!(page_as_integer("+3"), Some(3));
    assert_eq!(page_as_integer("-1"), Some(-1));
    assert_eq!(page_as_integer("007"), Some(7));
    assert_eq!(page_as_integer("9223372036854775807"), Some(i64::MAX));
    for page in ["", " 3", "3 ", "3a", "+", "-", "#", "9223372036854775808"] {
        assert_eq!(page_as_integer(page), None, "{page:?}");
    }
}

#[test]
fn natural_order_compares_digit_runs_by_value() {
    assert_eq!(natural_compare("A9", "A10"), Less);
    assert_eq!(natural_compare("a01", "a1"), Equal, "leading zeros");
    assert_eq!(natural_compare("x", "1"), Greater);
    assert_eq!(
        natural_compare("99999999999999999999", "100000000000000000000"),
        Less,
        "runs longer than any integer"
    );
    assert_eq!(natural_compare("a!", "a1"), Less, "! is below 1");
    assert_eq!(natural_compare("", ""), Equal);
    assert_eq!(natural_compare("", "A"), Less);
    assert_eq!(natural_compare("é", "z"), Greater, "by code point");
}

#[test]
fn integer_pages_come_before_every_other_page() {
    assert_eq!(compare_page_numbers("A", "A"), Equal);
    assert_eq!(compare_page_numbers("99", ""), Less);
    assert_eq!(compare_page_numbers("", "1"), Greater);
    assert_eq!(compare_page_numbers("+3", "3"), Equal);
    assert_eq!(
        compare_page_numbers("", "A"),
        Less,
        "the empty page is a name"
    );
    assert_eq!(compare_page_numbers("a1", "a01"), Equal);
}

#[test]
fn empty_pages_are_numbered_in_walk_order() {
    assert_repaired(
        &[None, None, None],
        &[(0, "1", 1), (1, "2", 2), (2, "3", 3)],
    );
}

#[test]
fn a_repeated_page_stays_with_the_first_in_page_order() {
    let instances = saved_sheet_instances(visits(&[Some("2"), Some("2"), Some("1")]));
    let got: Vec<(&str, usize, Option<&str>, &str, i64)> = instances
        .iter()
        .map(|i| {
            (
                i.path.as_str(),
                i.file,
                i.page_in_file.as_deref(),
                i.page.as_str(),
                i.sheet_number,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("/2", 2, Some("1"), "1", 1),
            ("/0", 0, Some("2"), "2", 2),
            ("/1", 1, Some("2"), "3", 3),
        ]
    );
}

#[test]
fn a_given_page_skips_every_recorded_page() {
    assert_repaired(
        &[None, Some("1"), None, Some("3")],
        &[(1, "1", 1), (0, "2", 2), (3, "3", 3), (2, "4", 4)],
    );
    // "#" is a page like any other: kept once, sorted after the integers.
    assert_repaired(
        &[Some("#"), Some("1"), Some("#")],
        &[(1, "1", 1), (2, "2", 2), (0, "#", 3)],
    );
}

#[test]
fn pages_repeat_only_as_identical_text() {
    assert_repaired(&[Some("2"), Some("02")], &[(0, "2", 2), (1, "02", 2)]);
    // "1" is not reserved by "01", so the empty page is given it; the
    // result ties go by walk order, not by the page order before repair.
    assert_repaired(&[Some("01"), None], &[(0, "01", 1), (1, "1", 1)]);
    assert_repaired(&[None, Some("01")], &[(0, "1", 1), (1, "01", 1)]);
}

#[test]
fn a_page_that_is_no_integer_is_numbered_by_its_position() {
    assert_repaired(
        &[Some("10"), Some("A"), Some("5"), Some("A2")],
        &[(2, "5", 5), (0, "10", 10), (1, "A", 3), (3, "A2", 4)],
    );
    assert_repaired(
        &[Some("4294967297"), Some("2147483648"), Some("-7")],
        &[
            (2, "-7", -7),
            (1, "2147483648", -2147483648),
            (0, "4294967297", 1),
        ],
    );
}

#[test]
fn pages_compare_as_eeschema_compares_them() {
    assert_eq!(compare_page_numbers("2", "10"), Less);
    assert_eq!(
        compare_page_numbers("10", "A"),
        Less,
        "numbers before names"
    );
    assert_eq!(compare_page_numbers("-1", "1"), Less, "a sign is a number");
    assert_eq!(compare_page_numbers("02", "2"), Equal);
    assert_eq!(
        compare_page_numbers("A9", "A10"),
        Less,
        "digit runs by value"
    );
    assert_eq!(
        natural_compare("B", "a"),
        Less,
        "case-sensitive, by code point"
    );
    assert_eq!(natural_compare("1.2", "1.10"), Less);
    assert_eq!(natural_compare("A", "A1"), Less, "a prefix sorts first");
    assert_eq!(natural_compare("A1b", "A1"), Greater);
}

#[test]
fn a_nested_hierarchy_is_walked_in_eeschemas_page_order() {
    // The nested fixture: the root on page 1; bank as south (2) and north
    // (10); cell as east (3) and west (4) under south, west (11) and east
    // (12) under north. Each file is read once, in walk order. Every
    // instance's page is the one its parent's sheet block records for
    // that parent's own path: east's block lists north's page 12 first.
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in [
        (
            "nested_pages.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
            ),
        ),
        (
            "bank.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"
            ),
        ),
        (
            "cell.kicad_sch",
            include_str!(
                "../../../../copperpour-core/tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"
            ),
        ),
    ] {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    let saved = load_saved_hierarchy(&dir.path().join("nested_pages.kicad_sch")).unwrap();
    let files: Vec<&str> = saved
        .files
        .iter()
        .map(|file| file.path.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(
        files,
        ["nested_pages.kicad_sch", "bank.kicad_sch", "cell.kicad_sch"]
    );
    let root = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
    let north = format!("{root}/8cca053b-d9dc-44e3-a2d7-e24a663aa548");
    let south = format!("{root}/ed5b7508-65bd-450d-b053-99de75ca07ff");
    let (east, west) = (
        "/380650f1-fcab-4acf-8bbe-d7c7771fd834",
        "/69a89bb1-464e-4f4e-948b-24cc8540975b",
    );
    let (south_east, south_west) = (format!("{south}{east}"), format!("{south}{west}"));
    let (north_west, north_east) = (format!("{north}{west}"), format!("{north}{east}"));
    let got: Vec<(&str, Option<&str>, &str, usize, i64)> = saved
        .instances
        .iter()
        .map(|i| {
            (
                i.path.as_str(),
                i.page_in_file.as_deref(),
                i.page.as_str(),
                i.file,
                i.sheet_number,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (root, Some("1"), "1", 0, 1),
            (south.as_str(), Some("2"), "2", 1, 2),
            (south_east.as_str(), Some("3"), "3", 2, 3),
            (south_west.as_str(), Some("4"), "4", 2, 4),
            (north.as_str(), Some("10"), "10", 1, 10),
            (north_west.as_str(), Some("11"), "11", 2, 11),
            (north_east.as_str(), Some("12"), "12", 2, 12),
        ]
    );
}
