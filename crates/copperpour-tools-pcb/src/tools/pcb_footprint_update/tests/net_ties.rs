use super::*;

// ─── #85: net-tie pad groups ────────────────────────────────────────────

/// KiCad 10.0.8's stock three-pad net tie (`net_tie_kicad10.README.md`).
const NET_TIE_3_THT: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/net_tie_3_tht_pad0.3mm_kicad10.kicad_mod"
);

const NET_TIE_3_THT_ID: &str = "NetTie:NetTie-3_THT_Pad0.3mm";

/// `NET_TIE_3_THT`'s group, as KiCad writes it.
const NET_TIE_3_CLAUSE: &str = "(net_tie_pad_groups \"1, 2, 3\")";

/// `NET_TIE_3_THT` with `clause` for its group.
fn net_tie_3_with(clause: &str) -> String {
    assert!(
        NET_TIE_3_THT.contains(NET_TIE_3_CLAUSE),
        "the edit must land"
    );
    NET_TIE_3_THT.replace(NET_TIE_3_CLAUSE, clause)
}

/// Each net-tie group `instance` holds, as pad numbers.
fn tie_groups(instance: &kiapi::board::types::FootprintInstance) -> Vec<Vec<String>> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .net_ties
        .iter()
        .map(|group| group.pad_number.clone())
        .collect()
}

/// `current_instance` on `layer` as NT1, linked to the stock net tie but
/// with none of its content or groups yet.
fn net_tie_current(
    layer: kiapi::board::types::BoardLayer,
) -> kiapi::board::types::FootprintInstance {
    let mut current = current_instance(layer);
    current.reference_field = Some(field("Reference", "NT1", 101.0, 48.0, true));
    let definition = current.definition.as_mut().unwrap();
    definition.reference_field = current.reference_field.clone();
    definition.id = Some(kiapi::common::types::LibraryIdentifier {
        library_nickname: "NetTie".to_string(),
        entry_name: "NetTie-3_THT_Pad0.3mm".to_string(),
    });
    current
}

/// `current` refreshed from `source` as the stock net tie: the update and
/// the domains the plan reports.
fn net_tie_refresh(
    current: &kiapi::board::types::FootprintInstance,
    source: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    let library = parse_library_footprint(NET_TIE_3_THT_ID, source).unwrap();
    let prepared = build_updated_instance(
        current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (updated, prepared.changed_domains)
}

/// NT1 on `layer` once a refresh from the stock net tie is applied.
fn placed_net_tie(
    layer: kiapi::board::types::BoardLayer,
) -> kiapi::board::types::FootprintInstance {
    net_tie_refresh(&net_tie_current(layer), NET_TIE_3_THT).0
}

/// The refresh reads the library's group and gives it to the placed
/// footprint on either side; a footprint without it plans `net_ties`.
#[test]
fn a_refresh_takes_the_librarys_net_ties_on_either_side() {
    use kiapi::board::types::BoardLayer;
    let library = parse_library_footprint(NET_TIE_3_THT_ID, NET_TIE_3_THT).unwrap();
    assert_eq!(library.net_ties.len(), 1);
    assert_eq!(library.net_ties[0].pad_number, ["1", "2", "3"]);
    for layer in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        let current = net_tie_current(layer);
        assert!(tie_groups(&current).is_empty());
        let (updated, changed) = net_tie_refresh(&current, NET_TIE_3_THT);
        assert!(
            changed.contains(&ChangedDomain::NetTies),
            "{layer:?}: {changed:?}"
        );
        assert_eq!(tie_groups(&updated), [vec!["1", "2", "3"]], "{layer:?}");
    }
}

/// A refresh straight after one from the same library changes nothing, on
/// either side: the groups compare as they were sent.
#[test]
fn a_net_tie_refreshed_from_an_unchanged_library_plans_no_change() {
    use kiapi::board::types::BoardLayer;
    for layer in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        let placed = placed_net_tie(layer);
        let (_, changed) = net_tie_refresh(&placed, NET_TIE_3_THT);
        assert!(changed.is_empty(), "{layer:?}: {changed:?}");
    }
}

/// A library whose group loses a pad, is reordered, is split or is gone
/// plans `net_ties` alone, and the update carries the library's groups.
/// Order counts: KiCad's library check compares each group's text.
#[test]
fn a_changed_net_tie_group_plans_net_ties_alone() {
    let placed = placed_net_tie(kiapi::board::types::BoardLayer::BlFCu);
    for (clause, expected) in [
        ("(net_tie_pad_groups \"1, 2\")", vec![vec!["1", "2"]]),
        (
            "(net_tie_pad_groups \"3, 2, 1\")",
            vec![vec!["3", "2", "1"]],
        ),
        (
            "(net_tie_pad_groups \"1, 2\" \"3\")",
            vec![vec!["1", "2"], vec!["3"]],
        ),
        ("", vec![]),
    ] {
        let (updated, changed) = net_tie_refresh(&placed, &net_tie_3_with(clause));
        assert_eq!(
            changed,
            BTreeSet::from([ChangedDomain::NetTies]),
            "{clause}"
        );
        assert_eq!(tie_groups(&updated), expected, "{clause}");
    }
}

/// KiCad 10.0.8's report of the stock Antenova antenna it placed
/// (`issue_300_ipc.README.md`) holds the group a refresh from its library
/// sends, so the groups plan no change. Its keepout zone, which the
/// refresh still refuses, is left out of the library here.
#[test]
fn kicad_reports_a_placed_net_tie_as_the_refresh_builds_it() {
    let source = include_str!(
        "../../../../../copperpour-core/tests/fixtures/issue_300_antenova_sr4g013_kicad10.kicad_mod"
    );
    let start = source.find("\t(zone\n").unwrap();
    let end = start + source[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
    let without_zone = format!("{}{}", &source[..start], &source[end..]);
    assert!(!without_zone.contains("\t(zone\n"));
    let (current, updated, changed) = issue_300_refresh_of(issue_300_capture("U8"), &without_zone);
    assert_eq!(tie_groups(&current), [vec!["1", "2"]]);
    assert_eq!(tie_groups(&updated), tie_groups(&current));
    assert!(!changed.contains(&ChangedDomain::NetTies), "{changed:?}");
}

/// KiCad 10.0.0 would keep each group as one pad, so the plan refuses a
/// library footprint with net ties there before preparing anything, and
/// lets it through from 10.0.1. A footprint without them is not held to
/// it.
#[test]
fn kicad_10_0_0_refuses_a_net_tie_refresh() {
    let plan = plan_on(&kicad(10, 0, 0), NET_TIE_3_THT_ID, NET_TIE_3_THT);
    assert_eq!(plan.status, PlanStatus::Noop);
    assert!(plan.prepared_items.is_empty());
    assert_eq!(
        plan.skipped_footprints.len(),
        1,
        "{:?}",
        plan.skipped_footprints
    );
    let diagnostic = &plan.skipped_footprints[0];
    assert_eq!(diagnostic.code, "unsupported_library_footprint");
    assert_eq!(diagnostic.reference.as_deref(), Some("U1"));
    assert_eq!(
        diagnostic.message,
        "footprint 'NetTie:NetTie-3_THT_Pad0.3mm' has net-tie pad groups, which KiCad's \
             API carries only from KiCad 10.0.1; this KiCad is 10.0.0"
    );
    for version in [kicad(10, 0, 1), kicad(10, 0, 6), kicad(10, 0, 8)] {
        let plan = plan_on(&version, NET_TIE_3_THT_ID, NET_TIE_3_THT);
        assert!(
            plan.diagnostics.is_empty(),
            "{}: {:?}",
            version.full_version,
            plan.diagnostics
        );
        assert_eq!(plan.status, PlanStatus::Ready, "{}", version.full_version);
        assert!(
            plan.changes[0]
                .changed_domains
                .contains(&ChangedDomain::NetTies)
        );
    }
    let plan = plan_on(&kicad(10, 0, 0), "Test:Socket", KICAD_LIBRARY_FOOTPRINT);
    assert!(
        plan.diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("10.0.1")),
        "{:?}",
        plan.diagnostics
    );
}

/// A group the refresh could not send as the library writes it refuses
/// the footprint before anything is prepared, naming why; Update PCB's
/// replacement reads it the same way.
#[test]
fn a_malformed_net_tie_group_refuses_the_refresh() {
    let plan = plan_on(
        &kicad_10_0_8(),
        NET_TIE_3_THT_ID,
        &net_tie_3_with("(net_tie_pad_groups \"1, 4\")"),
    );
    assert_eq!(plan.status, PlanStatus::Noop);
    assert!(plan.prepared_items.is_empty());
    assert_eq!(
        plan.skipped_footprints.len(),
        1,
        "{:?}",
        plan.skipped_footprints
    );
    assert_eq!(
        plan.skipped_footprints[0].code,
        "unsupported_library_footprint"
    );
    assert!(
        plan.skipped_footprints[0].message.contains("names pad '4'"),
        "{}",
        plan.skipped_footprints[0].message
    );
    assert!(
        ReplacementFootprint::parse(
            NET_TIE_3_THT_ID,
            &net_tie_3_with("(net_tie_pad_groups \"1,2\")")
        )
        .is_err()
    );
}

/// A board holding NT1 placed from the stock net tie, beside a library
/// holding `library` as that footprint, served by a KiCad of `version`
/// that keeps what it is sent when `keeps_updates`.
fn net_tie_mock(
    library: &str,
    version: (u32, u32, u32),
    keeps_updates: bool,
) -> (tempfile::TempDir, std::path::PathBuf, PlannerMock) {
    let (temp, board) = library_project("NetTie", "NetTie-3_THT_Pad0.3mm", library);
    let placed = builders::pack_any(
        &placed_net_tie(kiapi::board::types::BoardLayer::BlFCu),
        "kiapi.board.types.FootprintInstance",
    );
    let mock = spawn_planner_mock_on(&board, vec![placed], false, keeps_updates, version);
    (temp, board, mock)
}

#[tokio::test]
async fn served_dry_run_of_a_placed_net_tie_is_noop_and_kicad_10_0_0_skips_it() {
    for (version, skipped) in [((10, 0, 8), false), ((10, 0, 1), false), ((10, 0, 0), true)] {
        let (_temp, board, mock) = net_tie_mock(NET_TIE_3_THT, version, true);
        let handler = served(mock.kicad.address()).await;
        let body = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
        assert_eq!(body["status"], "noop", "{version:?}: {body}");
        if !skipped {
            assert_eq!(body["coverage"]["unchanged"]["planned"], 1, "{body}");
        } else {
            assert_eq!(
                body["coverage"]["skipped_footprint"]["planned"], 1,
                "{body}"
            );
            let message = body["skipped_footprints"][0]["message"].as_str().unwrap();
            assert!(
                message.contains("carries only from KiCad 10.0.1; this KiCad is 10.0.0"),
                "{message}"
            );
        }
        let capture = mock.capture.lock().unwrap();
        assert_eq!(capture.begin_count, 0);
        assert!(capture.update_batches.is_empty());
    }
}

/// A changed group plans `net_ties`, and its apply reads the board back:
/// a KiCad that keeps the groups reports applied, and one that drops them
/// leaves the outcome uncertain rather than reporting a refresh it did
/// not make.
#[tokio::test]
async fn a_served_net_tie_change_is_applied_and_read_back() {
    let changed = net_tie_3_with("(net_tie_pad_groups \"1, 2\")");
    for keeps_updates in [true, false] {
        let (_temp, board, mock) = net_tie_mock(&changed, (10, 0, 8), keeps_updates);
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
        assert_eq!(plan["status"], "ready", "{plan}");
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            serde_json::json!(["net_ties"]),
            "{plan}"
        );
        let applied = served_call(
            &handler,
            serde_json::json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
            }),
        )
        .await;
        let body = result_json(&applied);
        if keeps_updates {
            assert!(!applied.is_error, "{body}");
            assert_eq!(body["status"], "applied", "{body}");
        } else {
            assert!(applied.is_error, "{body}");
            assert_eq!(
                body["error"]["kind"], "mutation_outcome_uncertain",
                "{body}"
            );
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("does not hold the library's net-tie pad groups on NT1"),
                "{body}"
            );
        }
        assert_eq!(mock.capture.lock().unwrap().update_batches, vec![1]);
    }
}
