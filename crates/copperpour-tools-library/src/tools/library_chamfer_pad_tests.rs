//! Chamfered pad corners in `create_footprint`, `edit_footprint_pad` and
//! `get_footprint_info` (#107).

use super::*;
use crate::test_support::served_tool;

/// KiCad 10.0.8's resave of the stock `ST_CCLGA-7L_2.8x2.8mm_P1.15mm_H1.95mm`,
/// whose pad 1 is chamfered; provenance in
/// tests/fixtures/issue_85_pad_metadata.README.md.
const CHAMFERED: &str =
    include_str!("../../../copperpour-core/tests/fixtures/issue_85_pad_chamfer.kicad_mod");
const PAD_1_CHAMFER: &str = "\n\t\t(chamfer_ratio 0.3)\n\t\t(chamfer bottom_right)";

/// The fixture with pad 1's chamfer removed: a roundrect like pads 2 to 7.
fn unchamfered() -> String {
    assert!(CHAMFERED.contains(PAD_1_CHAMFER));
    CHAMFERED.replacen(PAD_1_CHAMFER, "", 1)
}

fn footprint(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file("ST_CCLGA.kicad_mod", content)
}

/// The served answer and the file afterwards; `refused` is whether the call
/// must be refused as `invalid_argument`.
async fn edit(
    content: &str,
    arguments: serde_json::Value,
    refused: bool,
) -> (serde_json::Value, String) {
    let (_dir, path) = footprint(content);
    let mut arguments = arguments;
    arguments["footprint_path"] = json!(path);
    let (is_error, body, captured) = served_tool("edit_footprint_pad", arguments.clone()).await;
    assert_eq!(is_error, refused, "{arguments}: {body}");
    assert_eq!(captured, 0, "{arguments}: {body}");
    if refused {
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    }
    (body, std::fs::read_to_string(&path).unwrap())
}

/// Chamfering an unchamfered pad gives back the pad KiCad wrote, and the
/// answer reads both chamfer fields and the shape back off the pad.
#[tokio::test]
async fn a_pad_is_chamfered_as_kicad_writes_it() {
    let (body, written) = edit(
        &unchamfered(),
        json!({ "pad_number": "1", "chamfer_ratio": 0.3, "chamfered_corners": ["bottom_right"] }),
        false,
    )
    .await;
    assert_eq!(written, CHAMFERED, "{body}");
    assert_eq!(body["shape"], "roundrect", "{body}");
    assert_eq!(
        body["chamfer_ratio"],
        json!({ "previous": null, "current": 0.3 })
    );
    assert_eq!(
        body["chamfered_corners"],
        json!({ "previous": null, "current": ["bottom_right"] })
    );
}

/// A rect becomes KiCad's "Chamfered rectangle", a roundrect without rounding;
/// a roundrect without a ratio gets KiCad's default, in KiCad's place, also
/// when this call makes it a roundrect; corners are written in KiCad's order;
/// and what the call leaves out is kept from the pad's chamfer, also across a
/// shape given in the same call.
#[tokio::test]
async fn chamfers_are_written_in_kicads_form() {
    let rounded = "smd roundrect\n\t\t(at 0 -1.125)\n\t\t(size 1.4 0.35)\n\t\t(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n\t\t(roundrect_rratio 0.02)";
    assert!(CHAMFERED.contains(rounded));
    let without_ratio = |shape: &str| {
        unchamfered().replacen(
            rounded,
            &rounded
                .replace("smd roundrect", shape)
                .replace("\n\t\t(roundrect_rratio 0.02)", ""),
            1,
        )
    };
    let with_ratio = |ratio: &str| {
        CHAMFERED.replacen(
            "(roundrect_rratio 0.02)\n\t\t(chamfer_ratio",
            &format!("(roundrect_rratio {ratio})\n\t\t(chamfer_ratio"),
            1,
        )
    };
    let both =
        json!({ "pad_number": "1", "chamfer_ratio": 0.3, "chamfered_corners": ["bottom_right"] });
    for (case, before, arguments, expected) in [
        (
            "rect",
            without_ratio("smd rect"),
            both.clone(),
            with_ratio("0"),
        ),
        (
            "roundrect without a ratio",
            without_ratio("smd roundrect"),
            both,
            with_ratio("0.25"),
        ),
        (
            "oval made roundrect",
            without_ratio("smd oval"),
            json!({
                "pad_number": "1", "shape": "roundrect", "chamfer_ratio": 0.3,
                "chamfered_corners": ["bottom_right"]
            }),
            with_ratio("0.25"),
        ),
        (
            "shape and ratio only",
            CHAMFERED.replacen("(pad \"1\"", "( pad \"1\"", 1),
            json!({ "pad_number": "1", "shape": "roundrect", "chamfer_ratio": 0.2 }),
            CHAMFERED.replacen("(chamfer_ratio 0.3)", "(chamfer_ratio 0.2)", 1),
        ),
        (
            "compact rect",
            without_ratio("smd rect").replacen("rect\n\t\t(at", "rect(at", 1),
            json!({
                "pad_number": "1", "chamfer_ratio": 0.3,
                "chamfered_corners": ["bottom_right"]
            }),
            with_ratio("0").replacen("roundrect\n\t\t(at", "roundrect(at", 1),
        ),
        (
            "corners only",
            CHAMFERED.to_string(),
            json!({ "pad_number": "1", "chamfered_corners": ["bottom_right", "top_left"] }),
            CHAMFERED.replacen(
                "(chamfer bottom_right)",
                "(chamfer top_left bottom_right)",
                1,
            ),
        ),
        (
            "ratio only",
            CHAMFERED.to_string(),
            json!({ "pad_number": "1", "chamfer_ratio": 0.2 }),
            CHAMFERED.replacen("(chamfer_ratio 0.3)", "(chamfer_ratio 0.2)", 1),
        ),
        (
            "replace duplicate rounding",
            unchamfered().replacen(
                "(roundrect_rratio 0.02)",
                "(roundrect_rratio 0.02)\n\t\t(roundrect_rratio 0.1)",
                1,
            ),
            json!({
                "pad_number": "1", "roundrect_rratio": 0.02,
                "chamfer_ratio": 0.3, "chamfered_corners": ["bottom_right"]
            }),
            CHAMFERED.to_string(),
        ),
    ] {
        let (body, written) = edit(&before, arguments, false).await;
        assert_eq!(written, expected, "{case}: {body}");
        assert_eq!(body["shape"], "roundrect", "{case}: {body}");
    }
}

/// What cannot be chamfered, or leaves the pad half chamfered, is refused
/// before anything is written.
#[tokio::test]
async fn a_chamfer_that_cannot_be_written_is_refused() {
    let saved = |from: &str, to: &str| CHAMFERED.replacen(from, to, 1);
    for (before, arguments, field, reason) in [
        (
            CHAMFERED.to_string(),
            json!({ "pad_number": "2", "shape": "oval", "chamfer_ratio": 0.2 }),
            "chamfer_ratio",
            "pad '2' is oval; only a rect or roundrect pad can be chamfered",
        ),
        (
            CHAMFERED.to_string(),
            json!({ "pad_number": "2", "shape": "circle", "chamfered_corners": ["top_left"] }),
            "chamfered_corners",
            "pad '2' is circle; only a rect or roundrect pad can be chamfered",
        ),
        (
            CHAMFERED.to_string(),
            json!({ "pad_number": "2", "chamfer_ratio": 0.2 }),
            "chamfered_corners",
            "pad '2' has no saved chamfered_corners to keep; pass both chamfer_ratio and chamfered_corners",
        ),
        (
            CHAMFERED.to_string(),
            json!({ "pad_number": "2", "chamfered_corners": ["top_left"] }),
            "chamfer_ratio",
            "pad '2' has no saved chamfer_ratio to keep; pass both chamfer_ratio and chamfered_corners",
        ),
        // KiCad writes `(chamfer)` once every corner is cleared.
        (
            saved("(chamfer bottom_right)", "(chamfer)"),
            json!({ "pad_number": "1", "chamfer_ratio": 0.2 }),
            "chamfered_corners",
            "pad '1' has a saved chamfered_corners that cannot be kept (must name at least one corner); pass both chamfer_ratio and chamfered_corners",
        ),
        (
            saved("(chamfer_ratio 0.3)", "(chamfer_ratio 0.7)"),
            json!({ "pad_number": "1", "chamfered_corners": ["top_left"] }),
            "chamfer_ratio",
            "pad '1' has a saved chamfer_ratio that cannot be kept (0.7 is outside 0..0.5); pass both chamfer_ratio and chamfered_corners",
        ),
        (
            saved("(chamfer_ratio 0.3)", "(chamfer_ratio unknown)"),
            json!({ "pad_number": "1", "chamfered_corners": ["top_left"] }),
            "chamfer_ratio",
            "pad '1' has a saved chamfer_ratio that cannot be kept (must be a number when supplied); pass both chamfer_ratio and chamfered_corners",
        ),
        (
            saved("(chamfer bottom_right)", "(chamfer bottom_right (future))"),
            json!({ "pad_number": "1", "chamfer_ratio": 0.2 }),
            "chamfered_corners",
            "pad '1' has a saved chamfered_corners that cannot be kept (unknown corner null; expected top_left, top_right, bottom_left, bottom_right); pass both chamfer_ratio and chamfered_corners",
        ),
    ] {
        let (body, written) = edit(&before, arguments.clone(), true).await;
        assert_eq!(body["error"]["field"], field, "{arguments}: {body}");
        assert_eq!(body["error"]["reason"], reason, "{arguments}: {body}");
        assert_eq!(written, before, "{arguments}");
    }
}

#[tokio::test]
async fn chamfer_edit_refuses_rounding_that_placement_cannot_read() {
    let args = json!({
        "pad_number": "1", "chamfer_ratio": 0.3, "chamfered_corners": ["bottom_right"]
    });
    for (rounding, reason) in [
        (
            "(roundrect_rratio 0.02)\n\t\t(roundrect_rratio 0.1)",
            "chamfered roundrect requires exactly one 'roundrect_rratio'",
        ),
        (
            "(roundrect_rratio 0.7)",
            "pad 'roundrect_rratio' must be between 0 and 0.5",
        ),
        (
            "(roundrect_rratio unknown)",
            "pad 'roundrect_rratio' must hold exactly one finite number",
        ),
    ] {
        let before = unchamfered().replacen("(roundrect_rratio 0.02)", rounding, 1);
        let (body, written) = edit(&before, args.clone(), true).await;
        assert_eq!(body["error"]["field"], "roundrect_rratio", "{body}");
        assert_eq!(
            body["error"]["reason"],
            format!(
                "pad '1' cannot keep its rounding: {reason}; pass roundrect_rratio to replace it"
            ),
            "{body}"
        );
        assert_eq!(written, before);
    }
}

#[tokio::test]
async fn shape_edit_does_not_consume_a_pad_child_as_the_shape() {
    let before = CHAMFERED.replacen("(pad \"1\" smd roundrect", "(pad \"1\" smd", 1);
    let (body, written) = edit(&before, json!({"pad_number": "1", "shape": "rect"}), true).await;
    assert_eq!(body["error"]["field"], "shape", "{body}");
    assert_eq!(
        body["error"]["reason"], "could not locate the pad shape token",
        "{body}"
    );
    assert_eq!(written, before);
}

/// A direct call is checked as the schema checks a served one.
#[test]
fn chamfer_arguments_are_checked() {
    for (arguments, field, reason) in [
        (
            json!({ "chamfer_ratio": 0.6 }),
            "chamfer_ratio",
            "0.6 is outside 0..0.5",
        ),
        (
            json!({ "chamfered_corners": "top_left" }),
            "chamfered_corners",
            "must be an array of corner names when supplied",
        ),
        (
            json!({ "chamfered_corners": ["top"] }),
            "chamfered_corners",
            "unknown corner \"top\"; expected top_left, top_right, bottom_left, bottom_right",
        ),
        (
            json!({ "chamfered_corners": ["top_left", "top_left"] }),
            "chamfered_corners",
            "names \"top_left\" twice",
        ),
        (
            json!({ "chamfered_corners": [] }),
            "chamfered_corners",
            "must name at least one corner",
        ),
    ] {
        assert_eq!(
            super::footprint_ops::requested_chamfer(&arguments),
            Err((field, reason.to_string())),
            "{arguments}"
        );
    }
}

#[tokio::test]
async fn served_edit_rejects_malformed_chamfer_arguments() {
    for (arguments, field, reason) in [
        (
            json!({ "pad_number": "1", "chamfer_ratio": -0.01 }),
            "chamfer_ratio",
            "minimum of 0",
        ),
        (
            json!({ "pad_number": "1", "chamfer_ratio": 0.51 }),
            "chamfer_ratio",
            "maximum of 0.5",
        ),
        (
            json!({ "pad_number": "1", "chamfered_corners": ["top"] }),
            "chamfered_corners[0]",
            "top_left",
        ),
        (
            json!({ "pad_number": "1", "chamfered_corners": ["top_left", "top_left"] }),
            "chamfered_corners",
            "unique",
        ),
    ] {
        let (body, written) = edit(CHAMFERED, arguments, true).await;
        assert_eq!(body["error"]["field"], field, "{body}");
        assert!(
            body["error"]["reason"].as_str().unwrap().contains(reason),
            "{body}"
        );
        assert_eq!(written, CHAMFERED);
    }
}

/// `create_footprint` writes a chamfered pad as KiCad does, placement reads
/// it, and `get_footprint_info` reports its corners and ratio.
#[tokio::test]
async fn create_footprint_writes_a_chamfered_pad() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("Chamfered.kicad_mod");
    let pad = |number: &str, shape: &str, x: f64| {
        json!({
            "number": number, "type": "smd", "shape": shape, "x": x, "y": -1.125,
            "width": 1.4, "height": 0.35, "chamfer_ratio": 0.3,
            "chamfered_corners": ["bottom_right"]
        })
    };
    let mut kicads = pad("1", "roundrect", 0.0);
    kicads["roundrect_rratio"] = json!(0.02);
    let mut paste_only = pad("3", "roundrect", 6.0);
    paste_only["layers"] = json!(["F.Paste"]);
    // At the same number, position and size, KiCad sorts rounded before
    // chamfered pads, even though they have the same token in the file.
    let mut rounded = pad("3", "roundrect", 6.0);
    rounded["layers"] = json!(["F.Paste"]);
    rounded["roundrect_rratio"] = json!(0.1);
    for key in ["chamfer_ratio", "chamfered_corners"] {
        rounded.as_object_mut().unwrap().remove(key);
    }
    let (is_error, body, captured) = served_tool(
        "create_footprint",
        json!({
            "output": output, "name": "Chamfered",
            "pads": [kicads, pad("2", "rect", 3.0), paste_only, rounded]
        }),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(captured, 0, "{body}");

    let written = std::fs::read_to_string(&output).unwrap();
    let pad_block = |text: &str, number: &str| {
        let start = text.rfind(&format!("(pad \"{number}\"")).unwrap();
        let (_, end) = find_balanced_block(text, start).unwrap();
        solder_margins::without_uuids(&text[start..end])
    };
    assert_eq!(pad_block(&written, "1"), pad_block(CHAMFERED, "1"));
    // A rect has no rounding; a roundrect without a ratio gets KiCad's 0.25.
    for (number, x, rounding) in [("2", "3", "0"), ("3", "6", "0.25")] {
        let expected = pad_block(CHAMFERED, "1")
            .replace("(at 0 -1.125)", &format!("(at {x} -1.125)"))
            .replace("\"1\"", &format!("\"{number}\""))
            .replace(
                "(roundrect_rratio 0.02)",
                &format!("(roundrect_rratio {rounding})"),
            );
        let expected = if number == "3" {
            expected.replace(
                "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")",
                "(layers \"F.Paste\")",
            )
        } else {
            expected
        };
        assert_eq!(pad_block(&written, number), expected);
    }
    let root = parse_sexp(&written).unwrap();
    let pads = root.find_all("pad");
    assert!(pads[2].find("chamfer").is_none());
    assert!(pads[3].find("chamfer").is_some());
    for pad in [pads[0], pads[1], pads[3]] {
        let metadata = crate::tools::library_footprint::pad_metadata(pad, "roundrect", 20260206)
            .expect("placement reads the chamfer");
        assert!(metadata.chamfered_corners.unwrap().bottom_right);
    }

    let (is_error, info, captured) = served_tool(
        "get_footprint_info",
        json!({ "footprint_path": output, "include_pads": true }),
    )
    .await;
    assert!(!is_error, "{info}");
    assert_eq!(captured, 0, "{info}");
    let pads = info["pads"].as_array().unwrap();
    assert!(pads[2].get("chamfer_ratio").is_none());
    assert!(pads[2].get("chamfered_corners").is_none());
    for pad in [&pads[0], &pads[1], &pads[3]] {
        assert_eq!(pad["chamfered_corners"], json!(["bottom_right"]), "{pad}");
        assert_eq!(pad["chamfer_ratio"], 0.3, "{pad}");
    }
}

/// A chamfer `create_footprint` cannot write is refused before writing.
#[tokio::test]
async fn create_footprint_refuses_a_chamfer_it_cannot_write() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("Refused.kicad_mod");
    let pad = json!({ "number": "1", "type": "smd", "shape": "rect", "x": 0, "y": 0, "width": 1, "height": 1 });
    for (extra, field, reason) in [
        (
            json!({ "chamfer_ratio": 0.2 }),
            "pads[0].chamfered_corners",
            "is required with chamfer_ratio",
        ),
        (
            json!({ "chamfered_corners": ["top_left"] }),
            "pads[0].chamfer_ratio",
            "is required with chamfered_corners",
        ),
        (
            json!({ "shape": "oval", "chamfer_ratio": 0.2, "chamfered_corners": ["top_left"] }),
            "pads[0].chamfer_ratio",
            "only a rect or roundrect pad can be chamfered, but shape is 'oval'",
        ),
        (
            json!({ "roundrect_rratio": 0.2, "chamfer_ratio": 0.2, "chamfered_corners": ["top_left"] }),
            "pads[0].roundrect_rratio",
            "applies to a roundrect pad, but shape is 'rect'",
        ),
    ] {
        let mut pad = pad.clone();
        for (key, value) in extra.as_object().unwrap() {
            pad[key] = value.clone();
        }
        let (is_error, body, captured) = served_tool(
            "create_footprint",
            json!({ "output": output, "name": "Refused", "pads": [pad] }),
        )
        .await;
        assert!(is_error, "{extra}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
        assert_eq!(captured, 0, "{body}");
        assert!(!output.exists(), "{extra}: nothing is written");
    }
}
