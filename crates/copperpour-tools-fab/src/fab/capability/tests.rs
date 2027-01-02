use super::*;
use crate::mcp::error::extract_error_kind;
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("../../../../../examples/fab_profile.example.toml");

fn board(copper_layers: usize, copper_weight_oz: f64, color: Option<MaskColor>) -> BoardKind {
    BoardKind {
        copper_layers,
        copper_weight_oz,
        solder_mask_color: color,
    }
}

/// A profile with `limits` as its limits, in JSON.
fn profile(limits: Value) -> Result<CapabilityProfile, String> {
    let file = json!({ "schema_version": 1, "id": "p", "fab_house": "P", "limits": limits });
    parse(&file.to_string(), Format::Json)
}

#[test]
fn the_first_row_for_a_board_gives_its_limit() {
    let profile = parse(EXAMPLE, Format::Toml).unwrap();
    let limit = |limit, board| profile.row(limit, &board).map(|row| row.min_mm);
    // (layers, oz) → track width.
    for (layers, weight, expected) in [
        (2, 1.0, Some(0.127)),
        (4, 1.0, Some(0.1)),
        // 0.036 mm is still 1 oz; 2 oz has a row of its own, and 3 oz none.
        (4, 0.036 / 0.035, Some(0.1)),
        (2, 2.0, Some(0.2)),
        (4, 2.0, Some(0.2)),
        (4, 3.0, None),
    ] {
        let found = limit(Limit::TrackWidth, board(layers, weight, None));
        assert_eq!(found, expected, "{layers} layers, {weight} oz");
    }
    let bridge = |color| limit(Limit::SolderMaskBridge, board(2, 1.0, color));
    assert_eq!(bridge(Some(MaskColor::Green)), Some(0.1));
    assert_eq!(bridge(Some(MaskColor::Black)), Some(0.15));
    assert_eq!(bridge(Some(MaskColor::Red)), None);
}

#[test]
fn toml_and_json_read_alike() {
    let as_json: Value = toml::from_str(EXAMPLE).unwrap();
    let from_json = parse(&as_json.to_string(), Format::Json).unwrap();
    let from_toml = parse(EXAMPLE, Format::Toml).unwrap();
    assert_eq!(format!("{from_json:?}"), format!("{from_toml:?}"));
}

/// Each would otherwise leave a limit that looks given and never finds a fault.
#[test]
fn a_fault_in_a_file_names_its_key() {
    for (limits, expected) in [
        (
            json!({ "hole_to_edge": [{ "min_mm": 0.3 }, { "mm": 0.3 }] }),
            "limits.hole_to_edge[1].mm: unknown field `mm`",
        ),
        (
            json!({ "hole_to_edge": [{ "source": "p. 3" }] }),
            "limits.hole_to_edge[0]: missing field `min_mm`",
        ),
        (
            json!({ "hole_to_edge": [{ "min_mm": "0.3" }] }),
            "limits.hole_to_edge[0].min_mm: invalid type: string",
        ),
        (
            json!({ "hole_to_edges": [{ "min_mm": 0.3 }] }),
            "unknown limit `hole_to_edges`, expected one of track_width",
        ),
        (
            json!({ "hole_to_edge": [{ "min_mm": 0 }] }),
            "limits.hole_to_edge[0].min_mm: must be a number above 0",
        ),
        (
            json!({ "track_width": [{ "min_mm": 0.1, "max_copper_weight_oz": -1 }] }),
            "limits.track_width[0].max_copper_weight_oz: must be a number above 0",
        ),
        (
            json!({ "hole_to_edge": [] }),
            "limits.hole_to_edge: has no rows",
        ),
        (json!({}), "limits: gives no limit"),
        (
            json!({ "track_width": [{ "min_mm": 0.1 }, { "min_mm": 0.2, "max_copper_weight_oz": 2 }] }),
            "limits.track_width[1]: is never used",
        ),
        (
            json!({ "track_width": [{ "min_mm": 0.1, "solder_mask_colors": ["Green"] }] }),
            "limits.track_width[0].solder_mask_colors: only solder_mask_bridge",
        ),
        (
            json!({ "solder_mask_bridge": [{ "min_mm": 0.1, "solder_mask_colors": ["Matte Black"] }] }),
            "limits.solder_mask_bridge[0].solder_mask_colors[0]: unknown variant `Matte Black`",
        ),
        (
            json!({ "solder_mask_bridge": [{ "min_mm": 0.1, "solder_mask_colors": [] }] }),
            "limits.solder_mask_bridge[0].solder_mask_colors: names no colour",
        ),
    ] {
        let refusal = profile(limits.clone()).unwrap_err();
        assert!(refusal.contains(expected), "{limits}: {refusal}");
    }
    let later = EXAMPLE.replace("schema_version = 1", "schema_version = 2");
    let refusal = parse(&later, Format::Toml).unwrap_err();
    assert!(
        refusal.starts_with("schema_version: must be 1"),
        "{refusal}"
    );
    for (key, number) in [
        ("min_mm = 0.127", "min_mm = nan"),
        ("max_copper_weight_oz = 1", "max_copper_weight_oz = inf"),
    ] {
        let refusal = parse(&EXAMPLE.replacen(key, number, 1), Format::Toml).unwrap_err();
        let (key, _) = key.split_once(' ').unwrap();
        assert_eq!(
            refusal,
            format!("limits.track_width[0].{key}: must be a number above 0")
        );
    }
    let nameless = EXAMPLE.replacen("id = \"acme_standard\"\n", "", 1);
    let refusal = parse(&nameless, Format::Toml).unwrap_err();
    assert_eq!(refusal, "missing field `id`");
    let typo = EXAMPLE.replacen("min_mm", "min_m", 1);
    let refusal = parse(&typo, Format::Toml).unwrap_err();
    assert!(
        refusal.starts_with("limits.track_width[0].min_m: unknown field"),
        "{refusal}"
    );
}

/// Of two equal keys the last would win, and with it perhaps the lesser figure.
#[test]
fn a_key_given_twice_or_broken_syntax_is_refused() {
    let file = |limits: &str| {
        format!(r#"{{"schema_version":1,"id":"p","fab_house":"P","limits":{{{limits}}}}}"#)
    };
    let once = r#""hole_to_edge":[{"min_mm":0.3}]"#;
    parse(&file(once), Format::Json).unwrap();
    for (text, expected) in [
        (
            file(&format!(r#"{once},"hole_to_edge":[{{"min_mm":0.1}}]"#)),
            "limits: hole_to_edge is given twice",
        ),
        (
            file(r#""hole_to_edge":[{"min_mm":0.3,"min_mm":0.1}]"#),
            "limits.hole_to_edge[0]: duplicate field `min_mm`",
        ),
        (
            file(once).replace(r#""limits""#, r#""limits":{},"limits""#),
            "duplicate field `limits`",
        ),
    ] {
        let refusal = parse(&text, Format::Json).unwrap_err();
        assert!(refusal.starts_with(expected), "{text}: {refusal}");
    }
    let comma = file(&format!("{once},"));
    let refusal = parse(&comma, Format::Json).unwrap_err();
    assert!(refusal.starts_with("trailing comma at line 1"), "{refusal}");
    let twice = EXAMPLE.replacen("min_mm = 0.127", "min_mm = 0.127\nmin_mm = 0.1", 1);
    let refusal = parse(&twice, Format::Toml).unwrap_err();
    assert!(refusal.contains("duplicate key"), "{refusal}");
}

#[test]
fn a_file_that_cannot_be_used_is_refused_by_kind() {
    let dir = tempfile::tempdir().unwrap();
    let refused = |name: &str, text: Option<&str>| {
        let path = dir.path().join(name);
        if let Some(text) = text {
            std::fs::write(&path, text).unwrap();
        }
        extract_error_kind(&read_profile(&path).unwrap_err()).unwrap()
    };
    assert_eq!(refused("gone.toml", None), "file_not_found");
    assert_eq!(refused("fab.yaml", Some(EXAMPLE)), "invalid_argument");
    assert_eq!(refused("half.toml", Some("id = ")), "malformed_file");
    assert_eq!(refused("half.json", Some("{")), "malformed_file");
    std::fs::create_dir(dir.path().join("folder.toml")).unwrap();
    assert_eq!(refused("folder.toml", None), "invalid_argument");
    std::fs::write(dir.path().join("fab.TOML"), EXAMPLE).unwrap();
    assert_eq!(
        read_profile(&dir.path().join("fab.TOML")).unwrap().id,
        "acme_standard"
    );
    let marked =
        r#"{"schema_version":1,"id":"p","fab_house":"P","limits":{"clearance":[{"min_mm":0.1}]}}"#;
    parse(&format!("\u{feff}{marked}"), Format::Json).unwrap();
}

#[test]
fn a_stackups_colour_name_is_read_as_kicads_colour() {
    assert_eq!(MaskColor::of("Matte Black"), Some(MaskColor::Black));
    assert_eq!(MaskColor::of("purple"), Some(MaskColor::Purple));
    assert_eq!(MaskColor::of("#204060FF"), None);
}
