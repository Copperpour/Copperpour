use super::*;

// ─── #723: pad and footprint solder margins ─────────────────────────────

/// KiCad 10.0.8's reports of #667's footprints placed from their library
/// (`solder_margins_ipc.README.md`): U1 to U4 on the front in
/// `SOLDER_MARGIN_FOOTPRINTS`' order, U5 to U8 the same on the back at
/// 90°, and U9 and U10 with overrides set on the board.
const SOLDER_MARGIN_CAPTURES: [(&str, &[u8]); 10] = [
    (
        "U1",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u1.ipc.bin"),
    ),
    (
        "U2",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u2.ipc.bin"),
    ),
    (
        "U3",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u3.ipc.bin"),
    ),
    (
        "U4",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u4.ipc.bin"),
    ),
    (
        "U5",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u5.ipc.bin"),
    ),
    (
        "U6",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u6.ipc.bin"),
    ),
    (
        "U7",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u7.ipc.bin"),
    ),
    (
        "U8",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u8.ipc.bin"),
    ),
    (
        "U9",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u9.ipc.bin"),
    ),
    (
        "U10",
        include_bytes!("../../../../../copperpour-core/tests/fixtures/solder_margins_u10.ipc.bin"),
    ),
];

/// #667's footprint with no margins of its own or on any pad, and the
/// library changes KiCad wrote from #667's (`solder_margins_kicad10.README.md`):
/// pad 9's mask margin, the footprint's own mask margin, and a clearance
/// or zone connection of the footprint's own.
const SOLDER_MARGINS_NONE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/solder_margins_none_kicad10.kicad_mod"
);

const SOLDER_MARGINS_EP_CHANGED: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/solder_margins_ep_changed_kicad10.kicad_mod"
);

const SOLDER_MARGINS_FOOTPRINT_CHANGED: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/solder_margins_footprint_changed_kicad10.kicad_mod"
);

const SOLDER_MARGINS_CLEARANCE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/solder_margins_clearance_kicad10.kicad_mod"
);

const SOLDER_MARGINS_ZONE_CONNECT: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/solder_margins_zone_connect_kicad10.kicad_mod"
);

fn solder_margin_capture(reference: &str) -> kiapi::board::types::FootprintInstance {
    let (_, bytes) = SOLDER_MARGIN_CAPTURES
        .iter()
        .find(|(capture, _)| *capture == reference)
        .unwrap();
    kiapi::board::types::FootprintInstance::decode(*bytes).unwrap()
}

/// `reference`'s capture refreshed with `resets` from `source` as its
/// library entry, and what that changes.
fn solder_margin_refresh(
    reference: &str,
    source: &str,
    resets: Resets,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    let current = solder_margin_capture(reference);
    let id = current.definition.as_ref().unwrap().id.clone().unwrap();
    let (current, updated) = refresh_with(
        current,
        &[(&id.library_nickname, &id.entry_name, source)],
        resets,
    );
    let changed = changed_domains(&current, &updated).unwrap();
    (current, updated, changed)
}

/// KiCad reports a placed footprint's own margins on its overrides and
/// each pad's on both outer layers, the values `SOLDER_MARGIN_FOOTPRINTS`
/// lists and placement's tests build; a pad without margins reports no
/// outer layer, and a footprint no clearance and an inherited zone
/// connection.
#[test]
fn kicad_reports_each_placed_footprints_margins_as_its_library_sets_them() {
    for (index, (name, _, own, pad_9)) in SOLDER_MARGIN_FOOTPRINTS.into_iter().enumerate() {
        for reference in [format!("U{}", index + 1), format!("U{}", index + 5)] {
            let capture = solder_margin_capture(&reference);
            let definition = capture.definition.as_ref().unwrap();
            assert_eq!(definition.id.as_ref().unwrap().entry_name, name);
            assert_eq!(
                placed_margins(&capture),
                expected_margins(own, pad_9),
                "{reference} {name}"
            );
            for item in &definition.items {
                if !item.type_url.ends_with("kiapi.board.types.Pad") {
                    continue;
                }
                let pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
                let stack = pad.pad_stack.unwrap();
                if pad.number != "9" || pad_9 == NO_MARGINS {
                    assert_eq!(stack.front_outer_layers, None, "{reference}");
                    assert_eq!(stack.back_outer_layers, None, "{reference}");
                }
            }
            let overrides = capture.overrides.unwrap();
            assert_eq!(overrides.copper_clearance, None, "{reference}");
            assert_eq!(
                overrides.zone_connection,
                kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32,
                "{reference}"
            );
        }
    }
}

/// A dry run of the `references` captures against #667's library, with
/// `arguments` beside the board.
async fn solder_margin_served_dry_run(
    references: &[&str],
    arguments: serde_json::Value,
) -> serde_json::Value {
    // The mock answers a 2-layer stack, as KiCad did for this board. Its
    // answer listed the #283 board's layers.
    let enabled_layers = kiapi::board::commands::BoardEnabledLayersResponse::decode(
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/issue_283_enabled_layers.ipc.bin"
        )
        .as_slice(),
    )
    .unwrap();
    assert_eq!(enabled_layers.copper_layer_count, 2);
    let (_temp, board) = libraries_project(
        &SOLDER_MARGIN_FOOTPRINTS.map(|(name, source, ..)| ("Margins", name, source)),
    );
    let footprints = SOLDER_MARGIN_CAPTURES
        .iter()
        .filter(|(reference, _)| references.contains(reference))
        .map(|(_, bytes)| prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
            value: bytes.to_vec(),
        })
        .collect();
    let mock = spawn_planner_mock_on(&board, footprints, false, true, (10, 0, 8));
    let handler = served(mock.kicad.address()).await;
    let mut arguments = arguments;
    arguments["board"] = serde_json::json!(board);
    let body = result_json(&served_call(&handler, arguments).await);
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 0);
    assert!(capture.update_batches.is_empty());
    body
}

/// Through the served dispatch, the eight footprints KiCad placed from
/// their library plan nothing, with or without `reset_clearance_overrides`.
#[tokio::test]
async fn served_dry_run_of_footprints_placed_with_solder_margins_is_noop() {
    let placed = ["U1", "U2", "U3", "U4", "U5", "U6", "U7", "U8"];
    for arguments in [
        serde_json::json!({}),
        serde_json::json!({ "reset_clearance_overrides": true }),
    ] {
        let body = solder_margin_served_dry_run(&placed, arguments.clone()).await;
        assert_eq!(body["status"], "noop", "{arguments}: {body}");
        assert_eq!(
            body["coverage"]["unchanged"]["planned"], 8,
            "{arguments}: {body}"
        );
    }
}

/// Inline because KiCad writes no such clause: a pad's or the
/// footprint's margin that is not one number refuses the library
/// footprint, which the plan reports as `unsupported_library_footprint`
/// and Update PCB as a replacement it cannot build.
#[test]
fn a_malformed_solder_margin_refuses_the_library_footprint() {
    for (owner, reference, (entry, source, ..), clause) in [
        (
            "pad",
            "U1",
            SOLDER_MARGIN_FOOTPRINTS[0],
            "(solder_mask_margin -0.05)",
        ),
        (
            "footprint",
            "U3",
            SOLDER_MARGIN_FOOTPRINTS[2],
            "(solder_mask_margin 0.05)",
        ),
    ] {
        assert_eq!(source.matches(clause).count(), 1, "{owner}");
        let malformed = source.replace(clause, "(solder_mask_margin x)");
        let message = format!("{owner} clause 'solder_mask_margin' has an invalid value 'x'");
        let (_temp, board) = libraries_project(&[("Margins", entry, &malformed)]);
        let (_, bytes) = SOLDER_MARGIN_CAPTURES
            .iter()
            .find(|(capture, _)| *capture == reference)
            .unwrap();
        let plan = plan_updates(
            &board,
            &[prost_types::Any {
                type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
                value: bytes.to_vec(),
            }],
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad_10_0_8(),
        );
        assert_eq!(plan.status, PlanStatus::Noop, "{owner}");
        assert_eq!(plan.skipped_footprints.len(), 1, "{owner}");
        assert_eq!(
            plan.skipped_footprints[0].code, "unsupported_library_footprint",
            "{owner}"
        );
        assert!(
            plan.skipped_footprints[0].message.contains(&message),
            "{owner}: {}",
            plan.skipped_footprints[0].message
        );
        let replacement =
            ReplacementFootprint::parse(&format!("Margins:{entry}"), &malformed).unwrap_err();
        assert!(
            format!("{replacement:#}").contains(&message),
            "{replacement:#}"
        );
    }
}

/// #85: a library footprint's own copper clearance is refreshed, not
/// refused. The footprint keeps its own unless `reset_clearance_overrides`
/// is set; then it takes the library's 0.2 mm clearance and plans
/// `clearance_overrides`.
#[test]
fn a_library_footprints_own_clearance_is_kept_or_reset() {
    for reference in ["U1", "U10"] {
        let (current, kept, domains) =
            solder_margin_refresh(reference, SOLDER_MARGINS_CLEARANCE, Resets::default());
        assert!(
            !domains.contains(&ChangedDomain::ClearanceOverrides),
            "{reference}"
        );
        assert_eq!(kept.overrides, current.overrides, "{reference}");

        let (_, reset, domains) =
            solder_margin_refresh(reference, SOLDER_MARGINS_CLEARANCE, CLEARANCE);
        assert!(
            domains.contains(&ChangedDomain::ClearanceOverrides),
            "{reference}"
        );
        assert_eq!(
            reset
                .overrides
                .unwrap()
                .copper_clearance
                .map(|distance| distance.value_nm),
            Some(200_000),
            "{reference}"
        );
    }
}

/// #1200: a library footprint's own zone connection is refreshed, not
/// refused. The footprint keeps its own (U1's inherited, U10's none set on
/// the board) unless `reset_clearance_overrides` is set; then it takes the
/// library's full connection and plans `clearance_overrides`, as KiCad's
/// `ExchangeFootprint` does.
#[test]
fn a_library_footprints_own_zone_connection_is_kept_or_reset() {
    use kiapi::board::types::ZoneConnectionStyle;
    for (reference, own) in [
        ("U1", ZoneConnectionStyle::ZcsInherited),
        ("U10", ZoneConnectionStyle::ZcsNone),
    ] {
        let (current, kept, domains) =
            solder_margin_refresh(reference, SOLDER_MARGINS_ZONE_CONNECT, Resets::default());
        assert!(
            !domains.contains(&ChangedDomain::ClearanceOverrides),
            "{reference}"
        );
        assert_eq!(kept.overrides, current.overrides, "{reference}");
        assert_eq!(
            current.overrides.unwrap_or_default().zone_connection,
            own as i32,
            "{reference}"
        );

        let (_, reset, domains) =
            solder_margin_refresh(reference, SOLDER_MARGINS_ZONE_CONNECT, CLEARANCE);
        assert!(
            domains.contains(&ChangedDomain::ClearanceOverrides),
            "{reference}"
        );
        assert_eq!(
            reset.overrides.unwrap().zone_connection,
            ZoneConnectionStyle::ZcsFull as i32,
            "{reference}"
        );
    }
}

/// A pad takes its library pad's margins whatever the reset: a changed
/// or removed one plans `pads`, on either side.
#[test]
fn a_changed_pad_margin_plans_pads_carrying_the_librarys() {
    for reference in ["U1", "U5"] {
        for resets in [Resets::default(), CLEARANCE] {
            let (current, updated, domains) =
                solder_margin_refresh(reference, SOLDER_MARGINS_EP_CHANGED, resets);
            assert_eq!(
                domains,
                BTreeSet::from([ChangedDomain::Pads]),
                "{reference}"
            );
            assert_eq!(
                placed_margins(&updated),
                expected_margins(NO_MARGINS, (Some(30_000), Some(-100_000), Some(-0.2))),
                "{reference}"
            );
            assert_eq!(updated.overrides, current.overrides, "{reference}");

            let (_, updated, domains) =
                solder_margin_refresh(reference, SOLDER_MARGINS_NONE, resets);
            assert_eq!(
                domains,
                BTreeSet::from([ChangedDomain::Pads]),
                "{reference}"
            );
            assert_eq!(
                placed_margins(&updated),
                expected_margins(NO_MARGINS, NO_MARGINS),
                "{reference}"
            );
        }
    }
}

/// A footprint keeps its own margins unless `reset_clearance_overrides`
/// is set; then a changed or removed library margin plans
/// `clearance_overrides` and the footprint takes the library's.
#[test]
fn a_changed_footprint_margin_plans_clearance_overrides_only_when_reset() {
    for reference in ["U3", "U7"] {
        for (source, margins) in [
            (
                SOLDER_MARGINS_FOOTPRINT_CHANGED,
                (Some(-20_000), Some(-30_000), Some(-0.1)),
            ),
            (SOLDER_MARGINS_NONE, NO_MARGINS),
        ] {
            let (current, kept, domains) =
                solder_margin_refresh(reference, source, Resets::default());
            assert_eq!(domains, BTreeSet::new(), "{reference}");
            assert_eq!(kept.overrides, current.overrides, "{reference}");

            let (_, reset, domains) = solder_margin_refresh(reference, source, CLEARANCE);
            assert_eq!(
                domains,
                BTreeSet::from([ChangedDomain::ClearanceOverrides]),
                "{reference}"
            );
            assert_eq!(placed_margins(&reset).0, margins, "{reference}");
        }
    }
}

/// U9 and U10 carry a clearance, a zone connection, margins and the
/// bridge setting set on the board, and U10 a pad margin. Without a reset
/// the footprint keeps them and only the pad takes its library's; with
/// `reset_clearance_overrides` they become the library's: its margins, no
/// clearance, an inherited zone connection, no bridges.
#[test]
fn overrides_set_on_the_board_stay_unless_reset() {
    use kiapi::board::types::ZoneConnectionStyle;
    let ep = SOLDER_MARGIN_FOOTPRINTS[0];
    let footprint = SOLDER_MARGIN_FOOTPRINTS[2];

    let (current, kept, domains) = solder_margin_refresh("U9", footprint.1, Resets::default());
    let overrides = current.overrides.unwrap();
    assert_eq!(overrides.copper_clearance.unwrap().value_nm, 200_000);
    assert_eq!(
        overrides.zone_connection,
        ZoneConnectionStyle::ZcsFull as i32
    );
    assert_eq!(
        placed_margins(&current),
        expected_margins((Some(70_000), Some(-30_000), Some(-0.3)), NO_MARGINS)
    );
    assert!(current.attributes.unwrap().allow_soldermask_bridges);
    assert_eq!(domains, BTreeSet::new());
    assert_eq!(kept.overrides, current.overrides);
    assert!(kept.attributes.unwrap().allow_soldermask_bridges);

    let (current, kept, domains) = solder_margin_refresh("U10", ep.1, Resets::default());
    assert_eq!(
        placed_margins(&current).1,
        [("9".to_string(), (Some(-20_000), Some(-100_000), Some(-0.2)))]
    );
    let overrides = current.overrides.unwrap();
    assert_eq!(overrides.copper_clearance.unwrap().value_nm, 150_000);
    assert_eq!(
        overrides.zone_connection,
        ZoneConnectionStyle::ZcsNone as i32
    );
    assert_eq!(domains, BTreeSet::from([ChangedDomain::Pads]));
    assert_eq!(placed_margins(&kept), expected_margins(ep.2, ep.3));
    assert_eq!(kept.overrides, current.overrides);

    for (reference, library, domains) in [
        (
            "U9",
            footprint,
            BTreeSet::from([ChangedDomain::Attributes, ChangedDomain::ClearanceOverrides]),
        ),
        (
            "U10",
            ep,
            BTreeSet::from([ChangedDomain::Pads, ChangedDomain::ClearanceOverrides]),
        ),
    ] {
        let (current, reset, changed) = solder_margin_refresh(reference, library.1, CLEARANCE);
        assert_eq!(changed, domains, "{reference}");
        assert_eq!(
            placed_margins(&reset),
            expected_margins(library.2, library.3),
            "{reference}"
        );
        let overrides = reset.overrides.as_ref().unwrap();
        assert_eq!(overrides.copper_clearance, None, "{reference}");
        assert_eq!(
            overrides.zone_connection,
            ZoneConnectionStyle::ZcsInherited as i32,
            "{reference}"
        );
        assert!(
            !reset.attributes.as_ref().unwrap().allow_soldermask_bridges,
            "{reference}"
        );
        assert!(
            !PreservedState::derive(&current, &reset, &BTreeMap::new()).instance_overrides,
            "{reference}"
        );
    }
}

/// Through the served dispatch: without the argument U9 is unchanged and
/// U10 plans `pads`; with it both plan `clearance_overrides` too.
#[tokio::test]
async fn served_dry_run_resets_board_overrides_only_when_asked() {
    for (arguments, u9, u10) in [
        (serde_json::json!({}), None, serde_json::json!(["pads"])),
        (
            serde_json::json!({ "reset_clearance_overrides": false }),
            None,
            serde_json::json!(["pads"]),
        ),
        (
            serde_json::json!({ "reset_clearance_overrides": true }),
            Some(serde_json::json!(["attributes", "clearance_overrides"])),
            serde_json::json!(["pads", "clearance_overrides"]),
        ),
    ] {
        let body = solder_margin_served_dry_run(&["U9", "U10"], arguments.clone()).await;
        assert_eq!(body["status"], "ready", "{arguments}: {body}");
        let domains = |reference: &str| {
            body["changes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|change| change["reference"] == reference)
                .map(|change| change["changed_domains"].clone())
        };
        assert_eq!(domains("U9"), u9, "{arguments}: {body}");
        assert_eq!(domains("U10"), Some(u10), "{arguments}: {body}");
    }
}

/// KiCad reads no overrides, an unknown zone connection and mask or
/// paste settings without a margin as inherited (`FOOTPRINT::Deserialize`),
/// so they compare equal; a margin of 0 is an override.
#[test]
fn overrides_compare_as_kicad_reads_them() {
    use kiapi::board::types::{
        FootprintDesignRuleOverrides, SolderMaskOverrides, SolderPasteOverrides,
        ZoneConnectionStyle,
    };
    let inherited = FootprintDesignRuleOverrides {
        zone_connection: ZoneConnectionStyle::ZcsInherited as i32,
        ..Default::default()
    };
    for same in [
        None,
        Some(FootprintDesignRuleOverrides::default()),
        Some(FootprintDesignRuleOverrides {
            solder_mask: Some(SolderMaskOverrides {
                solder_mask_margin: None,
                expose_copper: true,
            }),
            solder_paste: Some(SolderPasteOverrides::default()),
            ..inherited
        }),
    ] {
        assert_eq!(
            normalized_overrides(same.as_ref()),
            normalized_overrides(Some(&inherited)),
            "{same:?}"
        );
    }
    let zero = FootprintDesignRuleOverrides {
        solder_mask: Some(SolderMaskOverrides {
            solder_mask_margin: Some(builders::distance(0.0)),
            ..Default::default()
        }),
        ..inherited
    };
    assert_ne!(
        normalized_overrides(Some(&zero)),
        normalized_overrides(Some(&inherited))
    );
}
