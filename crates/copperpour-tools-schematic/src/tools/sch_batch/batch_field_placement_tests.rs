use super::*;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use std::path::Path;

const ECC83: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch");

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    copperpour_tool_api::test_support::temp_file("batch.kicad_sch", ECC83)
}

async fn handler() -> McpHandler {
    crate::test_handler(ServerConfig {
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn served(handler: &McpHandler, path: &Path, name: &str, mut args: Value) -> (bool, Value) {
    args["schematic"] = json!(path);
    let result = handler.handle_message(json!({"jsonrpc":"2.0", "id":116, "method":"tools/call", "params":{"name":name,"arguments":args}})).await.unwrap().result.unwrap();
    let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    (result["isError"].as_bool().unwrap(), body)
}

async fn batch(handler: &McpHandler, path: &Path, edits: Value) -> Value {
    let (error, body) = served(
        handler,
        path,
        "batch_edit_schematic_components",
        json!({"edits":edits}),
    )
    .await;
    assert!(!error, "{body}");
    body
}

/// #919: a style without a position reaches every placed unit of a
/// multi-unit symbol through the batch tool; a size KiCad would clamp is
/// refused by the schema.
#[tokio::test]
async fn batch_restyles_every_unit_and_refuses_a_size_kicad_clamps() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([{"reference":"U1","field_placements":{"Value":{"size":2.0,"italic":true}}}]),
    )
    .await;
    let units = body["updated"][0]["units"].as_array().unwrap();
    assert_eq!(units.len(), 3, "{body}");
    for unit in units {
        let value = &unit["field_placements"]["Value"];
        assert_eq!(value["size"], 2.0, "{body}");
        assert_eq!(value["italic"], true, "{body}");
    }
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after.matches("(italic yes)").count(), 3);

    let (error, body) = served(
        &handler,
        &path,
        "batch_edit_schematic_components",
        json!({"edits":[{"reference":"U1","field_placements":{"Value":{"size":300}}}]}),
    )
    .await;
    assert!(error, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
}

fn placement(source: &str, reference: &str, unit: u32, field: &str) -> Value {
    let root = parse_sexp(source).unwrap();
    let symbol = root
        .find_all("symbol")
        .into_iter()
        .find(|symbol| {
            symbol.find("lib_id").is_some()
                && symbol.find_all("property").into_iter().any(|p| {
                    p.get(1).and_then(|n| n.as_str()) == Some("Reference")
                        && p.get(2).and_then(|n| n.as_str()) == Some(reference)
                })
                && symbol
                    .find("unit")
                    .and_then(|u| u.get(1))
                    .and_then(|n| n.as_str().and_then(|s| s.parse::<f64>().ok()))
                    .unwrap_or(1.0)
                    == f64::from(unit)
        })
        .unwrap();
    let property = symbol
        .find_all("property")
        .into_iter()
        .find(|p| p.get(1).and_then(|n| n.as_str()) == Some(field))
        .unwrap();
    let at = property.find("at").unwrap();
    let hidden = property
        .find("hide")
        .or_else(|| property.find("effects").and_then(|e| e.find("hide")))
        .and_then(|h| h.get(1))
        .and_then(|n| n.as_str())
        == Some("yes");
    json!({"x":at.get(1).unwrap().as_str().unwrap().parse::<f64>().unwrap(),"y":at.get(2).unwrap().as_str().unwrap().parse::<f64>().unwrap(),"rotation":at.get(3).and_then(|n| n.as_str().and_then(|s| s.parse::<f64>().ok())).unwrap_or(0.0),"hide":hidden})
}

#[tokio::test]
async fn batch_field_placements_move_multiple_parts_and_preserve_geometry_and_fields() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let before = extract_symbol_instances(&parse_sexp(ECC83).unwrap());
    let body = batch(&handler, &path, json!([
            {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90,"hide":true}}},
            {"reference":"U1","unit":2.0,"field_placements":{"Value":{"x":70,"y":80}}},
            {"reference":"U1","unit":1,"field_placements":{"Reference":{"rotation":90,"hide":true}}}
        ])).await;
    assert_eq!(body["errors"], json!([]));
    assert_eq!(body["updated_count"], 3);
    let after = std::fs::read_to_string(&path).unwrap();
    let seen = placement(&after, "R1", 1, "Value");
    assert_eq!(seen, json!({"x":12.5,"y":34.5,"rotation":90.0,"hide":true}));
    let reported = &body["updated"][0]["units"][0]["field_placements"]["Value"];
    for key in ["x", "y", "rotation", "hide"] {
        assert_eq!(reported[key], seen[key], "field_placements.Value.{key}");
    }
    assert_eq!(reported["drawn_orientation"], "vertical");
    let units = body["updated"][1]["units"].as_array().unwrap();
    assert_eq!(units.len(), 3);
    assert_eq!(
        units.iter().find(|u| u["unit"] == 2).unwrap()["field_placements"]["Value"]["x"],
        70.0
    );
    for unit in [1, 3] {
        assert_eq!(
            placement(&after, "U1", unit, "Value"),
            placement(ECC83, "U1", unit, "Value")
        );
    }
    let after_instances = extract_symbol_instances(&parse_sexp(&after).unwrap());
    assert_eq!(before.len(), after_instances.len());
    for original in before {
        let current = after_instances
            .iter()
            .find(|s| s.uuid == original.uuid)
            .unwrap();
        assert_eq!(
            (current.x, current.y, current.rotation, current.unit),
            (original.x, original.y, original.rotation, original.unit)
        );
        assert_eq!(
            (&current.reference, &current.value, &current.lib_id),
            (&original.reference, &original.value, &original.lib_id)
        );
    }
}

#[tokio::test]
async fn batch_field_placements_allow_later_value_dnp_and_distinct_units_on_same_part() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([
            {"reference":"U1","unit":1,"field_placements":{"Value":{"x":20}}},
            {"reference":"U1","unit":2,"field_placements":{"Value":{"y":30}}},
            {"reference":"U1","value":"Changed","dnp":true,"fields":{"Tolerance":"1%"}}
        ]),
    )
    .await;
    assert!(
        body["errors"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.as_str().unwrap().contains("Tolerance")),
        "{body}"
    );
    assert_eq!(body["updated_count"], 3);
    for entry in body["updated"].as_array().unwrap().iter().take(2) {
        for unit in entry["units"].as_array().unwrap() {
            assert_eq!(unit["fields"]["Value"], "Changed");
            assert_eq!(unit["dnp"], true);
        }
    }
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(placement(&after, "U1", 1, "Value")["x"], 20.0);
    assert_eq!(placement(&after, "U1", 2, "Value")["y"], 30.0);
}

#[tokio::test]
async fn batch_field_placements_report_local_refusals_and_keep_successful_siblings() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body=batch(&handler,&path,json!([
            {"reference":"U1","field_placements":{"Value":{"x":10}}},
            {"reference":"U1","unit":99,"field_placements":{"Value":{"y":10}}},
            {"reference":"R1","field_placements":{"NoSuchField":{"hide":true},"Value":{"rotation":90}}},
            {"reference":"R1","field_placements":{"Reference":{}}},
            {"reference":"NoSuchPart","field_placements":{"Value":{"hide":true}}},
            {"reference":"U1","unit":0,"value":"Must not change","dnp":true,"field_placements":{"Value":{"hide":true}}}
        ])).await;
    assert_eq!(body["updated_count"], 1, "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 6, "{body}");
    let after = std::fs::read_to_string(&path).unwrap();
    for unit in [1, 2, 3] {
        assert_eq!(
            placement(&after, "U1", unit, "Value"),
            placement(ECC83, "U1", unit, "Value")
        );
    }
    assert_eq!(placement(&after, "R1", 1, "Value")["rotation"], 90.0);
    let components = extract_symbol_instances(&parse_sexp(&after).unwrap());
    assert!(
        components
            .iter()
            .filter(|s| s.reference == "U1")
            .all(|s| s.value != "Must not change")
    );
}

#[tokio::test]
async fn batch_field_placements_rotate_hide_and_show_every_unit_without_selecting_one() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    for hide in [true, false] {
        let body = batch(
            &handler,
            &path,
            json!([{"reference":"U1","field_placements":{"Value":{"rotation":90,"hide":hide}}}]),
        )
        .await;
        assert_eq!(body["errors"], json!([]));
        let after = std::fs::read_to_string(&path).unwrap();
        for unit in [1, 2, 3] {
            let seen = placement(&after, "U1", unit, "Value");
            let old = placement(ECC83, "U1", unit, "Value");
            assert_eq!(seen["x"], old["x"]);
            assert_eq!(seen["y"], old["y"]);
            assert_eq!(seen["rotation"], 90.0);
            assert_eq!(seen["hide"], hide);
        }
    }
}

/// Hiding a field writes its token in a CRLF sheet's line ending, and showing
/// it again takes the whole CRLF back out: the sheet comes back byte for byte
/// (#1513).
#[tokio::test]
async fn batch_field_placements_hide_and_show_give_a_crlf_sheet_back() {
    use crate::test_support::{breaks_other_than_crlf, crlf};
    let (_dir, path) = fixture();
    let original = crlf(ECC83);
    std::fs::write(&path, &original).unwrap();
    let handler = handler().await;
    for hide in [true, false] {
        let body = batch(
            &handler,
            &path,
            json!([{"reference":"U1","field_placements":{"Value":{"hide":hide}}}]),
        )
        .await;
        assert_eq!(body["errors"], json!([]));
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(placement(&after, "U1", 1, "Value")["hide"], hide);
        assert_eq!(breaks_other_than_crlf(&after), 0, "hide={hide}");
    }
    assert!(std::fs::read_to_string(&path).unwrap() == original);
}

#[tokio::test]
async fn batch_field_placements_refuse_overlapping_assignments_without_losing_first() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body=batch(&handler,&path,json!([
            {"reference":"U1","field_placements":{"Value":{"hide":true}}},
            {"reference":"U1","unit":2,"field_placements":{"Value":{"x":100},"Reference":{"hide":true}}},
            {"reference":"R1","field_placements":{"Value":{"x":50}}}
        ])).await;
    assert_eq!(body["updated_count"], 2, "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        placement(&after, "U1", 2, "Value")["x"],
        placement(ECC83, "U1", 2, "Value")["x"]
    );
    assert_eq!(
        placement(&after, "U1", 2, "Reference"),
        placement(ECC83, "U1", 2, "Reference")
    );
    for unit in [1, 2, 3] {
        assert_eq!(placement(&after, "U1", unit, "Value")["hide"], true);
    }
}

#[tokio::test]
async fn batch_field_placements_and_single_tool_share_schemas_and_saved_results() {
    let batch_definition = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "batch_edit_schematic_components")
        .unwrap();
    let single = crate::tools::sch_components::tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|t| t.name == "edit_schematic_component")
        .unwrap();
    for field in ["unit", "field_placements", "style_from"] {
        assert_eq!(
            batch_definition.input_schema["properties"]["edits"]["items"]["properties"][field],
            single.input_schema["properties"][field]
        );
    }
    let (_a, first) = fixture();
    let (_b, second) = fixture();
    let handler = handler().await;
    let edit =
        json!({"reference":"R1","field_placements":{"Value":{"x":25,"rotation":90,"hide":true}}});
    batch(&handler, &first, json!([edit.clone()])).await;
    let (error, body) = served(&handler, &second, "edit_schematic_component", edit).await;
    assert!(!error, "{body}");
    assert_eq!(
        std::fs::read(first).unwrap(),
        std::fs::read(second).unwrap()
    );
}

#[tokio::test]
async fn style_from_copies_matching_fields_and_explicit_settings_win() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let single = "edit_schematic_component";
    let (error, body) = served(
        &handler,
        &path,
        single,
        json!({
            "reference":"R2", "fields":{"Note":"donor","Source only":"skip"},
            "field_placements":{
                "Reference":{"x":151,"y":122,"rotation":90,"hide":true,"size":1.5,"width":1.1,
                    "justify":{"horizontal":"left","vertical":"top"},"bold":true,"italic":true},
                "Value":{"size":2,"width":1.2,"bold":true,"italic":true,
                    "justify":{"horizontal":"right","vertical":"bottom"}},
                "Note":{"x":152,"y":129,"hide":false,"italic":true}
            }
        }),
    )
    .await;
    assert!(!error, "{body}");
    let before = std::fs::read_to_string(&path).unwrap();
    let (error, body) = served(
        &handler,
        &path,
        single,
        json!({
            "reference":"R1", "style_from":"R2", "new_reference":"R11", "value":"10k",
            "fields":{"Note":"target","Target only":"keep"},
            "field_placements":{
                "Reference":{"x":160,"italic":false,"justify":{"vertical":"bottom"}},
                "Value":{"y":87,"size":1.6,"bold":false,"rotation":0,"hide":true,
                    "justify":{"horizontal":"center"}}
            }
        }),
    )
    .await;
    assert!(!error, "{body}");
    let unit = &body["units"][0];
    let fields = &unit["fields"];
    assert_eq!(fields["Reference"], "R11", "{body}");
    assert_eq!(fields["Value"], "10k");
    assert_eq!(fields["Note"], "target");
    assert_eq!(fields["Target only"], "keep");
    assert!(fields.get("Source only").is_none());
    let placements = &unit["field_placements"];
    let reference = &placements["Reference"];
    assert_eq!(reference["x"], 160.0);
    assert_eq!(reference["y"], 90.09);
    assert_eq!(reference["rotation"], 90.0);
    assert_eq!(reference["hide"], false);
    assert_eq!(reference["size"], 1.5);
    assert_eq!(reference["width"], 1.1);
    assert_eq!(
        reference["justify"],
        json!({"horizontal":"left","vertical":"bottom"})
    );
    assert_eq!(reference["bold"], true);
    assert_eq!(reference["italic"], false);
    let value = &placements["Value"];
    assert_eq!(value["y"], 87.0);
    assert_eq!(value["size"], 1.6);
    assert_eq!(value["width"], 1.6);
    assert_eq!(
        value["justify"],
        json!({"horizontal":"center","vertical":"bottom"})
    );
    assert_eq!(value["bold"], false);
    assert_eq!(value["italic"], true);
    assert_eq!(value["rotation"], 0.0);
    assert_eq!(value["hide"], true);
    assert_eq!(placements["Note"]["italic"], true);
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        placement(&after, "R11", 1, "Note"),
        json!({"x":160.42,"y":83.09,"rotation":0.0,"hide":true})
    );
    let (start, end) = find_all_symbol_instance_blocks(&before, "R2")[0];
    assert!(after.contains(&before[start..end]));

    let (error, body) = served(
        &handler,
        &path,
        single,
        json!({
            "reference":"R11", "style_from":"R2", "remove_fields":["Note"],
            "field_placements":{"Target only":{"bold":true}}
        }),
    )
    .await;
    assert!(!error && body.get("errors").is_none(), "{body}");
    assert!(body["fields"].get("Note").is_none());
    assert_eq!(
        body["units"][0]["field_placements"]["Target only"]["bold"],
        true
    );
}

#[tokio::test]
async fn style_from_rename_writes_and_counts_only_the_bound_unit() {
    let (_dir, path) = fixture();
    let apart = copperpour_tool_api::test_support::with_a_unit_apart(ECC83);
    std::fs::write(&path, apart).unwrap();
    let handler = handler().await;
    let single = "edit_schematic_component";
    let (error, body) = served(&handler, &path, single, json!({
        "reference":"R2","fields":{"Note":"source"},"field_placements":{"Note":{"bold":true,"x":152}}
    })).await;
    assert!(!error, "{body}");
    let (error, body) = served(
        &handler,
        &path,
        single,
        json!({
            "reference":"U2","new_reference":"U1","style_from":"R2","fields":{"Note":"target"}
        }),
    )
    .await;
    assert!(!error && body.get("errors").is_none(), "{body}");
    let note = &body["units"][0]["field_placements"]["Note"];
    assert_eq!(note["x"], 154.54);
    assert_eq!(note["bold"], true);
    assert!(
        body["changes"]
            .as_array()
            .unwrap()
            .contains(&json!("Reference placement (1 unit(s))"))
    );
    let after = std::fs::read_to_string(path).unwrap();
    let units = find_all_symbol_instance_blocks(ECC83, "U1");
    for (start, end) in [units[0], units[2]] {
        assert!(after.contains(&ECC83[start..end]));
    }
}

#[tokio::test]
async fn style_from_uses_original_batch_source_and_selects_only_target_unit() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([
            {"reference":"R2","field_placements":{"Reference":{"x":111,"italic":true}}},
            {"reference":"U1","style_from":"R2","unit":2.0,"dnp":true}
        ]),
    )
    .await;
    assert_eq!(body["errors"], json!([]), "{body}");
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(placement(&after, "R2", 1, "Reference")["x"], 111.0);
    assert_eq!(placement(&after, "U1", 2, "Reference")["x"], 154.94);
    for unit in [1, 3] {
        assert_eq!(
            placement(&after, "U1", unit, "Reference"),
            placement(ECC83, "U1", unit, "Reference")
        );
    }
    for unit in body["updated"][1]["units"].as_array().unwrap() {
        assert_eq!(unit["dnp"], true);
        assert_eq!(unit["field_placements"]["Reference"]["italic"], false);
    }
}

/// The fixture README records the KiCad resave and SVG anchors. Displace
/// each twin first, so a no-op cannot match the expected coordinates.
#[tokio::test]
async fn style_from_carries_offsets_between_rotated_and_mirrored_twins() {
    const MIRRORS: &str =
        include_str!("../../../../copperpour-core/tests/fixtures/mirror_fields_kicad10.kicad_sch");
    let (_dir, path) = copperpour_tool_api::test_support::temp_file("mirror.kicad_sch", MIRRORS);
    let handler = handler().await;
    let moved = batch(
        &handler,
        &path,
        json!([
            {"reference":"U4","field_placements":{"Reference":{"x":111,"y":112}}},
            {"reference":"U2","field_placements":{"Reference":{"x":113,"y":114}}}
        ]),
    )
    .await;
    assert_eq!(moved["errors"], json!([]));
    let body = batch(
        &handler,
        &path,
        json!([
            {"reference":"U4","style_from":"U1"},
            {"reference":"U2","style_from":"U3"}
        ]),
    )
    .await;
    assert_eq!(body["errors"], json!([]), "{body}");
    let after = std::fs::read_to_string(&path).unwrap();
    for reference in ["U4", "U2"] {
        assert_eq!(
            placement(&after, reference, 1, "Reference"),
            placement(MIRRORS, reference, 1, "Reference")
        );
    }
    // Reverse the copy from a turned and mirrored source.
    let (error, body) = served(
        &handler,
        &path,
        "edit_schematic_component",
        json!({"reference":"D3","style_from":"U4"}),
    )
    .await;
    assert!(!error, "{body}");
    let text = &body["units"][0]["field_placements"]["Reference"];
    assert_eq!(text["x"], 96.52);
    assert_eq!(text["y"], 95.885);
}

#[tokio::test]
async fn batch_field_placements_unit_selects_text_while_dnp_reaches_every_unit() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([{"reference":"U1","unit":2,"dnp":true,"field_placements":{"Value":{"hide":true}}}]),
    )
    .await;
    assert_eq!(body["errors"], json!([]));
    assert_eq!(body["updated"][0]["dnp"], true);
    let after = std::fs::read_to_string(&path).unwrap();
    for unit in body["updated"][0]["units"].as_array().unwrap() {
        assert_eq!(unit["dnp"], true);
    }
    assert_eq!(placement(&after, "U1", 2, "Value")["hide"], true);
    for unit in [1, 3] {
        assert_eq!(
            placement(&after, "U1", unit, "Value"),
            placement(ECC83, "U1", unit, "Value")
        );
    }
}

#[tokio::test]
async fn batch_field_placements_invalid_unit_refuses_its_whole_entry_before_values_change() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body=batch(&handler,&path,json!([{"reference":"U1","unit":0,"value":"Must not land","dnp":true,"field_placements":{"Value":{"hide":true}}}])).await;
    assert_eq!(body["updated_count"], 0);
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(path).unwrap(), ECC83);
}

#[tokio::test]
async fn batch_field_placements_unit_does_not_scope_dnp_and_schema_refusals_do_not_write() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([{"reference":"U1","unit":2,"dnp":true}]),
    )
    .await;
    assert_eq!(body["updated_count"], 0);
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
    for edits in [
        json!([{"reference":"R1","field_placements":{"Value":{"x":"bad"}}}]),
        json!([{"reference":"R1","field_placements":{"Value":{"offest_x":10}}}]),
        json!([{"reference":"R1","unit":1.5,"field_placements":{"Value":{"hide":true}}}]),
    ] {
        let (error, body) = served(
            &handler,
            &path,
            "batch_edit_schematic_components",
            json!({"edits":edits}),
        )
        .await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
    }
}

#[tokio::test]
async fn batch_field_placements_can_place_a_custom_field_created_in_the_same_entry() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let (error,body)=served(&handler,&path,"batch_edit_schematic_components",json!({
            "create_missing":true,"edits":[{"reference":"U1","fields":{"Note":"a quoted \"note\""},"field_placements":{"Note":{"rotation":90,"hide":true}}}]
        })).await;
    assert!(!error, "{body}");
    assert_eq!(body["errors"], json!([]));
    assert_eq!(body["created_unit_copies"], 3);
    let after = std::fs::read_to_string(&path).unwrap();
    for unit in body["updated"][0]["units"].as_array().unwrap() {
        assert_eq!(unit["fields"]["Note"], "a quoted \"note\"");
        assert_eq!(unit["field_placements"]["Note"]["rotation"], 90.0);
        assert_eq!(unit["field_placements"]["Note"]["hide"], true);
        let number = unit["unit"].as_u64().unwrap() as u32;
        assert_eq!(placement(&after, "U1", number, "Note")["rotation"], 90.0);
    }
}

#[tokio::test]
async fn batch_field_placements_malformed_source_refuses_all_planned_siblings() {
    let (_dir, path) = fixture();
    // Deliberately corrupt one numeric token in a disposable native fixture
    // to exercise the existing malformed-placement refusal, not a new fixture.
    let (start, end) = find_all_symbol_instance_blocks(ECC83, "R1")[0];
    let value = start + ECC83[start..end].find("(property \"Value\"").unwrap();
    let at = value + ECC83[value..end].find("(at ").unwrap();
    let at_end = at + ECC83[at..end].find(')').unwrap() + 1;
    let broken = apply_edits(
        ECC83.to_owned(),
        vec![SexpEdit::replace(at, at_end, "(at bad 20 90)".to_owned())],
    );
    std::fs::write(&path, &broken).unwrap();
    let ctx = crate::tools::ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    let result = handle_batch_edit(
        &json!({"schematic":path,"edits":[
            {"reference":"U1","value":"Must not land"},
            {"reference":"R1","field_placements":{"Value":{"rotation":90}}}
        ]}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error, "{result:?}");
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("malformed_file"),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
}

#[tokio::test]
async fn batch_field_placements_normalises_rotation_through_served_dispatch() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let body = batch(
        &handler,
        &path,
        json!([
            {"reference": "R1", "field_placements": {"Value": {"rotation": 450}}},
            {"reference": "U1", "unit": 2, "field_placements": {"Value": {"rotation": -90}}}
        ]),
    )
    .await;
    assert_eq!(
        body["updated"][0]["units"][0]["field_placements"]["Value"]["rotation"],
        90.0
    );
    let u2 = body["updated"][1]["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["unit"] == 2)
        .unwrap();
    assert_eq!(u2["field_placements"]["Value"]["rotation"], 270.0);
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(placement(&after, "R1", 1, "Value")["rotation"], 90.0);
    assert_eq!(placement(&after, "U1", 2, "Value")["rotation"], 270.0);
}

#[tokio::test]
async fn batch_field_placements_refuse_a_bad_prospective_write_before_any_entry_lands() {
    let (_dir, path) = fixture();
    BATCH_PLACEMENT_PROSPECTIVE_FAULT.with(|fault| {
        *fault.borrow_mut() = Some(("(at 12.5 34.5 90)".into(), "(at 99 34.5 90)".into()))
    });
    let ctx = crate::tools::ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    let result = handle_batch_edit(
        &json!({"schematic":path,"edits":[
            {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90}}},
            {"reference":"U1","value":"Must not land"}
        ]}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(result.is_error, "{result:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
}

#[tokio::test]
#[ignore = "requires kicad-cli; only exports a disposable native fixture copy"]
async fn batch_field_placements_native_kicad_keeps_component_and_net_semantics() {
    let (_dir, path) = fixture();
    let handler = handler().await;
    let output = path.with_extension("net");
    let export = || {
        let result = std::process::Command::new(
            crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
        )
        .args(["sch", "export", "netlist", "--format", "kicadsexpr", "-o"])
        .arg(&output)
        .arg(&path)
        .output()
        .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        parse_sexp(&std::fs::read_to_string(&output).unwrap()).unwrap()
    };
    let before = export();
    let body=batch(&handler,&path,json!([
            {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90,"hide":true}}},
            {"reference":"U1","unit":2,"field_placements":{"Reference":{"x":70,"y":80,"rotation":180}}},
            {"reference":"U1","field_placements":{"Value":{"hide":true}}}
        ])).await;
    assert_eq!(body["errors"], json!([]));
    let after = export();
    for section in ["components", "libparts", "libraries", "nets"] {
        let original = before
            .find(section)
            .expect("native netlist section is present");
        let observed = after
            .find(section)
            .expect("edited netlist section is present");
        assert_eq!(original, observed, "{section}");
    }
    let svg_dir = path.parent().unwrap().join("svg");
    let result = std::process::Command::new(
        crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
    )
    .args(["sch", "export", "svg", "-o"])
    .arg(&svg_dir)
    .arg(&path)
    .output()
    .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(std::fs::read_dir(svg_dir).unwrap().any(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|ext| ext == "svg")
    }));
}

#[tokio::test]
async fn batch_field_placements_uncertain_readback_names_the_entries_already_written() {
    let (_dir, path) = fixture();
    BATCH_WRITE_FAULT.with(|fault| {
        *fault.borrow_mut() = Some(("(at 12.5 34.5 90)".into(), "(at 99 34.5 90)".into()))
    });
    // Direct call keeps the existing thread-local fault on this test's thread.
    let ctx = crate::tools::ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    );
    let result=handle_batch_edit(&json!({"schematic":path,"edits":[{"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90}}}]}),&ctx).await.unwrap();
    assert!(result.is_error, "{result:?}");
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!()
    };
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
    assert!(text.contains("R1"));
    assert!(text.contains("Entries in the write"));
    assert_eq!(
        placement(&std::fs::read_to_string(&path).unwrap(), "R1", 1, "Value")["x"],
        99.0
    );
}
