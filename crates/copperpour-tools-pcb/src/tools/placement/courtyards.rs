//! `list_footprint_courtyards`: where named footprints stand and what their
//! courtyards cover, read as [`footprint_courtyard`] reads them for
//! `score_placement`.

use super::{live_or_saved_board, ObservedBoardSnapshot};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::{get_path, invalid_arg, require_array, ToolContext, ToolDef};
use copperpour_sexp::board::{
    footprint_courtyard, footprint_reference, footprints, CourtyardSource, FootprintCourtyard, Side,
};
use copperpour_sexp::geometry::round6;
use copperpour_sexp::parser::SexpNode;
use serde_json::json;

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "list_footprint_courtyards",
        "List named footprints with their courtyards: each footprint's position, rotation \
         and layer, the box its F.CrtYd and B.CrtYd artwork covers on the board ('bbox', mm), \
         and the same box about its anchor at rotation 0 ('local_bbox'), its size. A \
         footprint with no courtyard is measured by its pads, and one with no pads by its \
         anchor; 'bbox_source' says which. Boxes are axis-aligned, so at a rotation that is \
         not a multiple of 90° 'bbox' bounds more than the footprint covers. A reference not \
         on the board is refused; one whose footprint cannot be read is named in \
         'unreadable_references'. Reads the exact board open in KiCad when reachable and falls \
         back to the saved file only when it can say why ('board_source' selects auto, live, \
         or saved).",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "references": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "minItems": 1,
                    "uniqueItems": true,
                    "description": "Footprint references, e.g. [\"U1\", \"C3\"]. A reference several footprints share lists each of them, in board order."
                },
                "board_source": board_source::board_source_schema()
            },
            "required": ["board", "references"]
        }),
        |args, ctx| async move { handle_list_footprint_courtyards(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

async fn handle_list_footprint_courtyards(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let source_selector = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let references = match require_array(args, "references").and_then(|items| {
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|reference| !reference.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        invalid_arg("references", "every entry must be a non-empty string")
                    })
            })
            .collect::<Result<Vec<_>, _>>()
    }) {
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };

    let ObservedBoardSnapshot {
        content,
        legacy_source: source,
        domain_source,
        evidence,
    } = match live_or_saved_board(ctx, &board, source_selector, "footprint courtyards").await? {
        Ok(read) => read,
        Err(result) => return Ok(result),
    };
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let mut report = match courtyard_report(&tree, &references) {
        Ok(report) => report,
        Err(refusal) => return Ok(refusal),
    };
    report["source"] = json!(source);
    board_source::provenance(&mut report, json!({ "placement": domain_source }), evidence);
    Ok(CallToolResult::json(&report))
}

/// The footprints named by `references`, in the order asked and, for a
/// reference several footprints share, in board order.
fn courtyard_report(
    tree: &SexpNode,
    references: &[String],
) -> Result<serde_json::Value, CallToolResult> {
    let on_board: Vec<(Option<String>, &SexpNode)> = footprints(tree)
        .into_iter()
        .map(|fp| (footprint_reference(fp), fp))
        .collect();
    let missing: Vec<&str> = references
        .iter()
        .filter(|reference| {
            !on_board
                .iter()
                .any(|(held, _)| held.as_deref() == Some(reference.as_str()))
        })
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(invalid_arg(
            "references",
            &format!("not on this board: {}", missing.join(", ")),
        ));
    }

    let mut rows = Vec::new();
    let mut unreadable = Vec::new();
    for reference in references {
        for (_, fp) in on_board
            .iter()
            .filter(|(held, _)| held.as_deref() == Some(reference.as_str()))
        {
            match footprint_courtyard(fp) {
                Some(courtyard) => rows.push(courtyard_row(reference, &courtyard)),
                None if !unreadable.contains(reference) => unreadable.push(reference.clone()),
                None => {}
            }
        }
    }
    Ok(json!({
        "count": rows.len(),
        "courtyards": rows,
        "unreadable_references": unreadable,
    }))
}

fn courtyard_row(reference: &str, courtyard: &FootprintCourtyard) -> serde_json::Value {
    json!({
        "reference": reference,
        "layer": match courtyard.layer_side {
            Side::Front => "F.Cu",
            Side::Back => "B.Cu",
        },
        "x": round6(courtyard.at.0),
        "y": round6(courtyard.at.1),
        "rotation": courtyard.rotation_deg,
        "locked": courtyard.locked,
        "bbox_source": match courtyard.bbox_source {
            CourtyardSource::Courtyard => "courtyard",
            CourtyardSource::PadsFallback => "pads_fallback",
            CourtyardSource::AnchorOnly => "anchor_only",
        },
        "bbox": bbox_json(courtyard.bbox),
        "local_bbox": bbox_json(courtyard.local_bbox),
    })
}

/// A box as `score_placement` names one, rounded to the nanometre.
fn bbox_json((x_min, y_min, x_max, y_max): (f64, f64, f64, f64)) -> serde_json::Value {
    json!({
        "x_min": round6(x_min),
        "y_min": round6(y_min),
        "x_max": round6(x_max),
        "y_max": round6(y_max),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-core/tests/fixtures"
    );

    fn report(fixture: &str, references: &[&str]) -> serde_json::Value {
        let text = std::fs::read_to_string(format!("{FIXTURE_DIR}/{fixture}")).unwrap();
        let tree = copperpour_sexp::parse_sexp(&text).unwrap();
        let references: Vec<String> = references.iter().map(|r| r.to_string()).collect();
        courtyard_report(&tree, &references).unwrap()
    }

    /// R4, at 90° with no courtyard, stores its pads at 180° and 0°: turned
    /// 90° and 270° in the footprint, as KiCad's own Specctra export of it
    /// writes them (`specctra_rotated_footprints.native-kicad-10.dsn:55-56`).
    /// Each 0.6 × 0.5 pad stands 0.5 × 0.6 in the footprint's frame.
    #[test]
    fn a_footprint_without_a_courtyard_is_measured_by_its_turned_pads() {
        let report = report("specctra_rotated_footprints.kicad_pcb", &["R4"]);
        assert_eq!(
            report["courtyards"][0],
            json!({
                "reference": "R4",
                "layer": "F.Cu",
                "x": 120.0,
                "y": 60.0,
                "rotation": 90.0,
                "locked": false,
                "bbox_source": "pads_fallback",
                "bbox": { "x_min": 119.7, "y_min": 59.25, "x_max": 120.3, "y_max": 60.75 },
                "local_bbox": { "x_min": -0.75, "y_min": -0.3, "x_max": 0.75, "y_max": 0.3 },
            }),
            "{report}"
        );
    }

    /// R3, at 45°, stores its pads at 45°: unturned in the footprint, as
    /// KiCad's export writes them (`specctra_rotated_footprints_45.native-kicad-10.dsn:61-64`).
    /// On the board each half-extent is (0.499999 + 0.55) · √2/2 =
    /// 0.742461413…, given to the nanometre.
    #[test]
    fn a_box_at_45_degrees_is_given_to_the_nanometre() {
        let report = report("specctra_rotated_footprints_45.kicad_pcb", &["R3"]);
        let row = &report["courtyards"][0];
        assert_eq!(row["bbox_source"], json!("pads_fallback"), "{report}");
        assert_eq!(
            row["bbox"],
            json!({ "x_min": 119.257539, "y_min": 39.257539, "x_max": 120.742461, "y_max": 40.742461 }),
            "{report}"
        );
        assert_eq!(
            row["local_bbox"],
            json!({ "x_min": -0.799999, "y_min": -0.25, "x_max": 0.799999, "y_max": 0.25 }),
            "{report}"
        );
    }

    #[test]
    fn a_footprint_with_neither_courtyard_nor_pads_is_its_anchor() {
        let report = report("model-3d/assembly.kicad_pcb", &["U1"]);
        let row = &report["courtyards"][0];
        assert_eq!(row["bbox_source"], json!("anchor_only"), "{report}");
        assert_eq!(
            row["bbox"],
            json!({ "x_min": 10.0, "y_min": 10.0, "x_max": 10.0, "y_max": 10.0 }),
            "{report}"
        );
        assert_eq!(
            row["local_bbox"],
            json!({ "x_min": 0.0, "y_min": 0.0, "x_max": 0.0, "y_max": 0.0 }),
            "{report}"
        );
    }

    #[test]
    fn a_locked_footprint_is_reported_as_locked() {
        let report = report("models-3d/royalblue.kicad_pcb", &["H4"]);
        let row = &report["courtyards"][0];
        assert_eq!(row["reference"], json!("H4"), "{report}");
        assert_eq!(row["locked"], json!(true), "{report}");
    }

    #[test]
    fn a_reference_two_footprints_share_lists_both_in_board_order() {
        let report = report("field_style_duplicate_reference_kicad10.kicad_pcb", &["R1"]);
        let rows = report["courtyards"].as_array().unwrap();
        let poses: Vec<_> = rows
            .iter()
            .map(|row| (&row["reference"], &row["x"]))
            .collect();
        assert_eq!(
            poses,
            [(&json!("R1"), &json!(100.0)), (&json!("R1"), &json!(110.0))],
            "{report}"
        );
        assert_eq!(report["count"], json!(2), "{report}");
    }

    /// Inline because KiCad never writes a courtyard line without an end:
    /// neither U1 can be measured, so U1 is named once and R5 is listed.
    #[test]
    fn a_reference_whose_footprint_cannot_be_read_is_named_once() {
        let tree = copperpour_sexp::parse_sexp(
            "(kicad_pcb\n\
             \t(footprint \"U\" (layer \"F.Cu\") (at 0 0)\n\
             \t\t(property \"Reference\" \"U1\")\n\
             \t\t(fp_line (start 0 0) (layer \"F.CrtYd\")))\n\
             \t(footprint \"R\" (layer \"B.Cu\") (at 5 6)\n\
             \t\t(property \"Reference\" \"R5\")\n\
             \t\t(fp_rect (start -1 -2) (end 1 2) (layer \"B.CrtYd\")))\n\
             \t(footprint \"U\" (layer \"F.Cu\") (at 9 9)\n\
             \t\t(property \"Reference\" \"U1\")\n\
             \t\t(fp_line (start 0 0) (layer \"F.CrtYd\")))\n\
             )",
        )
        .unwrap();

        let report = courtyard_report(&tree, &["U1".to_string(), "R5".to_string()]).unwrap();

        assert_eq!(report["unreadable_references"], json!(["U1"]), "{report}");
        assert_eq!(report["count"], json!(1), "{report}");
        assert_eq!(
            report["courtyards"][0]["reference"],
            json!("R5"),
            "{report}"
        );
        assert_eq!(report["courtyards"][0]["layer"], json!("B.Cu"), "{report}");
    }

    #[test]
    fn a_pad_with_invalid_or_non_finite_rotation_is_unreadable() {
        let base = std::fs::read_to_string(format!(
            "{FIXTURE_DIR}/specctra_rotated_footprints.kicad_pcb"
        ))
        .unwrap();
        let needle = "(at -0.5 0 180)";
        assert_eq!(base.matches(needle).count(), 1);

        for bad_angle in ["NaN", "inf", "bogus"] {
            let mutated = base.replacen(needle, &format!("(at -0.5 0 {bad_angle})"), 1);
            let tree = copperpour_sexp::parse_sexp(&mutated).unwrap();
            let report = courtyard_report(&tree, &["R4".to_string()]).unwrap();
            assert_eq!(
                report["count"],
                json!(0),
                "bad pad angle {bad_angle}: {report}"
            );
            assert_eq!(
                report["courtyards"],
                json!([]),
                "bad pad angle {bad_angle}: {report}"
            );
            assert_eq!(
                report["unreadable_references"],
                json!(["R4"]),
                "bad pad angle {bad_angle}: {report}"
            );
        }
    }
}
