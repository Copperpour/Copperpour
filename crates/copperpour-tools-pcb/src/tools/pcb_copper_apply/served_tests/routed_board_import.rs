//! `plan_routed_board_import`, served by the same double of KiCad, with a fake
//! kicad-cli that answers one report for the board as it is and another for the
//! copy with the new copper (`issue_96_import.README.md`).

use super::*;

const TOOL: &str = "plan_routed_board_import";
const BEFORE: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_96_import_before.drc.json");
const AFTER: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_96_import_after.drc.json");
/// The lines a router adds: T1 and V1, with UUIDs of its own.
const ROUTED: &str = "\
    \t(segment (start 130 90) (end 135 90) (width 0.25) (layer \"F.Cu\") (net \"NET_D\") (uuid \"00000000-0000-4000-8000-000000000001\"))\n\
    \t(via (at 135 90) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net \"NET_D\") (uuid \"00000000-0000-4000-8000-000000000002\"))\n";
/// A zone of NET_D on B.Cu, under T1 and V1, as `kicad-cli pcb upgrade --force`
/// of KiCad 10.0.9 writes it.
const ZONE: &str = r#"	(zone
		(net "NET_D")
		(layer "B.Cu")
		(uuid "5a0e0000-0000-4000-8000-000000000001")
		(hatch edge 0.5)
		(connect_pads
			(clearance 0.2)
		)
		(min_thickness 0.25)
		(fill yes
			(thermal_gap 0.5)
			(thermal_bridge_width 0.5)
			(island_removal_mode 0)
		)
		(polygon
			(pts
				(xy 128 80) (xy 138 80) (xy 138 92) (xy 128 92)
			)
		)
	)
"#;
/// T1's UUID on the checked copy, which tells the two copies apart.
const T1_ON_COPY: &str = "ef30b2e2-bce5-4790-a3bd-a7a3fbd49b1d";

fn report(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The report of the copy, had the new copper joined all of NET_D.
fn connected() -> Value {
    let mut report = report(AFTER);
    let missing = report["unconnected_items"].as_array_mut().unwrap();
    missing.retain(|finding| !finding.to_string().contains("NET_D"));
    report
}

fn project() -> Value {
    json!({
        "board": { "design_settings": { "rule_severities": {} } },
        "net_settings": { "classes": [{
            "name": "Default", "clearance": 0.2, "track_width": 0.2,
            "via_diameter": 0.6, "via_drill": 0.3, "priority": 2147483647_i64
        }] }
    })
}

/// `BOARD_TEXT` with `lines` before its closing parenthesis.
fn with(lines: &str) -> String {
    let kept = BOARD_TEXT.trim_end().strip_suffix(')').unwrap();
    format!("{kept}{lines})\n")
}

struct Scene {
    kicad: Kicad,
    dir: tempfile::TempDir,
}

impl Scene {
    /// KiCad with the board open and its project saved; kicad-cli answers
    /// `before` for the board and `after` for the copy with the new copper.
    async fn new(before: &Value, after: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, report) in [("before", before), ("after", after)] {
            std::fs::write(dir.path().join(name), report.to_string()).unwrap();
        }
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "kicad-cli",
            &format!(
                "#!/bin/sh\nprev=\n\
                 for a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 report=before\n\
                 grep -q {T1_ON_COPY} \"$last\" && report=after\n\
                 grep -q '(at 135 90).*/a/b' \"$last\" && report=after\n\
                 cp \"$last\" \"{dir}/$report.kicad_pcb\"\n\
                 [ -f '{dir}/during' ] && . '{dir}/during'\n\
                 cp \"{dir}/$report\" \"$out\"\nexit 0\n",
                dir = dir.path().display()
            ),
            "@exit /b 1\r\n",
        );
        let kicad = kicad_checking_with(&cli).await;
        let scene = Self { kicad, dir };
        scene.save_project(&project());
        scene
    }

    async fn recorded() -> Self {
        Self::new(&report(BEFORE), &report(AFTER)).await
    }

    fn save_project(&self, project: &Value) {
        std::fs::write(
            self.kicad.board_path.with_extension("kicad_pro"),
            project.to_string(),
        )
        .unwrap();
    }

    async fn import_with(&self, routed: &str, extra: Value) -> (bool, Value) {
        let path = self.dir.path().join("routed.kicad_pcb");
        std::fs::write(&path, routed).unwrap();
        let mut arguments = json!({ "routed_board_path": path });
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        self.kicad.call_tool(TOOL, arguments).await
    }

    async fn import(&self, routed: &str) -> (bool, Value) {
        self.import_with(routed, json!({})).await
    }

    /// Refused with one reason that has `reason` in it, and KiCad only read.
    fn assert_blocked(&self, (is_error, answer): (bool, Value), reason: &str) -> Value {
        assert!(is_error, "{answer:#}");
        assert_eq!(kind(&answer), "plan_blocked", "{answer:#}");
        let reasons = answer["error"]["reasons"].as_array().unwrap();
        assert!(
            reasons
                .iter()
                .any(|given| given.as_str().unwrap().contains(reason)),
            "{reason}: {answer:#}"
        );
        assert!(answer.get("plan_revision").is_none(), "{answer:#}");
        self.assert_only_read();
        answer
    }

    fn assert_only_read(&self) {
        let sent = self.kicad.sent();
        assert!(
            !sent.iter().any(|sent| sent.starts_with("BeginCommit")
                || sent.starts_with("CreateItems")
                || sent.starts_with("DeleteItems")),
            "{sent:?}"
        );
    }
}

/// The new copper is graded by what differs between the two reports: the
/// board's own faults, its outline error among them, are not laid at its door.
#[tokio::test]
async fn an_import_reports_what_the_new_copper_does() {
    let scene = Scene::recorded().await;
    let (is_error, answer) = scene.import(&with(ROUTED)).await;
    assert!(!is_error, "{answer:#}");
    scene.assert_only_read();
    for (key, value) in [
        ("success", json!(false)),
        ("mutated", json!(false)),
        ("track_count", json!(1)),
        ("via_count", json!(1)),
        ("already_on_board_count", json!(5)),
        ("unproven", json!([])),
        ("warnings", json!([])),
        ("zone_refill_required", json!(false)),
        (
            "nets",
            json!([{
                "net": "NET_D", "status": "open", "unconnected_count_before": 0,
                "unconnected_count_after": 1,
                "track_count": 1, "via_count": 1, "length_mm": 5.0
            }]),
        ),
    ] {
        assert_eq!(answer[key], value, "{key}: {answer:#}");
    }
    assert_eq!(
        answer["nets_open_without_new_copper"]["nets"],
        json!([{ "net": "NET_C", "unconnected_count": 2 }]),
        "{answer:#}"
    );
    let drc = &answer["drc"];
    assert_eq!(drc["new_error_count"], 0, "{drc:#}");
    assert_eq!(drc["new_other_count"], 2, "{drc:#}");
    let named: Vec<&str> = drc["new_findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["items"][0]["planned"].as_str().unwrap())
        .collect();
    assert_eq!(
        named,
        ["track (130, 90)-(135, 90) on F.Cu", "via at (135, 90)"],
        "{drc:#}"
    );

    // kicad-cli saw the board as KiCad holds it and the copy with both items.
    let copy = |name: &str| std::fs::read_to_string(scene.dir.path().join(name)).unwrap();
    assert_eq!(copy("before.kicad_pcb"), BOARD_TEXT);
    let after = copy("after.kicad_pcb");
    assert!(after.contains("(at 135 90)"), "{after}");
    assert!(
        !after.contains("00000000-0000-4000"),
        "the routed file's own text reached the copy"
    );
}

/// `success` is claimed only for copper that joins its net at its class sizes
/// under checks that all ran.
#[tokio::test]
async fn success_needs_connected_nets_full_sizes_and_every_check() {
    let connected = connected();
    let before = report(BEFORE);

    let scene = Scene::new(&before, &connected).await;
    let asked = scene.dir.path().join("asked");
    std::fs::write(
        scene.dir.path().join("during"),
        format!("echo \"$@\" >> '{}'\n", asked.display()),
    )
    .unwrap();
    let (_, answer) = scene.import(&with(ROUTED)).await;
    assert_eq!(answer["success"], true, "{answer:#}");
    // Without it KiCad names one error of a track, and with new copper beside
    // the track possibly another old one.
    let asked = std::fs::read_to_string(asked).unwrap();
    assert_eq!(asked.matches("--all-track-errors").count(), 2, "{asked}");
    assert_eq!(answer["nets"][0]["status"], "connected", "{answer:#}");

    // A track below its class.
    let mut wide = project();
    wide["net_settings"]["classes"][0]["track_width"] = Value::Null;
    scene.save_project(&wide);
    let (_, answer) = scene
        .import(&with(&ROUTED.replace("(width 0.25)", "(width 0.15)")))
        .await;
    // The double's recorded T1 is 0.25 mm wide, so its copy has another UUID
    // and the fake kicad-cli answers the report of the board as it is.
    assert_eq!(answer["success"], false, "{answer:#}");
    assert_eq!(
        answer["nets"][0]["narrowed"],
        json!([{
            "what": "track_width", "class_size_mm": 0.2, "smallest_mm": 0.15, "count": 1,
            "length_mm": 5.0
        }]),
        "{answer:#}"
    );

    // A check the project ignores, and creepage left out.
    let ignored = |key: &str| {
        let mut after = connected.clone();
        after["ignored_checks"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "key": key, "description": key }));
        after
    };
    let scene = Scene::new(&before, &ignored("shorting_items")).await;
    let (_, answer) = scene.import(&with(ROUTED)).await;
    assert_eq!(answer["success"], false, "{answer:#}");
    assert!(
        answer["unproven"].to_string().contains("shorting_items"),
        "{answer:#}"
    );
    // A class can be below the board's minimum, which only this check knows.
    let scene = Scene::new(&before, &ignored("track_width")).await;
    let (_, answer) = scene.import(&with(ROUTED)).await;
    assert_eq!(answer["success"], false, "{answer:#}");
    // One of the checks KiCad ignores in a new project says nothing of copper.
    let scene = Scene::new(&before, &ignored("track_not_centered_on_via")).await;
    let (_, answer) = scene.import(&with(ROUTED)).await;
    assert_eq!(answer["success"], true, "{answer:#}");

    // Ran, and found something the project makes a warning.
    let mut lenient = connected.clone();
    lenient["violations"][4]["type"] = json!("hole_to_hole");
    let scene = Scene::new(&before, &lenient).await;
    let (is_error, answer) = scene.import(&with(ROUTED)).await;
    assert!(!is_error, "{answer:#}");
    assert_eq!(answer["success"], false, "{answer:#}");
    assert!(
        answer["unproven"]
            .to_string()
            .contains("1 new finding of hole_to_hole"),
        "{answer:#}"
    );

    let scene = Scene::new(&before, &connected).await;
    std::fs::write(
        scene.kicad.board_path.with_extension("kicad_dru"),
        "(version 1)\n(rule \"c\" (constraint creepage (min 1mm)))\n",
    )
    .unwrap();
    for (skip, proven) in [(false, true), (true, false)] {
        let (_, answer) = scene
            .import_with(&with(ROUTED), json!({ "skip_creepage": skip }))
            .await;
        assert_eq!(answer["success"], proven, "{answer:#}");
    }

    // A typo in the custom rules, for which KiCad leaves the file out, and a text
    // variable, which it expands and Copperpour does not.
    let scene = Scene::new(&before, &connected).await;
    for (constraint, min, proven) in [
        ("clearance", "0.1mm", true),
        ("clearence", "0.1mm", false),
        ("clearance", "${CLR}", false),
    ] {
        std::fs::write(
            scene.kicad.board_path.with_extension("kicad_dru"),
            format!("(version 1)\n(rule \"c\" (constraint {constraint} (min {min})))\n"),
        )
        .unwrap();
        let (_, answer) = scene.import(&with(ROUTED)).await;
        assert_eq!(answer["success"], proven, "{answer:#}");
        assert_eq!(
            answer["unproven"].to_string().contains("custom rules"),
            !proven,
            "{answer:#}"
        );
        assert_eq!(answer["drc"]["project_rules_applied"], proven, "{answer:#}");
    }

    let scene = Scene::new(&before, &ignored("unconnected_items")).await;
    let (_, answer) = scene.import(&with(ROUTED)).await;
    assert_eq!(answer["success"], false, "{answer:#}");
    assert_eq!(answer["nets"][0]["status"], "unknown", "{answer:#}");
    assert_eq!(
        answer["nets"][0]["unconnected_count_after"],
        Value::Null,
        "{answer:#}"
    );
}

/// KiCad shows the nets `/a/b` and `/a{slash}b` alike, so a gap on either
/// leaves the one with new copper unknown, neither open nor connected.
#[tokio::test]
async fn a_gap_on_one_of_two_nets_shown_alike_is_on_neither() {
    let renamed = |text: &str| text.replace("NET_B", "/a/b").replace("NET_C", "/a{slash}b");
    // The recorded reports with their gaps on `/a{slash}b`, as KiCad shows it.
    let shown = |report: Value| -> Value {
        serde_json::from_str(&report.to_string().replace("NET_C", "/a/b")).unwrap()
    };
    let routed = renamed(&with(&ROUTED.replace("NET_D", "/a/b")));
    let without_gaps = |mut report: Value| {
        report["unconnected_items"] = json!([]);
        report
    };
    for (before, after, status, count, unproven) in [
        (
            shown(report(BEFORE)),
            shown(connected()),
            "unknown",
            Value::Null,
            json!([
                "KiCad shows two nets of the board as '/a/b', so which one misses a connection \
                 is not known"
            ]),
        ),
        // With no gap on either, the net is finished.
        (
            without_gaps(report(BEFORE)),
            without_gaps(connected()),
            "connected",
            json!(0),
            json!([]),
        ),
    ] {
        let scene = Scene::new(&before, &after).await;
        {
            let mut board = scene.kicad.board.lock().unwrap();
            board.text = Some(renamed(BOARD_TEXT));
            board.net_b_name = Some("/a/b");
        }
        let (is_error, answer) = scene.import(&routed).await;
        assert!(!is_error, "{answer:#}");
        let net = &answer["nets"][0];
        assert_eq!(net["net"], "/a/b", "{answer:#}");
        assert_eq!(net["status"], status, "{answer:#}");
        for key in ["unconnected_count_before", "unconnected_count_after"] {
            assert_eq!(net[key], count, "{key}: {answer:#}");
        }
        assert_eq!(answer["unproven"], unproven, "{answer:#}");
        assert_eq!(answer["success"], unproven == json!([]), "{answer:#}");
    }

    // With new copper on neither, the answer says the name is of two nets.
    let mut cut = shown(connected());
    let missing = cut["unconnected_items"].as_array_mut().unwrap();
    missing.push(missing[0].clone());
    for after in [shown(connected()), cut] {
        let scene = Scene::new(&shown(report(BEFORE)), &after).await;
        scene.kicad.board.lock().unwrap().text = Some(renamed(BOARD_TEXT));
        let (is_error, answer) = scene.import(&renamed(&with(ROUTED))).await;
        if is_error {
            scene.assert_blocked(
                (is_error, answer),
                "/a/b (a name KiCad shows for two nets) has 3 missing connections between items \
                 the board already had, instead of 2",
            );
            continue;
        }
        assert_eq!(answer["success"], true, "{answer:#}");
        assert_eq!(
            answer["nets_open_without_new_copper"]["nets"],
            json!([{ "net": "/a/b", "unconnected_count": 2, "shown_for_two_nets": true }]),
            "{answer:#}"
        );
    }
}

/// Tracks on a net with a zone can stand in for the zone, which the DRC does
/// not see. They can also be the short ones that join pads to it, so they are
/// said and not refused.
#[tokio::test]
async fn new_tracks_on_a_net_with_a_zone_are_a_warning() {
    let scene = Scene::new(&report(BEFORE), &connected()).await;
    scene.kicad.board.lock().unwrap().text = Some(with(ZONE));
    let (track, via) = ROUTED.split_at(ROUTED.find("\t(via").unwrap());
    for (added, warnings) in [
        (
            track,
            json!([
                "NET_D has a copper zone and got new tracks: check that they join pads to the \
                 zone and do not stand in for it"
            ]),
        ),
        (via, json!([])),
    ] {
        let (is_error, answer) = scene.import(&with(&format!("{ZONE}{added}"))).await;
        assert!(!is_error, "{answer:#}");
        assert_eq!(answer["warnings"], warnings, "{answer:#}");
        assert_eq!(answer["success"], true, "{answer:#}");
        assert_eq!(answer["zone_refill_required"], true, "{answer:#}");
    }
}

/// KiCad records a check up to a limit, 499 findings of `unconnected_items` and
/// 199 of most others, so a report at it can lack what the new copper does.
#[tokio::test]
async fn a_check_kicad_stopped_recording_proves_nothing() {
    // `count` findings of one check on the board's own items.
    let old = |mut report: Value, count: usize| {
        let violations = report["violations"].as_array_mut().unwrap();
        let mut finding = violations[0].clone();
        assert!(!finding.to_string().contains("NET_D"), "{finding:#}");
        finding["type"] = json!("hole_to_hole");
        violations.extend(std::iter::repeat_n(finding, count));
        report
    };
    let stopped = "KiCad stopped recording hole_to_hole at its limit, so a finding may be missing";
    let unsure = "KiCad stopped recording hole_to_hole at its limit on the board as it is, so \
                  findings that do not name new copper could not be told from old ones";
    for (before, after, unproven) in [
        (198, 198, json!([])),
        (199, 199, json!([stopped])),
        // One the first report may only have had no room for.
        (199, 200, json!([stopped, unsure])),
    ] {
        let scene = Scene::new(&old(report(BEFORE), before), &old(connected(), after)).await;
        let (is_error, answer) = scene.import(&with(ROUTED)).await;
        assert!(!is_error, "{answer:#}");
        assert_eq!(answer["unproven"], unproven, "{answer:#}");
        assert_eq!(answer["success"], unproven == json!([]), "{answer:#}");
        assert_eq!(answer["drc"]["new_error_count"], 0, "{answer:#}");
    }

    // At the limit before and after, NET_C has a gap more than it was seen to
    // have, which may be an old one.
    let gaps = |mut report: Value, of_net_c: usize| {
        let missing = report["unconnected_items"].as_array_mut().unwrap();
        let gap = missing[0].clone();
        assert!(gap.to_string().contains("NET_C"), "{gap:#}");
        let mut other = gap.clone();
        for item in other["items"].as_array_mut().unwrap() {
            item["description"] = json!("Pad 1 [NET_A] of R1 on F.Cu");
        }
        *missing = vec![gap; of_net_c];
        missing.resize(499, other);
        report
    };
    let scene = Scene::new(&gaps(report(BEFORE), 498), &gaps(connected(), 499)).await;
    let (is_error, answer) = scene.import(&with(ROUTED)).await;
    assert!(!is_error, "{answer:#}");
    assert_eq!(answer["success"], false, "{answer:#}");
    assert_eq!(answer["nets"][0]["status"], "unknown", "{answer:#}");
    let unproven = answer["unproven"].to_string();
    for reason in [
        "the nets left open may not all be listed: KiCad stopped recording unconnected_items",
        "NET_C has 499 missing connections between items the board already had, instead of 498, \
         though the list of those is not whole",
    ] {
        assert!(unproven.contains(reason), "{reason}: {answer:#}");
    }
}

/// A new error, and a net the copper is not on that comes apart, refuse the
/// import; a finding the project excludes does not.
#[tokio::test]
async fn a_new_error_or_a_net_cut_apart_refuses_the_import() {
    let mut short = report(AFTER);
    let mut finding = short["violations"][4].clone();
    assert!(finding.to_string().contains(T1_ON_COPY), "{finding:#}");
    finding["type"] = json!("clearance");
    finding["severity"] = json!("error");
    short["violations"].as_array_mut().unwrap().push(finding);
    let scene = Scene::new(&report(BEFORE), &short).await;
    let answer = scene.assert_blocked(scene.import(&with(ROUTED)).await, "new DRC error clearance");
    assert_eq!(answer["drc"]["new_error_count"], 1, "{answer:#}");

    let last = short["violations"].as_array().unwrap().len() - 1;
    short["violations"][last]["excluded"] = json!(true);
    short["violations"][last]["comment"] = json!("accepted");
    let scene = Scene::new(&report(BEFORE), &short).await;
    let (is_error, answer) = scene.import(&with(ROUTED)).await;
    assert!(!is_error, "{answer:#}");

    let mut cut = report(AFTER);
    let again = cut["unconnected_items"][0].clone();
    cut["unconnected_items"].as_array_mut().unwrap().push(again);
    let scene = Scene::new(&report(BEFORE), &cut).await;
    scene.assert_blocked(
        scene.import(&with(ROUTED)).await,
        "NET_C has 3 missing connections between items the board already had, instead of 2",
    );

    // The net has new copper too, but the gap is not at it.
    let mut cut = report(AFTER);
    let connection = cut["unconnected_items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|connection| connection.to_string().contains("NET_D"))
        .unwrap();
    for item in connection["items"].as_array_mut().unwrap() {
        if item["uuid"] == T1_ON_COPY {
            item["uuid"] = json!("00000000-0000-4000-8000-000000000003");
            item["description"] = json!("Pad 1 [NET_D] of R3 on F.Cu");
        }
    }
    let scene = Scene::new(&report(BEFORE), &cut).await;
    scene.assert_blocked(
        scene.import(&with(ROUTED)).await,
        "NET_D has 1 missing connection between items the board already had, instead of 0",
    );
}

/// Applied by its revision alone, in one commit; the answer counts the items
/// the caller never listed.
#[tokio::test]
async fn an_import_is_applied_by_its_revision() {
    let scene = Scene::recorded().await;
    let (_, plan) = scene.import(&with(ROUTED)).await;
    let apply = json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] });
    let (is_error, answer) = scene.kicad.call(apply.clone()).await;
    assert!(!is_error, "{answer:#}");
    assert_eq!(answer["track_count"], 1, "{answer:#}");
    assert_eq!(answer["via_count"], 1, "{answer:#}");
    assert_eq!(answer["removed_count"], 0, "{answer:#}");
    for list in ["tracks", "arcs", "vias", "removed"] {
        assert!(answer.get(list).is_none(), "{answer:#}");
    }
    assert_eq!(scene.kicad.count("BeginCommit"), 1);
    assert_eq!(scene.kicad.on_board().len(), 2);
}

/// The plan holds for the board and the rules it was graded on, and for no
/// others, though nothing of the change touches the new copper.
#[tokio::test]
async fn a_changed_board_or_rule_makes_the_plan_stale() {
    let scene = Scene::recorded().await;
    let (_, plan) = scene.import(&with(ROUTED)).await;
    let apply = json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] });
    let far = "\t(gr_text \"x\" (at 1 1) (layer \"F.SilkS\"))\n";
    scene.kicad.board.lock().unwrap().text = Some(with(far));
    let (is_error, answer) = scene.kicad.call(apply.clone()).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "stale_target", "{answer:#}");

    // Net classes changed in KiCad are in no file and not in the board's text.
    scene.kicad.board.lock().unwrap().text = None;
    scene.kicad.board.lock().unwrap().clearance_mm = Some(0.1);
    let (is_error, answer) = scene.kicad.call(apply.clone()).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "stale_target", "{answer:#}");

    scene.kicad.board.lock().unwrap().clearance_mm = None;
    let mut looser = project();
    looser["board"]["design_settings"]["rule_severities"]["clearance"] = json!("ignore");
    // The custom rules can take their values from these.
    let mut variables = project();
    variables["text_variables"] = json!({ "CLR": "5mm" });
    for changed in [looser, variables] {
        scene.save_project(&changed);
        let (is_error, answer) = scene.kicad.call(apply.clone()).await;
        assert!(is_error, "{answer:#}");
        assert_eq!(kind(&answer), "stale_target", "{answer:#}");
    }
    scene.assert_only_read();

    scene.save_project(&project());
    let (is_error, answer) = scene.kicad.call(apply).await;
    assert!(!is_error, "{answer:#}");
}

/// The caller never saw the items, so a net that is gone is a changed board to
/// them and not a wrong argument.
#[tokio::test]
async fn a_net_renamed_since_makes_the_plan_stale() {
    let scene = Scene::recorded().await;
    let (is_error, plan) = scene.import(&with(&ROUTED.replace("NET_D", "NET_B"))).await;
    assert!(!is_error, "{plan:#}");
    scene.kicad.board.lock().unwrap().net_b_name = Some("NET_B2");
    let apply = json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] });
    let (is_error, answer) = scene.kicad.call(apply).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "stale_target", "{answer:#}");
}

/// Of two applies at once, the second sees the first one's copper.
#[tokio::test(flavor = "multi_thread")]
async fn one_plan_is_applied_once_by_two_calls_at_a_time() {
    let scene = Scene::recorded().await;
    let (_, plan) = scene.import(&with(ROUTED)).await;
    scene.kicad.board.lock().unwrap().text_after_commit = Some(with(ROUTED));
    let apply = json!({ "dry_run": false, "expected_plan_revision": plan["plan_revision"] });
    let (one, other) = tokio::join!(
        scene.kicad.call(apply.clone()),
        scene.kicad.call(apply.clone())
    );
    assert_ne!(one.0, other.0, "{one:?}\n{other:?}");
    let refused = if one.0 { one.1 } else { other.1 };
    assert_eq!(kind(&refused), "stale_target", "{refused:#}");
    assert_eq!(scene.kicad.count("EndCommit:commit"), 1);
}

/// The project is beside the link KiCad was given, not beside its target.
#[tokio::test]
async fn a_linked_board_is_checked_under_the_project_beside_the_link() {
    let scene = Scene::recorded().await;
    std::fs::remove_file(scene.kicad.board_path.with_extension("kicad_pro")).unwrap();
    let link = scene.dir.path().join("linked.kicad_pcb");
    std::os::unix::fs::symlink(&scene.kicad.board_path, &link).unwrap();
    let rules = link.with_extension("kicad_pro");
    std::fs::write(&rules, project().to_string()).unwrap();
    let (is_error, plan) = scene
        .import_with(&with(ROUTED), json!({ "board": link }))
        .await;
    assert!(!is_error, "{plan:#}");

    let apply = json!({
        "board": link, "dry_run": false, "expected_plan_revision": plan["plan_revision"]
    });
    let mut looser = project();
    looser["component_class_settings"] = json!({ "assignments": [1] });
    std::fs::write(&rules, looser.to_string()).unwrap();
    let (is_error, answer) = scene.kicad.call(apply.clone()).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "stale_target", "{answer:#}");
    std::fs::write(&rules, project().to_string()).unwrap();
    let (is_error, answer) = scene.kicad.call(apply).await;
    assert!(!is_error, "{answer:#}");
}

/// Rules that change while kicad-cli runs were not the ones it applied.
#[tokio::test]
async fn a_change_during_the_check_keeps_no_plan() {
    let scene = Scene::recorded().await;
    std::fs::write(
        scene.dir.path().join("during"),
        format!(
            "printf '(version 1)' > '{}'\n",
            scene.kicad.board_path.with_extension("kicad_dru").display()
        ),
    )
    .unwrap();
    let (is_error, answer) = scene.import(&with(ROUTED)).await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "stale_target", "{answer:#}");
    assert!(answer.get("plan_revision").is_none(), "{answer:#}");
}

/// Refused before kicad-cli runs.
#[tokio::test]
async fn a_file_that_is_not_the_board_plus_copper_is_refused() {
    let scene = Scene::recorded().await;
    let track = |start: &str, end: &str, net: &str| {
        format!(
            "\t(segment (start {start}) (end {end}) (width 0.25) (layer \"F.Cu\") (net \"{net}\"))\n"
        )
    };
    for (routed, reason) in [
        (with(""), "no track or via the board lacks"),
        (
            with(ROUTED).replacen("(segment", "(arc (mid 1 1)", 1),
            "not this board plus tracks and vias",
        ),
        (with(&track("130 90", "135 90", "NOPE")), "no net 'NOPE'"),
        // On R1 pad 1, which is NET_A's.
        (
            with(&track("109.175 95", "109.175 94", "NET_D")),
            "track (109.175, 94)-(109.175, 95) on F.Cu",
        ),
        // Clear of the board's copper, but not of each other.
        (
            with(
                &[
                    track("130 90", "135 90", "NET_D"),
                    track("132 88", "132 92", "NET_A"),
                ]
                .concat(),
            ),
            "track (132, 88)-(132, 92) on F.Cu (track on NET_A)",
        ),
    ] {
        scene.assert_blocked(scene.import(&routed).await, reason);
    }
    assert!(!scene.dir.path().join("before.kicad_pcb").exists());
}

/// The DRC applies the saved project, so there must be one it can read, and
/// KiCad must not hold other sizes than it has.
#[tokio::test]
async fn the_saved_project_must_be_the_one_kicad_holds() {
    let scene = Scene::recorded().await;
    scene.kicad.board.lock().unwrap().clearance_mm = Some(0.1);
    scene.assert_blocked(scene.import(&with(ROUTED)).await, "save the board in KiCad");
    let saved = scene.kicad.board_path.with_extension("kicad_pro");
    for damaged in ["{", "[]"] {
        std::fs::write(&saved, damaged).unwrap();
        scene.assert_blocked(
            scene.import(&with(ROUTED)).await,
            "is not a KiCad project file",
        );
    }
    std::fs::remove_file(saved).unwrap();
    scene.assert_blocked(scene.import(&with(ROUTED)).await, "no rules to check");
}

#[tokio::test]
async fn a_routed_path_that_is_no_other_board_is_refused() {
    let scene = Scene::recorded().await;
    let board = scene.kicad.board_path.clone();
    for (path, expected) in [
        (board.clone(), "invalid_argument"),
        (board.with_extension("ses"), "invalid_argument"),
        (board.with_file_name("none.kicad_pcb"), "file_not_found"),
    ] {
        let (is_error, answer) = scene
            .kicad
            .call_tool(TOOL, json!({ "routed_board_path": path }))
            .await;
        assert!(is_error, "{answer:#}");
        assert_eq!(kind(&answer), expected, "{answer:#}");
    }
    let (is_error, answer) = scene.import("(kicad_sch (version 1))").await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "malformed_file", "{answer:#}");

    let routed = scene.dir.path().join("bytes.kicad_pcb");
    std::fs::write(&routed, b"(kicad_pcb \xff)").unwrap();
    let (is_error, answer) = scene
        .kicad
        .call_tool(TOOL, json!({ "routed_board_path": routed }))
        .await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "malformed_file", "{answer:#}");
    assert!(answer.to_string().contains("not UTF-8 text"), "{answer:#}");

    let (is_error, answer) = scene
        .import_with(
            &with(ROUTED),
            json!({ "board": board.with_extension("kicad_sch") }),
        )
        .await;
    assert!(is_error, "{answer:#}");
    assert_eq!(kind(&answer), "invalid_argument", "{answer:#}");
    assert_eq!(answer["error"]["field"], "board", "{answer:#}");
    scene.assert_only_read();
}
