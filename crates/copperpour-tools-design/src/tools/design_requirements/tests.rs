use super::{
    Finding, Parts, Status, check, parse_requirements, read_farads, read_value, same_value,
};
use crate::tools::sch_analysis::{ProjectPart, ProjectPin};
use serde_json::{Value, json};

/// A part by its pins, each `(number, name, net)` with `""` for no net.
fn part(value: &str, pins: &[(&str, &str, &str)]) -> ProjectPart {
    ProjectPart {
        value: value.to_owned(),
        dnp: false,
        exclude_from_board: false,
        pins: pins
            .iter()
            .map(|(number, name, net)| ProjectPin {
                number: (*number).to_owned(),
                name: (*name).to_owned(),
                net: (!net.is_empty()).then(|| (*net).to_owned()),
            })
            .collect(),
    }
}

fn two_pin(value: &str, a: &str, b: &str) -> ProjectPart {
    part(value, &[("1", "~", a), ("2", "~", b)])
}

fn design() -> Parts {
    let unfitted = |value: &str, a: &str, b: &str| ProjectPart {
        dnp: true,
        ..two_pin(value, a, b)
    };
    let mut off_board = two_pin("100nF", "+1V8", "GND");
    off_board.exclude_from_board = true;
    [
        (
            "U1",
            part(
                "MCU",
                &[
                    ("1", "VDD", "+3V3"),
                    ("2", "VDD", "+3V3"),
                    ("3", "~{RESET}", "/NRST"),
                    ("4", "NC", ""),
                    ("5", "VREF", "/VREF"),
                    ("6", "VSS", "GND"),
                    ("7", "VDD_IO", "+1V8"),
                    ("8", "AVDD", "+1V8"),
                    ("9", "AVDD", "+3V3"),
                    ("10", "SHLD", ""),
                    ("11", "SHLD", "GND"),
                    // Named as another pin is numbered.
                    ("12", "3", "GND"),
                    ("13", "Q", "/Q"),
                    ("14", "~{Q}", "/NQ"),
                ],
            ),
        ),
        ("C1", two_pin("100nF 16V", "+3V3", "GND")),
        ("C2", two_pin("4u7", "GND", "+3V3")),
        ("C3", unfitted("100nF", "+3V3", "GND")),
        ("C4", two_pin("see note", "/VREF", "GND")),
        ("C5", two_pin("100", "/VREF", "GND")),
        ("C6", off_board),
        ("R1", two_pin("4k7", "/NRST", "+3V3")),
        ("R2", two_pin("10k", "/A", "/B")),
        ("R3", two_pin("1k", "/A", "/B")),
        ("R4", two_pin("tbd", "/C", "/D")),
        ("R5", unfitted("150", "/E", "/F")),
        ("R6", two_pin("10K", "/B", "/A")),
        ("R7", unfitted("150", "/E", "/G")),
        ("R8", two_pin("1k", "/E", "/G")),
        ("R9", unfitted("150", "/F", "/G")),
        ("R10", two_pin("tbd", "/F", "/G")),
        ("RN1", two_pin("4k7", "/NRST", "+3V3")),
        // One pin on two pads, then four pins.
        (
            "R11",
            part(
                "10k",
                &[("1", "~", "/H"), ("1", "~", "/H"), ("2", "~", "/J")],
            ),
        ),
        ("R12", unfitted("10k", "/H", "/J")),
        (
            "R13",
            part(
                "10k",
                &[
                    ("1", "~", "/J"),
                    ("2", "~", "/J"),
                    ("3", "~", "/K"),
                    ("4", "~", "/K"),
                ],
            ),
        ),
        ("R14", unfitted("10k", "/J", "/K")),
    ]
    .into_iter()
    .map(|(reference, part)| (reference.to_owned(), part))
    .collect()
}

fn verdict_on(mut requirement: Value) -> Finding {
    requirement["id"] = json!("it");
    let file = json!({
        "rails": [
            { "net": "+3V3", "min_v": 3.2, "max_v": 3.4 },
            { "net": "/VREF", "min_v": 2.5, "max_v": 2.5 }
        ],
        "requirements": [requirement]
    });
    let file = parse_requirements(&file.to_string()).expect("a usable file");
    let result = check(&file, &design()).pop().unwrap();
    (result.status, result.found)
}

#[track_caller]
fn assert_finding(requirement: Value, status: Status, found: &str) {
    assert_eq!(verdict_on(requirement), (status, found.to_owned()));
}

#[test]
fn a_pin_is_found_by_number_or_by_a_name_that_covers_all_its_pins() {
    let on = |pin: &str, net: &str| json!({ "kind": "pin_net", "reference": "U1", "pin": pin, "net": net });
    assert_finding(
        on("VDD", "+3V3"),
        Status::Pass,
        "U1.1 (VDD), U1.2 (VDD) on +3V3",
    );
    assert_finding(on("3", "GND"), Status::Fail, "U1.3 (~{RESET}) on /NRST");
    assert_finding(
        on("RESET", "/NRST"),
        Status::Pass,
        "U1.3 (~{RESET}) on /NRST",
    );
    // Two outputs, not two spellings of one.
    assert_finding(on("Q", "/Q"), Status::Pass, "U1.13 (Q) on /Q");
    assert_finding(on("NC", "GND"), Status::Fail, "U1.4 (NC) on no net");
    assert_finding(
        on("AVDD", "+3V3"),
        Status::Fail,
        "U1.8 (AVDD) on +1V8; U1.9 (AVDD) on +3V3",
    );
    assert_finding(
        on("PA0", "GND"),
        Status::Fail,
        "U1 has no pin numbered or named PA0",
    );
    assert_finding(
        json!({ "kind": "pin_net", "reference": "U2", "pin": "1", "net": "GND" }),
        Status::Fail,
        "the project has no U2",
    );
}

#[test]
fn an_unconnected_pin_is_one_on_no_net() {
    let open = |pin: &str| json!({ "kind": "pin_unconnected", "reference": "U1", "pin": pin });
    assert_finding(open("4"), Status::Pass, "U1.4 (NC) on no net");
    assert_finding(open("VSS"), Status::Fail, "U1.6 (VSS) on GND");
    assert_finding(
        open("SHLD"),
        Status::Fail,
        "U1.10 (SHLD) on no net; U1.11 (SHLD) on GND",
    );
}

#[test]
fn a_supply_pin_takes_every_voltage_its_rail_can_have() {
    let supply = |pin: &str, net: &str, min_v: f64, max_v: f64| {
        json!({ "kind": "supply_pin", "reference": "U1", "pin": pin, "net": net,
            "min_v": min_v, "max_v": max_v })
    };
    let on = "U1.1 (VDD), U1.2 (VDD) on +3V3, 3.2 to 3.4 V; the pin takes";
    for (min_v, max_v, status) in [
        (1.7, 3.6, Status::Pass),
        (3.2, 3.4, Status::Pass),
        (3.3, 3.6, Status::Fail),
        (1.7, 3.3, Status::Fail),
    ] {
        assert_finding(
            supply("VDD", "+3V3", min_v, max_v),
            status,
            &format!("{on} {min_v} to {max_v} V"),
        );
    }
    assert_finding(
        supply("VDD", "+1V8", 1.7, 3.6),
        Status::Fail,
        "U1.1 (VDD), U1.2 (VDD) on +3V3",
    );
    assert_finding(
        supply("VDD_IO", "+1V8", 1.7, 3.6),
        Status::NotChecked,
        "U1.7 (VDD_IO) on +1V8; `rails` gives no voltage for +1V8",
    );
}

#[test]
fn parts_between_two_nets_are_counted_by_prefix_and_value() {
    let between = |a: &str, b: &str, value: &str| json!({ "kind": "parts_between", "nets": [a, b], "prefix": "R", "value": value });
    // Either way round, and without the network RN1.
    assert_finding(
        between("+3V3", "/NRST", "4.7k"),
        Status::Pass,
        "between +3V3 and /NRST: R1 4k7",
    );
    assert_finding(
        between("+3V3", "/A", "4.7k"),
        Status::Fail,
        "between +3V3 and /A: none",
    );
    let found = "between /A and /B: R2 10k, R6 10K; of another value: R3 1k";
    let mut parallel = between("/A", "/B", "10k");
    parallel["count"] = json!(2);
    assert_finding(parallel.clone(), Status::Fail, found);
    parallel["allow_other_values"] = json!(true);
    for (count, status) in [(1, Status::Fail), (2, Status::Pass), (3, Status::Fail)] {
        parallel["count"] = json!(count);
        assert_finding(parallel.clone(), status, found);
    }
    assert_finding(
        between("/H", "/J", "10k"),
        Status::Pass,
        "between /H and /J: R11 10k; not fitted: R12 10k",
    );
    assert_finding(
        between("/J", "/K", "10k"),
        Status::NotChecked,
        "between /J and /K: none; value not readable: R13 10k (4 pins); not fitted: R14 10k",
    );
    let mut unread = between("/C", "/D", "10k");
    let found = "between /C and /D: none; value not readable: R4 tbd";
    assert_finding(unread.clone(), Status::NotChecked, found);
    unread["count"] = json!(2);
    assert_finding(unread, Status::Fail, found);
}

#[test]
fn a_position_left_empty_is_drawn_and_marked_do_not_populate() {
    let empty = |a: &str, b: &str, prefix: &str, value: &str| {
        json!({ "kind": "parts_between", "nets": [a, b], "prefix": prefix, "value": value,
            "fitted": false })
    };
    // Beside a fitted part of the value asked for, of another one, and of one
    // that cannot be read: `allow_other_values` excuses the second alone. Then
    // beside R11, with one pin on two pads, and R13, with four pins.
    for (mut beside, allowed, found) in [
        (
            empty("+3V3", "GND", "C", "100nF"),
            Status::Fail,
            "between +3V3 and GND: C3 100nF; fitted: C1 100nF 16V, C2 4u7",
        ),
        (
            empty("/E", "/G", "R", "150"),
            Status::Pass,
            "between /E and /G: R7 150; fitted: R8 1k",
        ),
        (
            empty("/F", "/G", "R", "150"),
            Status::NotChecked,
            "between /F and /G: R9 150; fitted: R10 tbd",
        ),
        (
            empty("/H", "/J", "R", "10k"),
            Status::Fail,
            "between /H and /J: R12 10k; fitted: R11 10k",
        ),
        (
            empty("/J", "/K", "R", "10k"),
            Status::NotChecked,
            "between /J and /K: R14 10k; fitted: R13 10k (4 pins)",
        ),
    ] {
        assert_finding(beside.clone(), Status::Fail, found);
        beside["allow_other_values"] = json!(true);
        assert_finding(beside, allowed, found);
    }
    assert_finding(
        empty("/NRST", "+3V3", "R", "4k7"),
        Status::Fail,
        "between /NRST and +3V3: none; fitted: R1 4k7",
    );
    assert_finding(
        empty("/E", "/F", "R", "150"),
        Status::Pass,
        "between /E and /F: R5 150",
    );
    assert_finding(
        json!({ "kind": "parts_between", "nets": ["/E", "/F"], "prefix": "R", "value": "150" }),
        Status::Fail,
        "between /E and /F: none; not fitted: R5 150",
    );
}

#[test]
fn decoupling_counts_fitted_capacitors_of_at_least_the_value() {
    let decoupling = |pin: &str, least: &str, count: usize| {
        json!({ "kind": "decoupling", "reference": "U1", "pin": pin,
            "min_capacitance": least, "count": count })
    };
    let both = "between +3V3 and GND: C1 100nF 16V, C2 4u7; not fitted: C3 100nF";
    assert_finding(decoupling("VDD", "0.1uF", 2), Status::Pass, both);
    // C3 has the value but is not fitted.
    assert_finding(decoupling("VDD", "0.1uF", 3), Status::Fail, both);
    assert_finding(
        decoupling("VDD", "1uF", 1),
        Status::Pass,
        "between +3V3 and GND: C2 4u7; of another value: C1 100nF 16V; not fitted: C3 100nF",
    );
    assert_finding(
        decoupling("VREF", "1uF", 1),
        Status::NotChecked,
        "between /VREF and GND: none; value not readable: C4 see note, C5 100",
    );
    // Each net of a name needs its own, and C6 will not be on the board.
    assert_finding(
        decoupling("AVDD", "0.1uF", 1),
        Status::Fail,
        &format!("between +1V8 and GND: none; excluded from the board: C6 100nF; {both}"),
    );
    assert_finding(
        decoupling("NC", "1uF", 1),
        Status::Fail,
        "U1.4 (NC) on no net",
    );
    assert_finding(
        decoupling("VSS", "1uF", 1),
        Status::Fail,
        "U1.6 (VSS) on GND",
    );
}

#[test]
fn a_value_is_read_as_parts_are_marked_or_not_at_all() {
    for (text, value) in [
        ("4k7", 4700.0),
        ("4.7K 1%", 4700.0),
        ("4.7 k\u{3a9}", 4700.0),
        ("10", 10.0),
        ("10R", 10.0),
        ("0R05", 0.05),
        ("R010", 0.01),
        ("1M", 1e6),
        ("1m", 1e-3),
        (".1uF", 1e-7),
        ("100nF/16V", 1e-7),
        ("100n,16V", 1e-7),
        ("2\u{b5}2", 2.2e-6),
        ("10 uF", 1e-5),
        ("100 1%", 100.0),
        ("600R@100MHz", 600.0),
    ] {
        let read = read_value(text)
            .unwrap_or_else(|| panic!("{text} is not read"))
            .amount;
        assert!((read - value).abs() <= 1e-9 * value, "{text}: {read}");
    }
    for text in [
        "",
        "R",
        "tbd",
        "4,7k",
        "1,000",
        "10%",
        "100MHz",
        "4.7k5",
        "10uF25",
        "74LVC1G04",
        "5V1",
    ] {
        assert!(read_value(text).is_none(), "{text}");
    }
    // Past what a number can hold, where any value would equal it.
    assert!(read_value(&format!("1{}k", "0".repeat(308))).is_none());
    assert_eq!(same_value("100nF", "0.1u"), Some(true));
    assert_eq!(same_value("10uF", "10uH"), Some(false));
    for text in ["100", "1R0"] {
        assert_eq!(same_value(text, "100pF"), None, "{text}");
    }
    // Picofarads or microfarads on a capacitor, which no demand may take for
    // farads.
    for text in ["100", "1R0", "100k", "4.7MF", "10uH"] {
        assert_eq!(read_farads(text), None, "{text}");
    }
    assert_eq!(read_farads("1F"), Some(1.0));
}

#[test]
fn a_mistake_in_the_file_names_its_requirement() {
    let ok = json!({ "id": "a", "kind": "pin_unconnected", "reference": "U1", "pin": "4" });
    let with = |changes: Value| {
        let mut entry = ok.clone();
        for (key, value) in changes.as_object().unwrap() {
            entry[key] = value.clone();
        }
        json!({ "requirements": [ok, entry] })
    };
    let range =
        json!({ "id": "b", "kind": "supply_pin", "net": "+3V3", "min_v": 3.6, "max_v": 1.7 });
    let between = |value: &str, count: usize, other: &str| {
        json!({ "requirements": [{ "id": "b", "kind": "parts_between", "nets": ["/A", other],
            "prefix": "R", "value": value, "count": count }] })
    };
    let rail = json!({ "net": "+3V3", "min_v": 3.2, "max_v": 3.4 });
    for (file, reason) in [
        (json!({ "requirements": [] }), "`requirements` is empty"),
        (with(json!({})), "id a is given twice"),
        (
            with(json!({ "id": "b", "pni": "4" })),
            "requirement 2 (b): unknown field `pni`",
        ),
        (
            with(json!({ "id": "b", "kind": "pin_nets" })),
            "requirement 2 (b): unknown variant `pin_nets`",
        ),
        (
            with(json!({ "id": "b", "kind": "pin_net" })),
            "requirement 2 (b): missing field `net`",
        ),
        (with(range), "b: min_v 3.6 is above max_v 1.7"),
        (between("4,7k", 1, "/B"), "b: cannot read the value '4,7k'"),
        (
            json!({ "requirements": [{ "id": "b", "kind": "decoupling", "reference": "U1",
                "pin": "VDD", "min_capacitance": "100" }] }),
            "b: cannot read the value '100'",
        ),
        (between("4k7", 0, "/B"), "b: count must be at least 1"),
        (between("4k7", 1, "/A"), "b: both nets are /A"),
        (
            json!({ "rails": [rail, rail], "requirements": [ok] }),
            "rail +3V3 is given twice",
        ),
        (
            json!({ "rails": [{ "net": "+3V3", "min_v": 3.4, "max_v": 1.0 }],
                "requirements": [ok] }),
            "rail +3V3: min_v 3.4 is above max_v 1",
        ),
    ] {
        let error = parse_requirements(&file.to_string()).unwrap_err();
        assert!(error.starts_with(reason), "{reason}: {error}");
    }
}

/// The nets of `project_connectivity_kicad10` as KiCad exported them, through
/// served dispatch: parts on child sheets answer from the root.
#[cfg(unix)]
#[tokio::test]
async fn a_served_check_reads_the_whole_saved_project() {
    use crate::test_handler;
    use crate::test_support::{
        RecordingCaptureSink, core_fixture, ok_json, result_json, served_call,
        write_executable_script,
    };
    use crate::tools::ServerConfig;

    const TOOL: &str = "check_design_requirements";
    let dir = tempfile::tempdir().unwrap();
    let fixture = core_fixture("project_connectivity_kicad10");
    for file in [
        "channels.kicad_sch",
        "gate.kicad_sch",
        "cell.kicad_sch",
        "before.xml",
    ] {
        std::fs::copy(fixture.join(file), dir.path().join(file)).unwrap();
    }
    let cli = dir.path().join("export");
    write_executable_script(
        &cli,
        "#!/bin/sh\ncp \"$(dirname \"$0\")/before.xml\" \"$5\"\n",
    );
    let handler = test_handler(ServerConfig {
        kicad_cli: cli.to_str().unwrap().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reports = RecordingCaptureSink::install(&handler);
    let requirements_path = dir.path().join("requirements.json");
    let mut args = json!({
        "schematic": dir.path().join("channels.kicad_sch"),
        "requirements_path": requirements_path
    });
    let write = |requirements: Value| {
        let file = json!({ "requirements": requirements });
        std::fs::write(&requirements_path, file.to_string()).unwrap();
    };

    let missing = result_json(&served_call(&handler, TOOL, args.clone()).await);
    assert_eq!(missing["error"]["kind"], "file_not_found", "{missing}");
    std::fs::write(&requirements_path, [0xff]).unwrap();
    let binary = result_json(&served_call(&handler, TOOL, args.clone()).await);
    assert_eq!(binary["error"]["kind"], "invalid_argument", "{binary}");
    write(json!([]));
    let empty = result_json(&served_call(&handler, TOOL, args.clone()).await);
    assert_eq!(empty["error"]["kind"], "malformed_file", "{empty}");
    assert!(reports.captured().is_empty());

    let good = json!({ "id": "in", "kind": "pin_net", "reference": "U1", "pin": "3", "net": "B",
        "citation": "datasheet p. 3" });
    let unread = json!({ "id": "load", "kind": "parts_between", "nets": ["B", "/Right/LOCAL"],
        "prefix": "R", "value": "10k" });
    let bad = json!({ "id": "out", "kind": "pin_unconnected", "reference": "U1", "pin": "6" });
    write(json!([good]));
    let passed = ok_json(&served_call(&handler, TOOL, args.clone()).await);
    assert_eq!(passed["verdict"], "PASS", "{passed}");
    assert_eq!(passed["results"], json!([]), "{passed}");
    write(json!([good, unread]));
    let incomplete = ok_json(&served_call(&handler, TOOL, args.clone()).await);
    assert_eq!(incomplete["verdict"], "INCOMPLETE", "{incomplete}");

    write(json!([good, unread, bad]));
    args["include_passed"] = json!(true);
    args["limit"] = json!(2);
    let failed = ok_json(&served_call(&handler, TOOL, args).await);
    assert_eq!(failed["verdict"], "FAIL", "{failed}");
    for (key, count) in [
        ("count", 3),
        ("pass_count", 1),
        ("fail_count", 1),
        ("not_checked_count", 1),
        ("results_count", 3),
        ("results_shown", 2),
    ] {
        assert_eq!(failed[key], count, "{key}: {failed}");
    }
    assert_eq!(failed["results_truncated"], true, "{failed}");
    let ids: Vec<_> = failed["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["id"])
        .collect();
    assert_eq!(ids, ["out", "load"], "{failed}");
}
