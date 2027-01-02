use super::*;

use crate::tools::ServerConfig;
use copperpour_tool_api::test_support::{fixture_path as fixture, result_json, served_call};

/// Each net of the fixture is one case (see its README).
const BOARD: &str =
    include_str!("../../../copperpour-core/tests/fixtures/reference_planes_kicad10.kicad_pcb");
const PROJECT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/reference_planes_kicad10.kicad_pro");
/// The fixture filled before its `/SLOW` via was there.
const STALE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/reference_planes_stale_kicad10.kicad_pcb"
);

/// A board in a directory of its own, and a kicad-cli beside it in another.
struct Bench {
    project: tempfile::TempDir,
    tools: tempfile::TempDir,
    board: PathBuf,
    kicad_cli: String,
}

impl Bench {
    /// `saved` beside the fixture's project, and a kicad-cli whose refill of
    /// it is `refilled`. What it was given beside the board is kept in
    /// `tools` as `seen.kicad_pro` and `seen.kicad_dru`.
    fn new(saved: &str, refilled: &str) -> Self {
        let project = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let board = project.path().join("board.kicad_pcb");
        std::fs::write(&board, saved).unwrap();
        std::fs::write(board.with_extension("kicad_pro"), PROJECT).unwrap();
        let refill = tools.path().join("refill.kicad_pcb");
        std::fs::write(&refill, refilled).unwrap();
        let seen = tools.path().join("seen");
        let kicad_cli = cli::test_support::write_script(
            tools.path(),
            "kicad-cli",
            &format!(
                "#!/bin/sh\n[ \"$1 $2 $3 $4\" = \"pcb drc --refill-zones --save-board\" ] || exit 1\n\
                 stem=\"${{9%.kicad_pcb}}\"\nfor kind in pro dru; do\n\
                 if [ -f \"$stem.kicad_$kind\" ]; then cp \"$stem.kicad_$kind\" \"{}.kicad_$kind\"; fi\n\
                 done\ncp \"{}\" \"$9\" && echo '{{}}' > \"$8\"\n",
                seen.display(),
                refill.display()
            ),
            &format!(
                "@echo off\r\n\
                 if not \"%~1 %~2 %~3 %~4\"==\"pcb drc --refill-zones --save-board\" exit /b 1\r\n\
                 for %%k in (pro dru) do if exist \"%~dpn9.kicad_%%k\" \
                 copy /y \"%~dpn9.kicad_%%k\" \"{}.kicad_%%k\" >nul\r\n\
                 copy /y \"{}\" \"%~9\" >nul || exit /b 1\r\necho {{}}> \"%~8\"\r\n",
                seen.display(),
                refill.display()
            ),
        )
        .display()
        .to_string();
        Bench {
            project,
            tools,
            board,
            kicad_cli,
        }
    }

    async fn call(&self, mut arguments: Value) -> (bool, Value) {
        arguments["board"] = json!(self.board);
        if arguments["reference_net"].is_null() {
            arguments["reference_net"] = json!("GND");
        }
        let handler = crate::test_handler(ServerConfig {
            ipc_address: "ipc:///nonexistent-copperpour-reference-planes-test.sock".into(),
            eager_toolsets: true,
            kicad_cli: self.kicad_cli.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
        let result = served_call(&handler, "audit_reference_planes", arguments).await;
        (result.is_error, result_json(&result))
    }

    async fn audit(&self, nets: &[&str]) -> Value {
        let (is_error, body) = self.call(json!({ "nets": nets })).await;
        assert!(!is_error, "{body:#}");
        body
    }
}

/// The fixture's answer for `nets`, its saved fill being KiCad's.
async fn audit(nets: &[&str]) -> Value {
    Bench::new(BOARD, BOARD).audit(nets).await
}

fn findings(body: &Value) -> &Vec<Value> {
    body["findings"].as_array().unwrap()
}

fn reasons(body: &Value) -> Vec<&str> {
    let entries = body["coverage"]["not_measured"].as_array().unwrap();
    entries
        .iter()
        .map(|entry| entry["reason"].as_str().unwrap())
        .collect()
}

/// `finding` runs from `start` to `end`, in mm, to within 0.02.
fn assert_runs(finding: &Value, start: P, end: P) {
    let at = |key: &str| {
        let point = &finding[key];
        (point["x"].as_f64().unwrap(), point["y"].as_f64().unwrap())
    };
    for (found, expected) in [(at("start"), start), (at("end"), end)] {
        assert!(dist(found, expected) < 0.02, "{finding:#}");
    }
}

#[tokio::test]
async fn a_track_over_a_split_is_a_finding_and_the_project_stays_as_it_was() {
    let bench = Bench::new(BOARD, BOARD);
    let body = bench.audit(&["/CLK"]).await;
    assert_eq!(body["status"], "crossings", "{body:#}");
    assert_eq!(body["finding_count"], 1);
    assert_eq!(
        body["findings"],
        json!([{
            "net": "/CLK",
            "layer": "F.Cu",
            "reference_layer": "In1.Cu",
            "start": { "x": 129.5, "y": 60.0 },
            "end": { "x": 130.5, "y": 60.0 },
            "length_mm": 1.0,
            "track_uuid": findings(&body)[0]["track_uuid"],
        }])
    );
    let uuid = findings(&body)[0]["track_uuid"].as_str().unwrap();
    assert!(BOARD.contains(&format!("(net \"/CLK\")\n\t\t(uuid \"{uuid}\")")));
    assert_eq!(
        body["layers"],
        json!([{
            "layer": "F.Cu", "track_count": 1, "length_mm": 40.0,
            "reference_layers": [{
                "layer": "In1.Cu", "finding_count": 1,
                "interrupted_mm": 1.0, "own_antipad_mm": 0.0
            }]
        }])
    );
    assert_eq!(
        body["coverage"],
        json!({ "status": "complete", "not_measured": [] })
    );
    assert_eq!(body["sources"]["fill"], "kicad_cli");

    let mut files: Vec<String> = std::fs::read_dir(bench.project.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["board.kicad_pcb", "board.kicad_pro"]);
    assert_eq!(std::fs::read_to_string(&bench.board).unwrap(), BOARD);
    let project = bench.board.with_extension("kicad_pro");
    assert_eq!(std::fs::read_to_string(project).unwrap(), PROJECT);
}

/// The USB class is matched by a regular expression and its clearance, above
/// the zones', sizes the pair's antipads.
#[tokio::test]
async fn a_pair_over_whole_planes_is_clear_but_for_its_own_antipads() {
    let (_, body) = Bench::new(BOARD, BOARD)
        .call(json!({ "netclasses": ["USB"] }))
        .await;
    assert_eq!(body["status"], "clear", "{body:#}");
    assert_eq!(body["nets"], json!(["/USB_N", "/USB_P"]));
    assert_eq!(body["finding_count"], 0);
    let own = body["layers"][0]["reference_layers"][0]["own_antipad_mm"].as_f64();
    assert!(own.unwrap() > 2.0, "{body:#}");
}

#[tokio::test]
async fn void_beyond_a_vias_own_antipad_is_a_finding() {
    let body = audit(&["/WIDE"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_runs(&findings(&body)[0], (110.6, 80.0), (112.0, 80.0));
}

/// The filler leaves no copper in the corner where the two antipads meet, which
/// reaches past both under `/LANE_P`.
#[tokio::test]
async fn the_corner_between_a_pairs_antipads_is_no_finding() {
    let body = audit(&["/LANE_P", "/LANE_N"]).await;
    assert_eq!(body["status"], "clear", "{body:#}");
}

/// A slot 0.8 mm to each side of a via whose antipad's radius is 0.6: what it
/// takes beyond the antipad is no more than the zone's minimum thickness.
#[tokio::test]
async fn a_narrow_split_beside_a_via_is_a_finding() {
    let body = audit(&["/SLOT"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_runs(&findings(&body)[0], (106.6, 74.0), (106.8, 74.0));
}

/// KiCad leaves the land of this via and this pad off the plane, so only their
/// holes have an antipad, 0.45 and 0.8 mm in radius.
#[tokio::test]
async fn a_land_kicad_leaves_out_has_no_antipad() {
    let body = audit(&["/BARE"]).await;
    assert_eq!(body["finding_count"], 2, "{body:#}");
    assert_runs(&findings(&body)[0], (121.0, 74.0), (121.2, 74.0));
    assert_runs(&findings(&body)[1], (116.45, 74.0), (116.55, 74.0));
}

/// Each in a void that goes all the way round it. KiCad's antipad of `/ODD`'s
/// custom pad follows a stroke to the other side, so only its hole's is known,
/// radius 0.8; the slot of `/LONG`'s pad lies across the trace, where its land
/// is 0.8 wide to each side.
#[tokio::test]
async fn a_pads_antipad_is_no_wider_than_its_copper_makes_it() {
    for (net, from, to) in [("/ODD", 104.1, 105.7), ("/LONG", 122.3, 122.9)] {
        let body = audit(&[net]).await;
        assert_eq!(body["finding_count"], 1, "{body:#}");
        assert_runs(&findings(&body)[0], (from, 86.0), (to, 86.0));
    }
}

/// A footprint's own GND zone bridges the split. kicad-cli does not refill it.
#[tokio::test]
async fn a_zone_in_a_footprint_is_return_copper_as_saved() {
    let body = audit(&["/BRIDGE"]).await;
    assert_eq!(body["finding_count"], 0, "{body:#}");
    assert_eq!(body["status"], "incomplete");
    assert_eq!(reasons(&body), ["footprint_zone"]);
    let detail = body["coverage"]["not_measured"][0]["detail"].as_str();
    assert!(detail.unwrap().contains("'patch'"), "{body:#}");

    // KiCad fills no footprint's zone when it refills the board, so without its
    // fill there is void where it keeps the other zones out.
    let saved = with_unfilled_zone("patch", "\t\t");
    let body = Bench::new(&saved, &saved).audit(&["/BRIDGE"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_runs(&findings(&body)[0], (128.5, 73.0), (131.5, 73.0));
    assert_eq!(body["coverage"]["status"], "complete");
}

/// The antipad's edge is at y 72.05, between the centre line at 72 and the
/// trace's edge at 72.1.
#[tokio::test]
async fn void_under_part_of_the_width_is_a_finding() {
    let body = audit(&["/GRAZE"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_runs(&findings(&body)[0], (144.76, 72.0), (145.24, 72.0));
}

#[tokio::test]
async fn void_under_an_arc_is_one_finding() {
    let body = audit(&["/ARC"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    // The centre line of the 7 mm arc is at the void's sides, x 144 and 146, there;
    // the edge of its width is 0.014 mm sooner.
    let y = 84.0 - 48.0_f64.sqrt();
    assert_runs(&findings(&body)[0], (144.0, y), (146.0, y));
}

#[tokio::test]
async fn each_plane_beside_a_trace_is_audited() {
    let body = audit(&["/STRIP"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_eq!(findings(&body)[0]["reference_layer"], "In1.Cu");
    let references = body["layers"][0]["reference_layers"].as_array().unwrap();
    let counts: Vec<_> = references
        .iter()
        .map(|r| {
            (
                r["layer"].as_str().unwrap(),
                r["finding_count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(counts, [("In1.Cu", 1), ("In3.Cu", 0)]);
}

#[tokio::test]
async fn fill_kicad_marks_as_an_island_is_no_return_copper() {
    let body = audit(&["/PATCH"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_runs(&findings(&body)[0], (133.0, 66.0), (141.0, 66.0));
}

#[tokio::test]
async fn a_teardrop_makes_no_layer_a_reference() {
    let body = audit(&["/AUX"]).await;
    assert_eq!(body["status"], "clear", "{body:#}");
    let references = body["layers"][0]["reference_layers"].as_array().unwrap();
    assert_eq!(references.len(), 1, "{body:#}");
    assert_eq!(references[0]["layer"], "In3.Cu");
}

#[tokio::test]
async fn a_layer_with_no_plane_beside_it_is_not_measured() {
    let mut bench = Bench::new(BOARD, BOARD);
    bench.kicad_cli = "no-kicad-cli-is-needed".to_string();
    let body = bench.audit(&["/BACK"]).await;
    assert_eq!(body["status"], "incomplete", "{body:#}");
    let entry = &body["coverage"]["not_measured"][0];
    assert_eq!(entry["reason"], "no_reference_plane");
    assert_eq!(entry["layer"], "B.Cu");
    assert_eq!(entry["nets"], json!(["/BACK"]));
    assert_eq!(body["sources"]["fill"], Value::Null);
}

#[tokio::test]
async fn a_stale_fill_is_reported_with_what_the_refill_shows() {
    let body = Bench::new(STALE, BOARD).audit(&["/GRAZE"]).await;
    assert_eq!(body["finding_count"], 1, "{body:#}");
    assert_eq!(reasons(&body), ["stale_fill"]);

    // The other way round: only the saved fill interrupts the trace.
    let body = Bench::new(BOARD, STALE).audit(&["/GRAZE"]).await;
    assert_eq!(body["finding_count"], 0, "{body:#}");
    assert_eq!(body["status"], "incomplete");
    assert_eq!(reasons(&body), ["stale_fill"]);
}

/// The fixture as KiCad saves it with the zone `name` unfilled, whose lines
/// start with `tab`.
fn with_unfilled_zone(name: &str, tab: &str) -> String {
    let named = BOARD.find(&format!("(name \"{name}\")")).unwrap();
    let start = BOARD[..named].rfind(&format!("\n{tab}(zone\n")).unwrap() + 1;
    let close = format!("\n{tab})\n");
    let end = start + BOARD[start..].find(&close).unwrap() + close.len();
    let mut zone = BOARD[start..end].replacen("(fill yes", "(fill", 1);
    let close = format!("\n{tab}\t)\n");
    while let Some(at) = zone.find(&format!("{tab}\t(filled_polygon\n")) {
        let end = at + zone[at..].find(&close).unwrap() + close.len();
        zone.replace_range(at..end, "");
    }
    format!("{}{zone}{}", &BOARD[..start], &BOARD[end..])
}

#[tokio::test]
async fn an_unfilled_zone_is_never_clear() {
    let saved = with_unfilled_zone("left", "\t");
    let body = Bench::new(&saved, BOARD).audit(&["/USB_P"]).await;
    assert_eq!(body["finding_count"], 0, "{body:#}");
    assert_eq!(body["status"], "incomplete");
    assert_eq!(reasons(&body), ["unfilled_zone"]);
    assert_eq!(body["coverage"]["not_measured"][0]["layer"], "In1.Cu");
}

#[tokio::test]
async fn a_board_without_a_stackup_is_not_measured() {
    let board = std::fs::read_to_string(fixture("zone_stitching_kicad10.kicad_pcb")).unwrap();
    let body = Bench::new(&board, &board).audit(&["SIG"]).await;
    assert_eq!(body["status"], "incomplete", "{body:#}");
    assert_eq!(reasons(&body)[0], "no_stackup");
}

/// KiCad writes the stackup from the board's own layers: a file whose two
/// lists differ was written by something else.
#[tokio::test]
async fn a_stackup_of_other_layers_is_not_measured() {
    let board = BOARD.replacen(
        "(layer \"In4.Cu\"\n\t\t\t\t(type \"copper\")",
        "(layer \"In5.Cu\"\n\t\t\t\t(type \"copper\")",
        1,
    );
    assert_ne!(board, BOARD);
    let body = Bench::new(&board, &board).audit(&["/CLK"]).await;
    assert_eq!(body["status"], "incomplete", "{body:#}");
    assert_eq!(reasons(&body), ["stackup_mismatch"]);
}

#[tokio::test]
async fn a_net_that_is_a_pour_is_not_measured() {
    let body = audit(&["+3V3"]).await;
    assert_eq!(body["status"], "incomplete", "{body:#}");
    assert_eq!(reasons(&body), ["no_traces", "copper_not_traces"]);
    let detail = &body["coverage"]["not_measured"][1]["detail"];
    assert!(
        detail
            .as_str()
            .unwrap()
            .ends_with("1 graphic shape, 1 zone"),
        "{detail}"
    );
}

/// KiCad writes no track or arc without a width.
#[tokio::test]
async fn a_track_or_arc_that_does_not_read_is_not_measured() {
    for (net, kind) in [("/BACK", "1 track"), ("/ARC", "1 arc")] {
        let at = BOARD.find(&format!("(net \"{net}\")")).unwrap();
        let start = BOARD[..at].rfind("(width 0.2)").unwrap();
        let board = format!("{}(width 0){}", &BOARD[..start], &BOARD[start + 11..]);
        let body = Bench::new(&board, BOARD).audit(&["/AUX"]).await;
        assert_eq!(body["status"], "incomplete", "{body:#}");
        assert_eq!(reasons(&body), ["unreadable_items"]);
        let detail = &body["coverage"]["not_measured"][0]["detail"];
        assert!(detail.as_str().unwrap().ends_with(kind), "{detail}");
    }
}

#[tokio::test]
async fn a_class_holds_the_nets_the_project_puts_in_it() {
    let bench = Bench::new(BOARD, BOARD);
    let (_, body) = bench.call(json!({ "netclasses": ["Clock"] })).await;
    assert_eq!(body["nets"], json!(["/CLK"]), "{body:#}");

    // Default holds the nets of no other class, here without the reference.
    let (_, body) = bench.call(json!({ "netclasses": ["Default"] })).await;
    assert_eq!(
        body["nets"],
        json!([
            "+3V3", "/ARC", "/AUX", "/BACK", "/BARE", "/BRIDGE", "/GRAZE", "/LANE_N", "/LANE_P",
            "/LONG", "/ODD", "/PATCH", "/SLOT", "/SLOW", "/STRIP", "/WIDE"
        ]),
        "{body:#}"
    );

    // Without a project every net is in KiCad's own Default.
    std::fs::remove_file(bench.board.with_extension("kicad_pro")).unwrap();
    let (_, body) = bench.call(json!({ "netclasses": ["Default"] })).await;
    assert_eq!(body["nets"].as_array().unwrap().len(), 19, "{body:#}");
    assert_eq!(body["sources"]["rules"], "kicad_defaults");
}

#[tokio::test]
async fn nets_that_cannot_be_audited_are_refused() {
    let bench = Bench::new(BOARD, BOARD);
    let mut project: Value = serde_json::from_str(PROJECT).unwrap();
    let classes = project["net_settings"]["classes"].as_array_mut().unwrap();
    let mut unused = classes[0].clone();
    unused["name"] = json!("Unused");
    classes.push(unused);
    std::fs::write(bench.board.with_extension("kicad_pro"), project.to_string()).unwrap();
    for (arguments, field, reason) in [
        (json!({}), "nets", "name the nets to audit"),
        (
            json!({ "nets": ["/CLOCK"] }),
            "nets",
            "no net named '/CLOCK'",
        ),
        (
            json!({ "nets": ["GND"] }),
            "nets",
            "'GND' is the reference_net",
        ),
        (
            json!({ "nets": ["/CLK"], "reference_net": "VSS" }),
            "reference_net",
            "no net named 'VSS'",
        ),
        (
            json!({ "netclasses": ["Fast"] }),
            "netclasses",
            "defines no net class 'Fast'",
        ),
        (
            json!({ "netclasses": ["Unused"] }),
            "netclasses",
            "'Unused' holds no net",
        ),
    ] {
        let (is_error, body) = bench.call(arguments).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], field, "{body:#}");
        assert!(body.to_string().contains(reason), "{reason}: {body:#}");
    }
}

#[tokio::test]
async fn a_file_that_does_not_read_is_refused() {
    for (extension, content) in [
        ("kicad_pcb", &b"(kicad_pcb (version"[..]),
        ("kicad_pro", b"{"),
        ("kicad_dru", b"\xff"),
    ] {
        let bench = Bench::new(BOARD, BOARD);
        std::fs::write(bench.board.with_extension(extension), content).unwrap();
        let (is_error, body) = bench.call(json!({ "nets": ["/CLK"] })).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
        let path = body["error"]["path"].as_str().unwrap();
        assert!(path.ends_with(extension), "{body:#}");
    }
}

/// None there, and one that exits as KiCad's does for a board it cannot load.
#[tokio::test]
async fn a_kicad_cli_that_refills_nothing_is_refused() {
    let mut bench = Bench::new(BOARD, BOARD);
    let (sh, bat) = ("#!/bin/sh\nexit 3\n", "@exit /b 3\r\n");
    let failing = cli::test_support::write_script(bench.tools.path(), "failing", sh, bat);
    // By its path, as a bare name falls back to an installed KiCad.
    let absent = bench.tools.path().join("no-such-kicad-cli");
    for (kicad_cli, kind) in [(absent, "plan_blocked"), (failing, "malformed_file")] {
        bench.kicad_cli = kicad_cli.display().to_string();
        let (is_error, body) = bench.call(json!({ "nets": ["/CLK"] })).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], kind, "{body:#}");
    }
}

#[tokio::test]
async fn the_copy_has_the_project_and_its_rules_without_creepage() {
    let bench = Bench::new(BOARD, BOARD);
    let clearance = "(version 1)\n(rule \"a\"\n\t(constraint clearance (min 0.3mm)))\n";
    let creepage = "(rule \"b\"\n\t(constraint creepage (min 8mm)))\n";
    let rules = bench.board.with_extension("kicad_dru");
    std::fs::write(&rules, format!("{clearance}{creepage}")).unwrap();
    bench.audit(&["/CLK"]).await;
    let seen = |name: &str| std::fs::read_to_string(bench.tools.path().join(name)).unwrap();
    assert_eq!(seen("seen.kicad_pro"), PROJECT);
    assert!(seen("seen.kicad_dru").contains("clearance"));
    assert!(!seen("seen.kicad_dru").contains("creepage"));
}

/// Findings of no board: the answer's own limit.
#[test]
fn an_answer_lists_its_longest_findings_and_counts_them_all() {
    let tree = parse_board(BOARD).unwrap();
    let nets = BTreeSet::from(["/CLK".to_string()]);
    let mut saved = Saved::read(&tree, "GND").unwrap();
    saved.select(&tree, &nets);
    let gaps = (1..=MAX_FINDINGS + 1)
        .map(|length| Gap {
            start: (0.0, 0.0),
            end: (length as f64, 0.0),
            length: length as f64,
        })
        .collect();
    let measured = [Measured {
        trace: 0,
        reference: "In1.Cu".to_string(),
        gaps,
        own_antipad: 0.0,
    }];
    let body = report(&saved, &nets, "GND", &measured, &BTreeSet::new());
    assert_eq!(body["finding_count"], MAX_FINDINGS + 1);
    assert_eq!(body["truncated"], true);
    assert_eq!(findings(&body).len(), MAX_FINDINGS);
    assert_eq!(findings(&body)[0]["length_mm"], (MAX_FINDINGS + 1) as f64);
}

/// How far to the right of `at` the antipads of `net` reach on In1.Cu.
fn antipad_right_of(at: P, net: &str, (saved, planes, rules): (&Saved, &[Plane], &Rules)) -> f64 {
    let antipads = own_antipads(saved, planes, rules, (net, "GND"), "In1.Cu");
    let covered = |r: f64| antipads.iter().any(|a| a.contains((at.0 + r, at.1)));
    let reach = (0..200).map(|k| f64::from(k) / 100.0 + 0.0001);
    reach.take_while(|r| covered(*r)).last().unwrap()
}

fn project_rules() -> Rules {
    Rules::parse(PathBuf::from("board.kicad_pro"), Some(PROJECT)).unwrap()
}

fn close(found: f64, expected: f64) -> bool {
    (found - expected).abs() < 0.011
}

/// Around `/WIDE`'s via on In1.Cu: land radius 0.3, hole radius 0.15.
#[test]
fn an_antipad_is_as_large_as_its_rules_make_it() {
    let tree = parse_board(BOARD).unwrap();
    let mut saved = Saved::read(&tree, "GND").unwrap();
    let mut planes = std::mem::take(&mut saved.planes);
    let reach = |planes: &[Plane], rules: &Rules| {
        antipad_right_of((110.0, 80.0), "/WIDE", (&saved, planes, rules))
    };

    // The zones' 0.3 is above the classes' 0.2 and the board's minimum.
    assert!(close(reach(&planes, &project_rules()), 0.3 + 0.3));
    let mut above = project_rules();
    above.min_clearance = 0.5;
    assert!(close(reach(&planes, &above), 0.3 + 0.5));
    let mut above = project_rules();
    let assigned = [("GND".to_string(), vec!["USB".to_string()])];
    above.assignments.extend(assigned);
    assert!(close(reach(&planes, &above), 0.3 + 0.35));
    let mut above = project_rules();
    above.hole_clearance = 0.7;
    assert!(close(reach(&planes, &above), 0.15 + 0.7));

    // As far as no copper is nearer.
    for plane in &mut planes {
        plane.clearance = 0.6;
    }
    let rules = project_rules();
    assert!(close(reach(&planes, &rules), 0.3 + 0.6));
    let plane = planes.iter_mut().find(|plane| plane.layer == "In1.Cu");
    let copper = &mut plane.unwrap().copper;
    for x in [110.7, 106.0] {
        let near = vec![(x, 65.0), (x + 0.1, 65.0), (x + 0.1, 81.0), (x, 81.0)];
        copper.extend(Region::new(vec![near]));
    }
    assert!(close(reach(&planes, &rules), 0.7));
    // So for a pad: the land of J1.1 ends at x 105.85.
    let pad = antipad_right_of((105.0, 66.0), "/USB_P", (&saved, &planes, &rules));
    assert!(close(pad, 1.0));
}

/// A second zone at `/WIDE`'s via, beside the one of clearance 0.3. KiCad
/// 10.0.8 cuts the same antipads, whichever of the two has the higher priority.
#[test]
fn the_smallest_clearance_of_the_zones_around_a_via_counts() {
    let tree = parse_board(BOARD).unwrap();
    let saved = Saved::read(&tree, "GND").unwrap();
    let around = [(105.0, 75.0), (115.0, 75.0), (115.0, 85.0), (105.0, 85.0)];
    // Bent round the via: 3 mm from it at the nearest.
    let bent = [
        (105.0, 75.0),
        (115.0, 75.0),
        (115.0, 85.0),
        (113.0, 85.0),
        (113.0, 77.0),
        (107.0, 77.0),
        (107.0, 85.0),
        (105.0, 85.0),
    ];
    for (outline, clearance, counts) in [
        (&around[..], 0.9, 0.3),
        (&around, 0.25, 0.25),
        (&bent, 0.9, 0.3),
        (&bent, 0.25, 0.3),
    ] {
        let mut planes = planes(&tree, &saved.model.copper, "GND");
        planes.push(Plane {
            layer: "In1.Cu".to_string(),
            zone: "other".to_string(),
            in_footprint: false,
            filled: true,
            clearance,
            min_thickness: 0.25,
            outline: Region::new(vec![outline.to_vec()]),
            copper: Region::new(vec![bent.to_vec()]).into_iter().collect(),
        });
        let board = (&saved, &planes[..], &project_rules());
        let reach = antipad_right_of((110.0, 80.0), "/WIDE", board);
        assert!(close(reach, 0.3 + counts), "{clearance}: {reach}");
    }
}

/// `/BARE`'s via and pad have no land on In1.Cu unless something joins them
/// there: land radius 0.3 and 0.85, hole radius 0.15 and 0.5. KiCad 10.0.8
/// cuts the same antipads.
#[test]
fn a_land_kicad_keeps_for_what_joins_it_has_an_antipad() {
    let tree = parse_board(BOARD).unwrap();
    let mut saved = Saved::read(&tree, "GND").unwrap();
    let mut planes = std::mem::take(&mut saved.planes);
    // What the rules give, whatever copper the fixture's fill has there.
    for plane in &mut planes {
        plane.copper.clear();
    }
    let rules = project_rules();
    let (via, pad) = ((116.0, 74.0), (122.0, 74.0));
    let track_from = |(x, y): P| Track {
        a: (x, y),
        b: (x, y - 4.0),
        half_width: 0.1,
        sag: 0.0,
        layer: "In1.Cu".to_string(),
        net: Some("/BARE".to_string()),
    };
    // A track that ends within its half width of the hole joins it; one that
    // ends on the land alone does not.
    for (at, away, reach) in [
        (via, 0.24, 0.3 + 0.3),
        (via, 0.28, 0.15 + 0.3),
        (pad, 0.59, 0.85 + 0.3),
        (pad, 0.62, 0.5 + 0.3),
    ] {
        saved.model.tracks.push(track_from((at.0, at.1 - away)));
        let found = antipad_right_of(at, "/BARE", (&saved, &planes, &rules));
        assert!(close(found, reach), "{away}: {found}");
        saved.model.tracks.pop();
    }

    // Nor does one beside a slot: that of `/LONG`'s pad is 1 wide and 3 long.
    let (slot, net) = ((124.0, 86.0), Some("/LONG".to_string()));
    let long = saved.model.pads.iter_mut().find(|pad| pad.net == net);
    long.unwrap().flash = vec![("In1.Cu".to_string(), Flash::IfJoined)];
    let mut beside = track_from((slot.0 - 0.7, slot.1 + 2.0));
    beside.net = net;
    saved.model.tracks.push(beside);
    let found = antipad_right_of(slot, "/LONG", (&saved, &planes, &rules));
    assert!(close(found, 0.5 + 0.3), "{found}");

    // A via stacked on it joins it too, and one whose land alone reaches it, as
    // a zone may keep that land, is taken not to.
    let same = |other: &&Via| other.at == via;
    let other = saved.model.vias.iter().find(same).unwrap().clone();
    for (away, flash, reach) in [
        (0.0, Flash::IfJoined, 0.3 + 0.3),
        (0.4, Flash::Yes, 0.15 + 0.3),
    ] {
        let mut other = other.clone();
        other.at.0 -= away;
        other.flash.fill(flash);
        saved.model.vias.push(other);
        let found = antipad_right_of(via, "/BARE", (&saved, &planes, &rules));
        assert!(close(found, reach), "{away}: {found}");
        saved.model.vias.pop();
    }
}

/// One board saved by KiCad 10 and by 10.99, which writes the outlines of a
/// footprint's zones in the footprint's frame
/// (`kicad_10_99_footprint_frame/README.md`).
#[test]
fn a_footprint_zones_outline_reads_in_board_coordinates() {
    let boxes = |board: &str| {
        let tree = parse_board(board).unwrap();
        let framed = copperpour_sexp::board::footprint_zones_in_footprint_frame(&tree);
        let mut boxes = Vec::new();
        for footprint in copperpour_sexp::board::footprints(&tree) {
            for zone in footprint.find_all("zone") {
                let bbox = drawn_around(zone, framed.then_some(footprint))
                    .unwrap()
                    .bbox;
                boxes.push([bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y]);
            }
        }
        boxes.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        boxes
    };
    let old = boxes(include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb"
    ));
    let new = boxes(include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas.kicad_pcb"
    ));
    assert!(!old.is_empty());
    assert_eq!(old.len(), new.len());
    for (a, b) in old.iter().flatten().zip(new.iter().flatten()) {
        assert!((a - b).abs() < 1e-5, "{old:?} {new:?}");
    }
}

#[test]
fn an_interruption_elsewhere_does_not_agree() {
    let measured = |start: f64| Measured {
        trace: 0,
        reference: "In1.Cu".to_string(),
        gaps: vec![Gap {
            start: (start, 0.0),
            end: (2.0, 0.0),
            length: 2.0 - start,
        }],
        own_antipad: 0.0,
    };
    assert!(agree(&measured(1.0), &measured(1.005)));
    assert!(!agree(&measured(1.0), &measured(1.02)));
}

/// Two antipads of radius 0.5, 0.8 apart. A disc of 0.125 touches both with
/// its centre 0.4802 off the line between them, so its near side is at 0.3552.
#[test]
fn a_neck_ends_where_the_filler_can_keep_copper() {
    let to = |apart: f64| neck(((0.0, 0.0), 0.5), ((apart, 0.0), 0.5), 0.125, 0.0);
    let bare = to(0.8).unwrap();
    for (y, inside) in [(0.0, true), (0.35, true), (-0.35, true), (0.36, false)] {
        assert_eq!(bare.contains((0.4, y)), inside, "{y}");
    }
    // The disc fits on the line: bare beside each antipad, and not between.
    let bare = to(1.24).unwrap();
    assert!(!bare.contains((0.62, 0.001)));
    assert!(bare.contains((0.502, 0.001)) && bare.contains((0.738, 0.001)));
    // It passes between them, and one antipad is inside the other.
    assert!(to(1.26).is_none());
    assert!(neck(((0.0, 0.0), 0.5), ((0.1, 0.0), 0.2), 0.125, 0.0).is_none());
}

/// Two pieces whose edges cross at x 5: to the left of it a wedge between
/// them is bare, and no corner of either marks where it ends.
#[test]
fn a_void_may_end_where_two_pieces_cross() {
    let piece = |ring: &[P]| Region::new(vec![ring.to_vec()]).unwrap();
    let below = piece(&[(-1.0, -2.0), (13.0, -2.0), (13.0, 0.8), (-1.0, -0.6)]);
    let above = piece(&[(-1.0, 2.0), (13.0, 2.0), (13.0, -0.8), (-1.0, 0.6)]);
    let bare = uncovered(&[&below, &above], (0.0, 0.0), (12.0, 0.0), 1.0);
    assert_eq!(bare.len(), 1, "{bare:?}");
    assert!(
        bare[0].0.abs() < 1e-9 && (bare[0].1 - 5.0).abs() < 1e-9,
        "{bare:?}"
    );
}

/// Live, against a real kicad-cli: it confirms the fixture's saved fill, and
/// not the stale one.
///
///     KICAD_CLI=/usr/bin/kicad-cli \
///     cargo test -p copperpour-tools-pcb --lib reference_planes::tests::live -- --ignored
#[tokio::test]
#[ignore = "needs a real kicad-cli"]
async fn live_kicad_cli_refills_a_copy() {
    let kicad_cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
    for (saved, expected) in [(BOARD, vec![]), (STALE, vec!["stale_fill"])] {
        let mut bench = Bench::new(saved, "");
        // With empty settings of its own, never the account's.
        let settings = bench.tools.path().join("settings").display().to_string();
        bench.kicad_cli = cli::test_support::write_script(
            bench.tools.path(),
            "isolated-kicad-cli",
            &format!(
                "#!/bin/sh\nexport KICAD_CONFIG_HOME='{settings}'\nexec '{kicad_cli}' \"$@\"\n"
            ),
            &format!("@set \"KICAD_CONFIG_HOME={settings}\"\r\n@\"{kicad_cli}\" %*\r\n"),
        )
        .display()
        .to_string();
        let body = bench.audit(&["/GRAZE", "/USB_N", "/USB_P"]).await;
        assert_eq!(body["finding_count"], 1, "{body:#}");
        assert_eq!(findings(&body)[0]["net"], "/GRAZE");
        assert_eq!(reasons(&body), expected, "{body:#}");
        assert_eq!(std::fs::read_to_string(&bench.board).unwrap(), saved);
    }
}
