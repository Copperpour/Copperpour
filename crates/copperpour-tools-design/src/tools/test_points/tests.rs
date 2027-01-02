use super::{Board, Group, Patterns, handle_audit_test_points, name_groups, pin_groups};
use copperpour_tool_api::test_support::test_ctx;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const BOARD: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/test_points_kicad10.kicad_pcb");
/// KiCad's own IPC-D-356 export of [`BOARD`].
const IPC_D_356: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/test_points_kicad10.d356");

async fn call(board: &str, mut args: Value) -> (bool, Value) {
    let file = tempfile::Builder::new()
        .suffix(".kicad_pcb")
        .tempfile()
        .unwrap();
    std::fs::write(file.path(), board).unwrap();
    args["board"] = json!(file.path());
    let result = handle_audit_test_points(&args, &test_ctx()).await.unwrap();
    let result = serde_json::to_value(result).unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == true,
        serde_json::from_str(text).unwrap_or_else(|_| result.clone()),
    )
}

async fn audit(board: &str, args: Value) -> Value {
    let (refused, body) = call(board, args).await;
    assert!(!refused, "{body}");
    body
}

async fn refusal(board: &str, args: Value) -> String {
    let (refused, body) = call(board, args).await;
    assert!(refused, "{body}");
    body.to_string()
}

/// Each net's status, the sides it can be probed from and its test points.
fn nets(body: &Value) -> BTreeMap<String, String> {
    let list = |value: &Value, text: &dyn Fn(&Value) -> String| {
        let items = value.as_array().into_iter().flatten();
        items.map(text).collect::<Vec<_>>().join(" ")
    };
    let pad = |pad: &Value| {
        let (reference, number) = (&pad["reference"], &pad["pad"]);
        format!(
            "{}.{}",
            reference.as_str().unwrap(),
            number.as_str().unwrap()
        )
    };
    let side = |side: &Value| side.as_str().unwrap().to_owned();
    body["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|net| {
            let status = net["status"].as_str().unwrap();
            let (sides, points) = (list(&net["sides"], &side), list(&net["test_points"], &pad));
            let name = net["net"].as_str().unwrap().to_owned();
            (name, format!("{status} [{sides}] {points}"))
        })
        .collect()
}

fn why(body: &Value, name: &str) -> Value {
    let mut nets = body["nets"].as_array().unwrap().iter();
    nets.find(|net| net["net"] == name).unwrap()["required_by"].clone()
}

#[tokio::test]
async fn rails_reset_and_debug_nets_are_reported_with_the_sides_of_their_test_points() {
    let body = audit(BOARD, json!({})).await;

    // Not /D3, a flash's ~{HOLD}/~{RESET}/IO3; not the open TDO; not GND.
    let expected = [
        ("+3V3", "covered [F.Cu] TP1.1"),
        ("/BTN", "covered [B.Cu] TP2.1"),
        ("/SWD.SWCLK", "covered [F.Cu B.Cu] J1.1"),
        ("/SWD.SWDIO", "covered [F.Cu B.Cu] TP3.1"),
        ("/SWO", "missing [] "),
        ("Net-(U1-VBAT)", "missing [] "),
        ("VBUS", "covered [F.Cu B.Cu] J2.1"),
    ];
    let expected = expected.map(|(net, found)| (net.to_owned(), found.to_owned()));
    assert_eq!(nets(&body), BTreeMap::from(expected));
    assert_eq!(body["status"], "missing");
    assert_eq!(
        [
            &body["required_count"],
            &body["covered_count"],
            &body["missing_count"]
        ],
        [7, 5, 2]
    );
    assert_eq!(
        body["recognized_counts"],
        json!({"power": 3, "reset": 1, "debug": 3})
    );
    assert_eq!(
        body["coverage"],
        json!({"status": "complete", "not_checked": []})
    );
    assert_eq!(body["test_points_without_net"], json!(["TP5", "J3"]));
    assert_eq!(body["sources"]["board"], "saved_board");

    // TP4 is on /SWO, under the solder mask.
    let swo = body["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["net"] == "/SWO");
    assert_eq!(
        swo.unwrap()["unreachable"],
        json!([{"reference": "TP4", "pad": "1"}])
    );

    assert_eq!(
        why(&body, "+3V3"),
        json!([{"group": "power", "evidence": "pin U1.1"}])
    );
    assert_eq!(
        why(&body, "Net-(U1-VBAT)"),
        json!([{"group": "power", "evidence": "pin U1.2 VBAT"}])
    );
    assert_eq!(
        why(&body, "/BTN"),
        json!([{"group": "reset", "evidence": "pin U1.4 ~{RESET}"}])
    );
    assert_eq!(
        why(&body, "VBUS"),
        json!([{"group": "power", "evidence": "net name"}])
    );
}

/// KiCad's record of a pad gives the side its copper is on (`A00` both, `A01`
/// front, the copper layer count back) and, as `S`, the sides its solder mask
/// closes (1 front, 2 back).
#[test]
fn sides_agree_with_kicads_ipc_d_356_export() {
    let every_pad = Patterns {
        references: vec!["*".to_owned()],
        footprints: Vec::new(),
        fields: Vec::new(),
    };
    let board = Board::read(&copperpour_sexp::parse_sexp(BOARD).unwrap(), &every_pad);
    let ours: BTreeMap<String, BTreeSet<&str>> = board
        .nets
        .values()
        .flat_map(|net| &net.test_pads)
        .map(|pad| {
            let sides = pad.sides.iter().copied().collect();
            (format!("{}.{}", pad.reference, pad.pad), sides)
        })
        .collect();

    let mut kicads: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for line in IPC_D_356
        .lines()
        .filter(|line| line.starts_with("317") || line.starts_with("327"))
        // The open TDO pin, TP5 and J3 are on no net.
        .filter(|line| !line.starts_with("327M0000") && !line.starts_with("327N/C"))
    {
        let reference = line[20..26].trim();
        let pad = line[27..31].trim();
        let access = &line[line.rfind('A').unwrap() + 1..][..2];
        let closed: u8 = line.trim_end().rsplit('S').next().unwrap().parse().unwrap();
        let front = matches!(access, "00" | "01") && closed & 1 == 0;
        let back = matches!(access, "00" | "04") && closed & 2 == 0;
        let sides = [(front, "F.Cu"), (back, "B.Cu")];
        // J2.1 is two pads, one on each side.
        let pin = kicads.entry(format!("{reference}.{pad}")).or_default();
        pin.extend(sides.iter().filter(|(open, _)| *open).map(|(_, side)| side));
    }
    assert_eq!(ours, kicads);
}

#[tokio::test]
async fn named_nets_and_patterns_are_required_beside_or_without_the_groups() {
    let body = audit(
        BOARD,
        json!({"groups": [], "nets": ["GND", "/SWD.*", "/LED"]}),
    )
    .await;
    let expected = [
        ("/LED", "missing [] "),
        ("/SWD.SWCLK", "covered [F.Cu B.Cu] J1.1"),
        ("/SWD.SWDIO", "covered [F.Cu B.Cu] TP3.1"),
        ("GND", "covered [F.Cu B.Cu] J1.2"),
    ];
    let expected = expected.map(|(net, found)| (net.to_owned(), found.to_owned()));
    assert_eq!(nets(&body), BTreeMap::from(expected));
    assert_eq!(body["recognized_counts"], json!({}));
    assert_eq!(
        why(&body, "/SWD.SWDIO"),
        json!([{"group": "nets", "evidence": "/SWD.*"}])
    );

    let both = audit(BOARD, json!({"groups": ["reset"], "nets": ["/BTN"]})).await;
    assert_eq!(both["status"], "covered");
    assert_eq!(both["required_count"], 1);
    assert_eq!(
        why(&both, "/BTN"),
        json!([
            {"group": "reset", "evidence": "pin U1.4 ~{RESET}"},
            {"group": "nets", "evidence": "/BTN"}
        ])
    );
}

#[tokio::test]
async fn patterns_replace_what_counts_as_a_test_point() {
    let led = |args: Value| async move {
        let mut args = args;
        args["groups"] = json!([]);
        args["nets"] = json!(["/LED", "+3V3", "VBUS"]);
        nets(&audit(BOARD, args).await)
    };
    let found = |led: &str, rail: &str| {
        let pairs = [
            ("/LED", led),
            ("+3V3", rail),
            ("VBUS", "covered [F.Cu B.Cu] J2.1"),
        ];
        BTreeMap::from(pairs.map(|(net, found)| (net.to_owned(), found.to_owned())))
    };
    let (none, tp1) = ("missing [] ", "covered [F.Cu] TP1.1");
    let x1 = "covered [B.Cu] X1.1";

    // TP1 still matches by its footprint, then by its reference.
    let by_reference = json!({"reference_patterns": ["X?"]});
    assert_eq!(led(by_reference).await, found(x1, tp1));
    let by_footprint = json!({"footprint_patterns": ["Test:Land"]});
    assert_eq!(led(by_footprint).await, found(x1, tp1));
    let by_field = json!({
        "reference_patterns": [], "footprint_patterns": [],
        "field_patterns": [{"name": "Use", "pattern": "Probe*"}]
    });
    assert_eq!(led(by_field).await, found(x1, none));
}

/// KiCad writes a pad's net with its name and always its layers: only a file
/// damaged elsewhere has neither.
#[tokio::test]
async fn what_could_not_be_read_keeps_the_audit_from_reading_covered() {
    let reset = json!({"groups": ["reset"]});
    let damaged = BOARD.replacen("(net \"/LED\")", "(net 7)", 1);
    let body = audit(&damaged, reset.clone()).await;
    assert_eq!(body["status"], "incomplete");
    assert_eq!(body["coverage"]["status"], "partial");
    let not_checked = &body["coverage"]["not_checked"];
    assert_eq!(not_checked[0]["reason"], "unreadable_pads");
    assert_eq!(not_checked[0]["pads"], json!(["U1.7"]));

    let (before, tp2) = BOARD.split_once("\"TP2\"").unwrap();
    for (lost, left) in [
        ("(layers \"B.Cu\" \"B.Mask\")", ""),
        ("(net \"/BTN\")", "(net 7)"),
    ] {
        let damaged = format!("{before}\"TP2\"{}", tp2.replacen(lost, left, 1));
        let body = audit(&damaged, reset.clone()).await;
        assert_eq!(body["status"], "missing");
        assert_eq!(listed(&body, "unreadable_pads"), json!(["TP2.1"]));
        assert_eq!(body["test_points_without_net"], json!(["TP5", "J3"]));
    }
}

/// What the words of pins and nets make them, KiCad 10's pad number already off.
#[test]
fn pins_and_nets_are_recognised_by_the_words_of_their_names() {
    use Group::{Debug, Power, Reset};
    let (sure, shared) = (false, true);
    for (function, kind, groups, or_else) in [
        ("~{RESET}", "input", vec![Reset], sure),
        ("EXT_RST2#", "input", vec![Reset], sure),
        ("TMS320", "input", vec![], shared),
        ("SWDIO/TMS", "bidirectional", vec![Debug], sure),
        ("~{RESET}/UPDI", "bidirectional", vec![Reset, Debug], sure),
        ("~{RESET}/PB5", "bidirectional", vec![Reset], shared),
        ("PB4(NJTRST)", "bidirectional", vec![Debug], shared),
        ("PB3_SWO", "bidirectional", vec![Debug], shared),
        ("~{RESET}(NMI)", "input", vec![Reset], shared),
        ("IO4/MTMS", "bidirectional", vec![Debug], shared),
        ("IO_L24N_PERSTN0_65", "bidirectional", vec![Reset], shared),
        // A flash memory's data line is no reset; what else it is still counts.
        ("~{HOLD}/~{RESET}/IO3", "bidirectional", vec![], shared),
        ("SIO3/~{RESET}/SWDIO", "bidirectional", vec![Debug], shared),
        ("FTDI", "input", vec![], shared),
        ("VBAT", "power_in", vec![Power], sure),
        ("OUT", "power_out", vec![Power], sure),
        ("SW", "power_out", vec![], shared),
        ("LX2", "power_out", vec![], shared),
        ("5V_SW", "power_out", vec![Power], sure),
        ("PG", "power_out", vec![], shared),
        ("AVDD", "unspecified", vec![Power], sure),
        ("PVIN", "passive", vec![Power], sure),
        ("V_{DD}", "", vec![Power], sure),
        ("VDD", "input", vec![], shared),
        ("VBUS_DET", "passive", vec![], shared),
        ("PWR_BUT", "passive", vec![], shared),
        ("+", "passive", vec![], shared),
        ("+R_{G}", "passive", vec![], shared),
        ("+5V", "passive", vec![Power], sure),
        ("+VCC", "passive", vec![Power], sure),
        ("5V_RST", "passive", vec![Reset], sure),
        ("VSS", "power_in", vec![], sure),
        ("DVSS", "power_in", vec![], sure),
    ] {
        let found = pin_groups("Net-(U1-X)", function, kind);
        assert_eq!(found, (groups, or_else), "{function} {kind}");
    }
    // Ground by its net's name, and a negative rail on a pin named as ground.
    assert_eq!(pin_groups("/GND", "~{RESET}", "input").0, []);
    assert_eq!(pin_groups("-5V", "VSS", "power_in").0, [Power]);
    assert_eq!(pin_groups("/AVSS", "AVSS", "power_in").0, []);
    for ground in ["/0V", "/PSU.0V", "/0VA", "/ISO_0V", "/0V0", "/GND.1"] {
        assert_eq!(pin_groups(ground, "VSS", "power_in").0, [], "{ground}");
    }
    assert_eq!(pin_groups("/RETURN", "0V", "passive").0, []);
    for (net, groups) in [
        ("/MCU/~{RESET}", vec![Reset]),
        ("/SWD/LED", vec![]),
        ("/SWD.SWDIO", vec![Debug]),
        ("/SWD.GND", vec![]),
        ("/SWD.VBUS", vec![Debug, Power]),
        ("/VMEF.SYSRESET_N", vec![Reset]),
        ("/3V3_RESET_N", vec![Reset]),
        ("P3V3_VME", vec![Power]),
        ("/DCDC/20V_OUT", vec![Power]),
        ("-12V", vec![Power]),
        ("2.5V_IO", vec![Power]),
        ("/V_{BAT}", vec![Power]),
        ("+BATT", vec![Power]),
        ("/PSU.+BATT", vec![Power]),
        ("+3V3_RST", vec![Reset]),
        ("0V9", vec![Power]),
        ("/VDD_0V9", vec![Power]),
        ("/0V", vec![]),
        ("/PSU.0V", vec![]),
        ("/0V_ISO", vec![]),
        ("/5V_SW", vec![Power]),
        ("/USB.D+", vec![]),
        ("/+", vec![]),
        ("/VOUT1", vec![]),
        ("/PV", vec![]),
        ("/Hub/USB1.VBUS", vec![Power]),
        ("/VREF_2.5V", vec![]),
        ("/DCDC/5V_FB", vec![]),
        ("/USB Hub/VBUS_MON_UP", vec![]),
        ("Net-(U4-~{HOLD}{slash}~{RESET}{slash}IO3)", vec![]),
    ] {
        assert_eq!(name_groups(net, false), groups, "{net}");
    }
    // A load switch's output, but not the node between a converter and its coil.
    for (net, groups) in [("/5V_SW", vec![]), ("+5V", vec![Power])] {
        assert_eq!(name_groups(net, true), groups, "{net}");
    }
}

fn reasons(body: &Value) -> Vec<&str> {
    let entries = body["coverage"]["not_checked"].as_array().unwrap();
    let reasons = entries.iter().map(|entry| entry["reason"].as_str());
    reasons.map(Option::unwrap).collect()
}

/// The pads, nets or groups the coverage lists for `reason`.
fn listed(body: &Value, reason: &str) -> Value {
    let mut entries = body["coverage"]["not_checked"].as_array().unwrap().iter();
    let entry = entries.find(|entry| entry["reason"] == reason).unwrap();
    let lists = ["pads", "nets", "groups"].map(|key| entry[key].clone());
    lists.into_iter().find(|list| !list.is_null()).unwrap()
}

#[tokio::test]
async fn groups_that_had_little_to_go_by_say_so() {
    // Its pads have no pin types; its nets are VCC, a rail by its name, and GND.
    let untyped =
        include_str!("../../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb");
    let mut args = json!({"groups": ["reset"], "reference_patterns": [], "footprint_patterns": []});
    let body = audit(untyped, args.clone()).await;
    assert_eq!(body["status"], "incomplete");
    assert_eq!(body["required_count"], 0);
    assert_eq!(reasons(&body), ["no_required_nets"]);
    assert_eq!(listed(&body, "no_required_nets"), json!(["reset"]));
    args["groups"] = json!([]);
    args["nets"] = json!(["GND"]);
    let body = audit(untyped, args).await;
    assert_eq!(reasons(&body), [""; 0]);

    // `set_pad_net` puts a pad on a net and gives it no pin.
    let vbat = BOARD.split("(pad \"2\"").nth(1).unwrap();
    let (vbat, _) = vbat.split_once("(pad ").unwrap();
    let bare = vbat.replace("(pinfunction \"VBAT_2\")", "");
    let bare = bare.replace("(pintype \"power_in\")", "");
    assert!(bare.len() < vbat.len());
    let bare = BOARD.replacen(vbat, &bare, 1);
    let body = audit(&bare, json!({"groups": ["power"]})).await;
    assert_eq!(body["coverage"]["status"], "partial");
    assert_eq!(reasons(&body), ["no_pin_types"]);
    assert_eq!(listed(&body, "no_pin_types"), json!(["Net-(U1-VBAT)"]));
    // With a test point it is covered whatever is on it, and without a group
    // no pin is looked for.
    for args in [
        json!({"groups": ["power"], "reference_patterns": ["U1"]}),
        json!({"groups": [], "nets": ["GND"]}),
    ] {
        assert_eq!(reasons(&audit(&bare, args).await), [""; 0]);
    }

    // A valve amplifier has no reset.
    let amplifier = include_str!("../../../../copperpour-sexp/tests/fixtures/ecc83-pp.kicad_pcb");
    let body = audit(amplifier, json!({"groups": ["reset"]})).await;
    assert_eq!(body["status"], "incomplete");
    assert_eq!(reasons(&body), ["no_required_nets"]);
}

#[tokio::test]
async fn a_reset_pin_that_may_be_a_port_is_left_to_the_caller() {
    let shared = BOARD.replacen("~{RESET}_4", "~{RESET}/PB5_4", 1);
    // Only J1, on GND and /SWD.SWCLK, is a test point.
    let only_j1 = |groups: Value, nets: Value| {
        json!({"groups": groups, "nets": nets, "reference_patterns": ["J1"],
               "footprint_patterns": []})
    };
    let body = audit(&shared, only_j1(json!(["reset"]), json!(["GND"]))).await;
    assert_eq!(body["status"], "incomplete");
    assert_eq!(reasons(&body), ["shared_pins", "no_required_nets"]);
    assert_eq!(
        listed(&body, "shared_pins"),
        json!([{"net": "/BTN", "evidence": "pin U1.4 ~{RESET}/PB5"}])
    );
    for (groups, nets) in [(["debug"], "GND"), (["reset"], "/BTN")] {
        let body = audit(&shared, only_j1(json!(groups), json!([nets]))).await;
        let reasons = reasons(&body);
        assert!(!reasons.contains(&"shared_pins"), "{groups:?} {reasons:?}");
    }

    // Tied to a rail, either pin makes the rail no reset net.
    for board in [BOARD, &shared] {
        let tied = board.replacen("(net \"/BTN\")", "(net \"+3V3\")", 1);
        let mut args = only_j1(json!(["power", "reset"]), json!([]));
        let body = audit(&tied, args.clone()).await;
        assert_eq!(body["recognized_counts"], json!({"power": 3, "reset": 0}));
        args["groups"] = json!(["reset"]);
        assert_eq!(reasons(&audit(&tied, args).await), ["no_required_nets"]);
    }
}

/// KiCad's demo boards type a converter's switch pin `passive` and name its
/// node after the rail, as a load switch's output is named too.
#[tokio::test]
async fn a_net_named_like_a_rail_is_none_with_a_converters_switch_pin_on_it() {
    let board = BOARD.replace("\"/BTN\"", "\"/5V_SW\"");
    for (pin, required) in [("OUT", true), ("5V_SW", true), ("SW", false)] {
        let board = board.replacen("~{RESET}_4", &format!("{pin}_4"), 1);
        let body = audit(&board, json!({"groups": ["power"]})).await;
        assert_eq!(nets(&body).contains_key("/5V_SW"), required, "{pin}");
    }
}

#[tokio::test]
async fn the_limit_lists_missing_nets_first_and_the_counts_cover_all() {
    let body = audit(BOARD, json!({"limit": 2})).await;
    let listed: Vec<String> = nets(&body).into_keys().collect();
    assert_eq!(listed, ["/SWO", "Net-(U1-VBAT)"]);
    assert_eq!([&body["nets_shown"], &body["required_count"]], [2, 7]);
    assert_eq!(body["nets_truncated"], true);

    // An imported board's pads have no pin types.
    let untyped = BOARD.replace("(pintype ", "(was ");
    let args = json!({"groups": ["power"], "reference_patterns": [], "footprint_patterns": [],
                      "limit": 2});
    let body = audit(&untyped, args).await;
    let entry = &body["coverage"]["not_checked"][0];
    assert_eq!(entry["nets"], json!(["/BTN", "/D3"]));
    assert_eq!(entry["count"], 6);
}

#[tokio::test]
async fn requests_that_check_nothing_or_an_unknown_net_are_refused() {
    let nothing = refusal(BOARD, json!({"groups": []})).await;
    assert!(nothing.contains("name at least one net"), "{nothing}");
    assert!(nothing.contains("invalid_argument"), "{nothing}");

    // Neither a name the board has not, nor a pattern that fits only an open pin's net.
    let nets = json!({"nets": ["+3V3", "/RESET", "*TDO*"]});
    let unknown = refusal(BOARD, nets).await;
    assert!(unknown.contains("'/RESET', '*TDO*'"), "{unknown}");
    assert!(unknown.contains("invalid_argument"), "{unknown}");
}

#[tokio::test]
async fn a_board_that_cannot_be_read_is_refused() {
    let malformed = refusal("(kicad_pcb (version", json!({})).await;
    assert!(malformed.contains("malformed_file"), "{malformed}");

    let args = json!({"board": "/nowhere/board.kicad_pcb"});
    let result = handle_audit_test_points(&args, &test_ctx()).await.unwrap();
    let missing = serde_json::to_string(&result).unwrap();
    assert!(missing.contains("file_not_found"), "{missing}");
}

/// A KiCad 9 demo board. Its test points are all on the back and marked Do Not
/// Populate, and its pin headers come from the project's own library, which
/// draws a pin as up to three pads.
#[tokio::test]
async fn a_real_board_is_read_as_its_maker_laid_it_out() {
    let board =
        include_str!("../../../../copperpour-core/tests/fixtures/models-3d/royalblue.kicad_pcb");
    let body = audit(board, json!({})).await;
    let expected = [
        ("+BATT", "covered [F.Cu B.Cu] J2.1"),
        ("/Debugger/SWD_TRG.SWDCLK", "covered [B.Cu] TP3.1"),
        ("/Debugger/SWD_TRG.SWDIO", "covered [B.Cu] TP1.1"),
        (
            "/Debugger/SWD_TRG.~{RESET}",
            "covered [F.Cu B.Cu] J1.1 TP2.1",
        ),
        ("/Debugger/TRG_SWDCLK_NRF52", "missing [] "),
        ("/Debugger/TRG_SWDIO_NRF52", "missing [] "),
        ("/Debugger/TRG_~{RESET}_NRF52", "missing [] "),
        ("/Debugger/USB.VBUS", "covered [B.Cu] TP5.1"),
        ("/Debugger/nRF52_VDD", "covered [B.Cu] TP9.1 J8.1"),
        ("Net-(J8-SWCLK)", "covered [B.Cu] TP11.1 J8.4"),
        ("Net-(J8-SWDIO)", "covered [B.Cu] TP12.1 J8.2"),
        ("Net-(J8-~{RESET})", "covered [B.Cu] TP10.1 J8.3"),
        // The output of its power chip, by the pin type alone.
        ("Net-(JP1-A)", "missing [] "),
        ("VBUS", "missing [] "),
        ("VDD", "covered [F.Cu B.Cu] J1.2"),
        ("VSYS", "covered [F.Cu B.Cu] J2.3"),
    ];
    let expected = expected.map(|(net, found)| (net.to_owned(), found.to_owned()));
    assert_eq!(nets(&body), BTreeMap::from(expected));
    assert_eq!(body["coverage"]["status"], "complete");
}
