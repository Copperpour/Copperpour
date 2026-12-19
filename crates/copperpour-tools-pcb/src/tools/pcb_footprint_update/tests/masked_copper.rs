//! #1187: footprint copper with its solder mask open, refreshed from its
//! library. TP1 is KiCad 10.0.8's own report of the footprint on the front
//! and, after KiCad's flip, on the back (`masked_copper_flip.README.md`).

use super::*;

/// TP1 written by KiCad's footprint writer.
const TP1_MOD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/masked_copper_tp1.kicad_mod");

/// The board's TP1 has no library nickname (the README), so a refresh is
/// given this one.
const TP1_ID: &str = "MultiLayer:TP_MaskedCopper";

/// TP1 as KiCad 10.0.8 holds it, on the back or the front, with the
/// library nickname [`TP1_ID`] names.
fn tp1(back: bool) -> kiapi::board::types::FootprintInstance {
    let bytes: &[u8] = if back {
        include_bytes!(
            "../../../../../copperpour-core/tests/fixtures/masked_copper_tp1_back.ipc.bin"
        )
    } else {
        include_bytes!("../../../../../copperpour-core/tests/fixtures/masked_copper_tp1.ipc.bin")
    };
    let mut tp1 = kiapi::board::types::FootprintInstance::decode(bytes).unwrap();
    let id = tp1.definition.as_mut().unwrap().id.as_mut().unwrap();
    assert_eq!(
        (id.library_nickname.as_str(), id.entry_name.as_str()),
        ("", "TP_MaskedCopper")
    );
    id.library_nickname = "MultiLayer".to_string();
    tp1
}

/// KiCad's report of TP1, the update `source` builds for it, and the
/// domains the plan reports.
fn tp1_refresh(
    back: bool,
    source: &str,
) -> (
    kiapi::board::types::FootprintInstance,
    kiapi::board::types::FootprintInstance,
    BTreeSet<ChangedDomain>,
) {
    let current = tp1(back);
    let library = parse_library_footprint(TP1_ID, source).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    (current, updated, prepared.changed_domains)
}

/// A copper shape's solder mask: `expose_copper`, and its own margin in nm.
type Mask = Option<(bool, Option<i64>)>;

/// Each copper shape of `footprint` as (layer, [`Mask`]), sorted.
fn copper_masks(footprint: &kiapi::board::types::FootprintInstance) -> Vec<(String, Mask)> {
    let mut out: Vec<_> = footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| {
            item.type_url
                .ends_with("kiapi.board.types.BoardGraphicShape")
        })
        .map(|item| kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap())
        .map(|shape| {
            (
                kiapi::board::types::BoardLayer::try_from(shape.layer)
                    .ok()
                    .and_then(builders::layer_name)
                    .unwrap_or("?")
                    .to_string(),
                shape.solder_mask.map(|mask| {
                    (
                        mask.expose_copper,
                        mask.solder_mask_margin.map(|margin| margin.value_nm),
                    )
                }),
            )
        })
        .filter(|(layer, _)| layer.ends_with(".Cu"))
        .collect();
    out.sort();
    out
}

fn masks(list: &[(&str, Mask)]) -> Vec<(String, Mask)> {
    list.iter()
        .map(|(layer, mask)| (layer.to_string(), *mask))
        .collect()
}

/// TP1's copper masks as KiCad holds them on each side: the rectangle's own
/// margin is 0.02 mm, the polygon opposite it 0.05 mm (the README).
fn kicad_masks(back: bool) -> Vec<(String, Mask)> {
    let (near, far) = if back {
        ("B.Cu", "F.Cu")
    } else {
        ("F.Cu", "B.Cu")
    };
    let mut list = masks(&[
        (near, None),
        (near, Some((true, None))),
        (near, Some((true, Some(20_000)))),
        (far, Some((true, None))),
        (far, Some((true, Some(50_000)))),
    ]);
    list.sort();
    list
}

/// The footprint KiCad placed from its library plans no change on either
/// side, and the update sends KiCad's own masks and margins, mirrored on the
/// back as KiCad's `PCB_SHAPE::Flip` keeps them (pcb_shape.cpp).
#[test]
fn kicad_placed_masked_copper_matches_its_library_on_either_side() {
    for back in [false, true] {
        let (current, updated, changed) = tp1_refresh(back, TP1_MOD);
        assert_eq!(copper_masks(&current), kicad_masks(back), "back: {back}");
        assert!(changed.is_empty(), "back: {back}: {changed:?}");
        assert_eq!(copper_masks(&updated), kicad_masks(back), "back: {back}");
    }
}

/// A library whose mask changed plans `graphics`, and the update carries the
/// library's mask on the side the footprint is on.
#[test]
fn a_changed_solder_mask_plans_graphics() {
    let margin = TP1_MOD.replacen("(solder_mask_margin 0.02)", "(solder_mask_margin 0.03)", 1);
    let closed = TP1_MOD.replacen(
        "(layers \"F.Cu\" \"F.Mask\")\r\n\t\t(solder_mask_margin 0.02)",
        "(layer \"F.Cu\")",
        1,
    );
    assert_ne!(margin, TP1_MOD, "the edit must land");
    assert_ne!(closed, TP1_MOD, "the edit must land");
    for back in [false, true] {
        let near = if back { "B.Cu" } else { "F.Cu" };
        for (source, now) in [(&margin, Some((true, Some(30_000)))), (&closed, None)] {
            let (_, updated, changed) = tp1_refresh(back, source);
            assert_eq!(
                changed,
                BTreeSet::from([ChangedDomain::Graphics]),
                "back: {back}"
            );
            let mut expected = kicad_masks(back);
            let rectangle = expected
                .iter()
                .position(|entry| *entry == (near.to_string(), Some((true, Some(20_000)))))
                .unwrap();
            expected[rectangle].1 = now;
            expected.sort();
            assert_eq!(copper_masks(&updated), expected, "back: {back}");
        }
    }
}

/// A served refresh of TP1 on one side, against `source`, on a KiCad of
/// `version`: the dry run, and its apply when it is ready.
async fn served_tp1_refresh(
    version: (u32, u32, u32),
    back: bool,
    source: &str,
) -> (
    serde_json::Value,
    Option<serde_json::Value>,
    Vec<kiapi::board::types::FootprintInstance>,
) {
    let (_temp, board) = libraries_project(&[("MultiLayer", "TP_MaskedCopper", source)]);
    let footprint = builders::pack_any(&tp1(back), "kiapi.board.types.FootprintInstance");
    let mock = spawn_planner_mock_on(&board, vec![footprint], false, true, version);
    let handler = served(mock.kicad.address()).await;
    let arguments = serde_json::json!({ "board": board });
    let plan = result_json(&served_call(&handler, arguments.clone()).await);
    let applied = if plan["status"] == "ready" {
        let mut apply = arguments;
        apply["dry_run"] = serde_json::json!(false);
        apply["expected_plan_revision"] = plan["plan_revision"].clone();
        Some(result_json(&served_call(&handler, apply).await))
    } else {
        None
    };
    let sent = mock
        .capture
        .lock()
        .unwrap()
        .updated_items
        .iter()
        .flatten()
        .map(|item| kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap())
        .collect();
    (plan, applied, sent)
}

#[tokio::test]
async fn served_refresh_of_masked_copper_is_noop_on_kicad_10_0_8() {
    for back in [false, true] {
        let (plan, applied, sent) = served_tp1_refresh((10, 0, 8), back, TP1_MOD).await;
        assert_eq!(plan["status"], "noop", "back: {back}: {plan}");
        assert_eq!(plan["coverage"]["unchanged"]["planned"], 1, "{plan}");
        assert!(applied.is_none() && sent.is_empty());
    }
}

/// The apply sends the library's new margin, on the side TP1 is on.
#[tokio::test]
async fn served_refresh_applies_a_changed_solder_mask_on_either_side() {
    let margin = TP1_MOD.replacen("(solder_mask_margin 0.02)", "(solder_mask_margin 0.03)", 1);
    for back in [false, true] {
        let (plan, applied, sent) = served_tp1_refresh((10, 0, 8), back, &margin).await;
        assert_eq!(plan["status"], "ready", "back: {back}: {plan}");
        let applied = applied.unwrap();
        assert_eq!(applied["status"], "applied", "back: {back}: {applied}");
        assert_eq!(sent.len(), 1, "back: {back}");
        let near = if back { "B.Cu" } else { "F.Cu" };
        let masks = copper_masks(&sent[0]);
        assert!(
            masks.contains(&(near.to_string(), Some((true, Some(30_000))))),
            "back: {back}: {masks:?}"
        );
        assert!(
            !masks.contains(&(near.to_string(), Some((true, Some(20_000))))),
            "back: {back}: {masks:?}"
        );
    }
}

/// An older KiCad would drop the masks on apply, so the refresh skips the
/// footprint and says why.
#[tokio::test]
async fn served_refresh_on_kicad_10_0_6_skips_masked_copper_naming_10_0_7() {
    for back in [false, true] {
        let (plan, applied, sent) = served_tp1_refresh((10, 0, 6), back, TP1_MOD).await;
        assert_eq!(plan["status"], "noop", "back: {back}: {plan}");
        assert!(applied.is_none() && sent.is_empty());
        let skipped = plan["skipped_footprints"].as_array().unwrap();
        assert_eq!(skipped.len(), 1, "{plan}");
        assert_eq!(skipped[0]["code"], "unsupported_library_footprint");
        assert_eq!(
            skipped[0]["message"],
            "footprint 'MultiLayer:TP_MaskedCopper' has copper with its solder mask open, \
             which KiCad's API carries only from KiCad 10.0.7; this KiCad is 10.0.6"
        );
    }
}
