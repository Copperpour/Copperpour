//! Issue #413: a `copper_edge_clearance` item reads the same whether the
//! offending `Edge.Cuts` geometry is the board outline or a cutout a
//! footprint carries in its own artwork, and the two need opposite repairs.
//!
//! Footprint ownership is not a false positive. J1's circles below are real
//! cutouts in real copper; naming their owner says *edit the footprint*
//! rather than *move the part*, nothing more.
//!
//! The fixture pair's provenance — which bytes KiCad wrote and which were
//! added by hand — is in `tests/fixtures/drc_ownership_j1.README.md`.

use super::*;

const BOARD: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/drc_ownership_j1.kicad_pcb");
const REPORT: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/drc_ownership_j1.drc.json");

/// UUIDs KiCad itself wrote, quoted from the fixture.
const J1_FOOTPRINT: &str = "b432574a-bdcd-4387-8d5e-65f34938c3a0";
const J1_PEG_CIRCLE: &str = "7b970478-1e4a-48b6-b01a-35348027ca5e";
const J1_PAD_1: &str = "5bc25fc3-1886-4e08-a602-7e08cc66255e";
/// UUIDs of the hand-added board-level items (see the fixture README).
const BOARD_OUTLINE: &str = "e0000000-0000-4000-8000-000000000004";
const BOARD_SILK: &str = "50000000-0000-4000-8000-000000000001";
const UNKNOWN: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";

fn enriched() -> DrcReport {
    let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
    let mut report = parse_drc_report(&raw).unwrap();
    enrich_drc_items(&mut report, BOARD);
    report
}

fn by_uuid<'a>(report: &'a DrcReport, uuid: &str) -> &'a ReportItem {
    report
        .all()
        .flat_map(|violation| violation.items.iter())
        .find(|item| item.uuid.as_deref() == Some(uuid))
        .unwrap_or_else(|| panic!("no report item carries uuid {uuid}"))
}

fn footprint_j1() -> ItemOwner {
    ItemOwner::Footprint {
        reference: Some("J1".to_string()),
        uuid: Some(J1_FOOTPRINT.to_string()),
    }
}

/// The reported case. `"Circle of J1 on Edge.Cuts"` is prose; the structured
/// answer has to come from the board, and it has to say J1.
#[test]
fn a_footprint_owned_edge_cuts_circle_names_its_footprint() {
    let report = enriched();
    let circle = by_uuid(&report, J1_PEG_CIRCLE);

    assert_eq!(circle.description, "Circle of J1 on Edge.Cuts");
    assert_eq!(circle.ownership_status, Some(OwnershipStatus::Resolved));
    assert_eq!(circle.item_kind.as_deref(), Some("fp_circle"));
    assert_eq!(circle.layer.as_deref(), Some("Edge.Cuts"));
    assert_eq!(circle.owner, Some(Some(footprint_j1())));
}

/// The other half of the violation. Pad and cutout belonging to the same
/// footprint is exactly what makes "move J1" the wrong advice: they move
/// together, so their mutual clearance cannot change.
#[test]
fn a_pad_names_the_footprint_that_carries_it() {
    let report = enriched();
    let pad = by_uuid(&report, J1_PAD_1);

    assert_eq!(pad.description, "Pad 1 [GND] of J1 on F.Cu");
    assert_eq!(pad.ownership_status, Some(OwnershipStatus::Resolved));
    assert_eq!(pad.item_kind.as_deref(), Some("pad"));
    assert_eq!(pad.owner, Some(Some(footprint_j1())));

    let circle = by_uuid(&report, J1_PEG_CIRCLE);
    assert_eq!(
        pad.owner, circle.owner,
        "same footprint owns both items of this violation"
    );
}

/// The board's real outline sits beside J1's cutouts on the same layer,
/// with the same node shape. Only ownership separates them.
#[test]
fn the_boards_own_outline_is_board_owned() {
    let report = enriched();
    let outline = by_uuid(&report, BOARD_OUTLINE);

    assert_eq!(outline.ownership_status, Some(OwnershipStatus::Resolved));
    assert_eq!(outline.item_kind.as_deref(), Some("gr_line"));
    assert_eq!(outline.layer.as_deref(), Some("Edge.Cuts"));
    assert_eq!(outline.owner, Some(Some(ItemOwner::Board)));

    let circle = by_uuid(&report, J1_PEG_CIRCLE);
    assert_eq!(outline.layer, circle.layer, "same layer, opposite remedy");
    assert_ne!(outline.owner, circle.owner);
}

/// An unrelated board graphic, on a different layer, is board-owned too —
/// ownership follows the tree, not the layer.
#[test]
fn an_unrelated_board_graphic_is_board_owned() {
    let report = enriched();
    let silk = by_uuid(&report, BOARD_SILK);

    assert_eq!(silk.ownership_status, Some(OwnershipStatus::Resolved));
    assert_eq!(silk.layer.as_deref(), Some("F.SilkS"));
    assert_eq!(silk.owner, Some(Some(ItemOwner::Board)));
}

/// KiCad reported an item with no `uuid`. There is nothing to look up, so
/// the answer is "unresolved", said out loud — never a board default.
#[test]
fn an_item_without_a_uuid_stays_explicitly_unresolved() {
    let report = enriched();
    let orphan = report
        .all()
        .flat_map(|violation| violation.items.iter())
        .find(|item| item.uuid.is_none())
        .expect("the fixture carries one item with no uuid");

    assert_eq!(orphan.ownership_status, Some(OwnershipStatus::UuidMissing));
    assert_eq!(orphan.owner, Some(None), "explicitly null, not board");
    assert_eq!(orphan.item_kind, None);
    assert_eq!(orphan.layer, None);
    assert_eq!(
        serde_json::to_value(orphan).unwrap()["owner"],
        serde_json::Value::Null
    );
}

/// A UUID the board does not carry — a stale report, or a board saved after
/// the run. Also unresolved, and distinguishable from the case above.
#[test]
fn an_unknown_uuid_stays_explicitly_unresolved() {
    let report = enriched();
    let stale = by_uuid(&report, UNKNOWN);

    assert_eq!(stale.ownership_status, Some(OwnershipStatus::NotFound));
    assert_eq!(stale.owner, Some(None), "explicitly null, not board");
    assert_eq!(stale.item_kind, None);
}

#[test]
fn a_duplicate_uuid_is_ambiguous_not_file_order_truth() {
    let duplicated = BOARD.replace(BOARD_OUTLINE, J1_PEG_CIRCLE);
    let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
    let mut report = parse_drc_report(&raw).unwrap();
    enrich_drc_items(&mut report, &duplicated);

    let item = by_uuid(&report, J1_PEG_CIRCLE);
    assert_eq!(item.ownership_status, Some(OwnershipStatus::Ambiguous));
    assert_eq!(item.owner, Some(None));
    assert_eq!(item.item_kind, None);
    assert_eq!(item.layer, None);
}

/// No ownership answer is ever derived from `"Circle of J1"`. Rename every
/// reference designator in the board and the same items stop resolving to a
/// footprint reference, because only the UUID index is consulted.
#[test]
fn ownership_never_comes_from_the_description() {
    let renamed = BOARD.replace("\"Reference\" \"J1\"", "\"Reference\" \"J9\"");
    assert_ne!(renamed, BOARD, "the fixture must contain J1's reference");

    let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
    let mut report = parse_drc_report(&raw).unwrap();
    enrich_drc_items(&mut report, &renamed);

    let circle = by_uuid(&report, J1_PEG_CIRCLE);
    assert_eq!(
        circle.description, "Circle of J1 on Edge.Cuts",
        "KiCad's prose is passed through untouched"
    );
    assert_eq!(
        circle.owner,
        Some(Some(ItemOwner::Footprint {
            reference: Some("J9".to_string()),
            uuid: Some(J1_FOOTPRINT.to_string()),
        })),
        "the reference comes from the board, never from the description"
    );
}

/// The raw KiCad text is API. Enrichment is additive or it is a breaking
/// change wearing a feature's clothes.
#[test]
fn the_raw_kicad_fields_are_untouched() {
    let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
    let plain = parse_drc_report(&raw).unwrap();
    let report = enriched();

    for (before, after) in plain.all().zip(report.all()) {
        assert_eq!(before.description, after.description);
        assert_eq!(before.rule, after.rule);
        assert_eq!(before.severity, after.severity);
        assert_eq!(before.items.len(), after.items.len());
        for (before, after) in before.items.iter().zip(after.items.iter()) {
            assert_eq!(before.description, after.description);
            assert_eq!(before.uuid, after.uuid);
            assert_eq!(
                before.pos.map(|p| (p.x, p.y)),
                after.pos.map(|p| (p.x, p.y))
            );
        }
    }
}

/// The exact JSON a caller sees. Named fields, `owner: null` where
/// unresolved, and nothing removed from what shipped before.
#[test]
fn the_response_shape_is_additive() {
    let report = enriched();

    assert_eq!(
        serde_json::to_value(by_uuid(&report, J1_PEG_CIRCLE)).unwrap(),
        serde_json::json!({
            "description": "Circle of J1 on Edge.Cuts",
            "pos": { "x": 136.19, "y": 93.375 },
            "uuid": J1_PEG_CIRCLE,
            "ownership_status": "resolved",
            "item_kind": "fp_circle",
            "layer": "Edge.Cuts",
            "owner": { "kind": "footprint", "reference": "J1", "uuid": J1_FOOTPRINT },
        })
    );
    assert_eq!(
        serde_json::to_value(by_uuid(&report, BOARD_OUTLINE)).unwrap(),
        serde_json::json!({
            "description": "Segment on Edge.Cuts",
            "pos": { "x": 120.0, "y": 100.0 },
            "uuid": BOARD_OUTLINE,
            "ownership_status": "resolved",
            "item_kind": "gr_line",
            "layer": "Edge.Cuts",
            "owner": { "kind": "board" },
        })
    );
    assert_eq!(
        serde_json::to_value(by_uuid(&report, UNKNOWN)).unwrap(),
        serde_json::json!({
            "description": "Track [SDA] on F.Cu",
            "pos": { "x": 159.9, "y": 57.0 },
            "uuid": UNKNOWN,
            "ownership_status": "not_found",
            "owner": serde_json::Value::Null,
        })
    );
}

/// ERC shares `ReportItem` and has no board to index. Its items must
/// serialise exactly as they did before this change.
#[test]
fn erc_items_carry_no_ownership_fields() {
    let item = parse_report_item(&serde_json::json!({
        "description": "Symbol R1 Pin 1",
        "pos": { "x": 1.0, "y": 2.0 },
        "uuid": "erc-item"
    }));

    assert_eq!(
        serde_json::to_value(&item).unwrap(),
        serde_json::json!({
            "description": "Symbol R1 Pin 1",
            "pos": { "x": 1.0, "y": 2.0 },
            "uuid": "erc-item",
        }),
        "an unenriched item must not grow keys"
    );

    let no_uuid = parse_report_item(&serde_json::json!({ "description": "Pin" }));
    assert_eq!(
        serde_json::to_value(&no_uuid).unwrap(),
        serde_json::json!({ "description": "Pin", "pos": serde_json::Value::Null })
    );
}

/// `unconnected_items` and `schematic_parity` are DRC findings too. Missing
/// them would reintroduce the split this change exists to close.
#[test]
fn every_drc_category_is_enriched() {
    let raw: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../copperpour-core/tests/fixtures/drc_report_kicad10.json"
    ))
    .unwrap();
    let mut report = parse_drc_report(&raw).unwrap();
    assert!(!report.unconnected_items.as_ref().unwrap().is_empty());
    report
        .schematic_parity
        .as_mut()
        .expect("fixture must expose the category")
        .push(DrcViolation {
            severity: "error".to_string(),
            description: "constructed parity finding".to_string(),
            rule: "schematic_parity".to_string(),
            pos: None,
            items: vec![parse_report_item(&serde_json::json!({
                "description": "constructed parity item",
                "uuid": UNKNOWN
            }))],
            exclusion_comment: None,
        });
    assert!(!report.schematic_parity.as_ref().unwrap().is_empty());
    enrich_drc_items(&mut report, BOARD);

    let statuses: Vec<_> = report
        .all()
        .flat_map(|violation| violation.items.iter())
        .map(|item| item.ownership_status)
        .collect();
    assert!(!statuses.is_empty());
    assert!(
        statuses.iter().all(|status| status.is_some()),
        "every item of every category is answered: {statuses:?}"
    );
    // That report came from a different board, so nothing resolves — which
    // is the honest answer, not a board default.
    assert!(
        statuses
            .iter()
            .all(|status| *status == Some(OwnershipStatus::NotFound))
    );
}

/// A board Copperpour cannot parse must not cost the caller their DRC results,
/// but the failed enrichment must remain visible in the response.
#[test]
fn an_unparseable_board_marks_ownership_unavailable() {
    let raw: serde_json::Value = serde_json::from_str(REPORT).unwrap();
    let mut report = parse_drc_report(&raw).unwrap();
    enrich_drc_items(&mut report, "");

    let item = by_uuid(&report, J1_PEG_CIRCLE);
    assert_eq!(item.ownership_status, Some(OwnershipStatus::Unavailable));
    assert_eq!(item.owner, Some(None));
    assert!(
        report
            .ownership_diagnostic
            .as_deref()
            .is_some_and(|reason| reason.contains("board did not parse"))
    );
    assert_eq!(
        serde_json::to_value(item).unwrap(),
        serde_json::json!({
            "description": "Circle of J1 on Edge.Cuts",
            "pos": { "x": 136.19, "y": 93.375 },
            "uuid": J1_PEG_CIRCLE,
            "ownership_status": "unavailable",
            "owner": serde_json::Value::Null,
        })
    );
}

/// The same assertions against a report `kicad-cli` produces right now,
/// rather than one committed months ago. Needs a real KiCad, so it is
/// ignored like the other live tests:
///
///     cargo test -p copperpour-tool-api --lib drc_ownership -- --ignored --nocapture
#[tokio::test]
#[ignore = "needs a real kicad-cli on PATH"]
async fn run_drc_enriches_items_from_the_board_it_ran_on() {
    let tmp = tempfile::tempdir().unwrap();
    let board = tmp.path().join("drc_ownership_j1.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();

    let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
    let report = run_drc(&cli, &board, false)
        .await
        .expect("kicad-cli pcb drc on the fixture board");

    let items: Vec<&ReportItem> = report
        .all()
        .flat_map(|violation| violation.items.iter())
        .collect();
    assert!(!items.is_empty(), "the fixture board is not DRC-clean");
    assert!(
        items.iter().all(|item| item.ownership_status.is_some()),
        "run_drc must answer ownership for every item it returns"
    );

    let j1 = ItemOwner::Footprint {
        reference: Some("J1".to_string()),
        uuid: Some(J1_FOOTPRINT.to_string()),
    };
    assert!(
        items
            .iter()
            .any(|item| item.owner == Some(Some(j1.clone()))),
        "J1's own Edge.Cuts cutouts and pads are footprint-owned"
    );
    for item in &items {
        if item.uuid.as_deref() == Some(J1_FOOTPRINT) {
            continue;
        }
        if let Some(Some(ItemOwner::Board)) = &item.owner {
            assert!(
                item.item_kind.as_deref() != Some("fp_circle"),
                "a footprint's circle can never be board-owned: {item:?}"
            );
        }
    }
}
