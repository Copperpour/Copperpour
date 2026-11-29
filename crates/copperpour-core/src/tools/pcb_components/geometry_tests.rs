use super::*;

#[cfg(test)]
mod field_placement_tests {
    use super::*;

    #[test]
    fn field_anchors_come_from_the_library_footprint() {
        // R_0603-style: Reference above the silk at -1.43, Value below at 1.43.
        let source = "(footprint \"R_0603\"
	(property \"Reference\" \"REF**\"
		(at 0 -1.43 0)
		(layer \"F.SilkS\")
	)
	(property \"Value\" \"R_0603\"
		(at 0 1.43 0)
		(layer \"F.Fab\")
	)
)";
        let placement = extract_field_placement(source);
        assert_eq!(placement.reference_at, Some((0.0, -1.43, 0.0)));
        assert_eq!(placement.value_at, Some((0.0, 1.43, 0.0)));
    }

    #[test]
    fn missing_fields_leave_defaults() {
        let placement = extract_field_placement("(footprint \"bare\")");
        assert_eq!(placement.reference_at, None);
        assert_eq!(placement.value_at, None);
    }
}

#[cfg(test)]
mod pad_net_shape_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    async fn pads_of(board: &str) -> serde_json::Value {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let result = handle_get_component_pads(
            &json!({ "board": path.to_str().unwrap(), "reference": "R1" }),
            &test_ctx(),
        )
        .await
        .expect("handler should succeed");
        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        serde_json::from_str(&body).unwrap()
    }

    fn board_with_pads(pads: &str) -> String {
        format!(
            "(kicad_pcb\n\t(version 20260206)\n\t(footprint \"TestPad\"\n\t\t(layer \"F.Cu\")\n\t\t(at 100 100)\n\
             \t\t(property \"Reference\" \"R1\" (at 0 0 0) (layer \"F.SilkS\"))\n{pads}\t)\n)\n"
        )
    }

    /// The reported bug: KiCad 10 puts the name at index 1, the old reader
    /// took index 2, and `.unwrap_or("")` turned that miss into a plausible
    /// empty string — so a fully connected pad looked exactly like an
    /// unconnected one.
    #[tokio::test]
    async fn kicad_10_pads_report_their_net_names() {
        let pads = pads_of(&board_with_pads(
            "\t\t(pad \"1\" smd rect (at -1 0) (size 1 1) (net \"GND\"))\n\
             \t\t(pad \"2\" smd rect (at 1 0) (size 1 1) (net \"VCC\"))\n",
        ))
        .await;
        assert_eq!(pads["pads"][0]["net"], json!("GND"));
        assert_eq!(pads["pads"][1]["net"], json!("VCC"));
    }

    #[tokio::test]
    async fn legacy_pads_still_report_their_net_names() {
        let pads = pads_of(&board_with_pads(
            "\t\t(pad \"1\" smd rect (at -1 0) (size 1 1) (net 1 \"GND\"))\n\
             \t\t(pad \"2\" smd rect (at 1 0) (size 1 1) (net 2 \"VCC\"))\n",
        ))
        .await;
        assert_eq!(pads["pads"][0]["net"], json!("GND"));
        assert_eq!(pads["pads"][1]["net"], json!("VCC"));
    }

    /// A pad with no net node is genuinely unconnected, and "" says so. This
    /// is the one case where the empty string is the right answer, which is
    /// why the unreadable case must not share it.
    #[tokio::test]
    async fn a_pad_with_no_net_node_reports_an_empty_name() {
        let pads = pads_of(&board_with_pads(
            "\t\t(pad \"1\" smd rect (at -1 0) (size 1 1))\n",
        ))
        .await;
        assert_eq!(pads["pads"][0]["net"], json!(""));
    }

    /// Present but unreadable is now loud. A bare `(net 1)` reference names no
    /// net, and null forces a caller to notice rather than concluding the pad
    /// is floating.
    #[tokio::test]
    async fn a_net_node_we_cannot_read_reports_null_not_empty() {
        let pads = pads_of(&board_with_pads(
            "\t\t(pad \"1\" smd rect (at -1 0) (size 1 1) (net 1))\n\
             \t\t(pad \"2\" smd rect (at 1 0) (size 1 1) (net))\n",
        ))
        .await;
        assert_eq!(pads["pads"][0]["net"], serde_json::Value::Null);
        assert_eq!(pads["pads"][1]["net"], serde_json::Value::Null);
    }

    /// The unconnected pseudo-net is named, and its name is empty — that is a
    /// real answer, not a failure, so it must not become null.
    #[tokio::test]
    async fn the_unconnected_pseudo_net_reports_an_empty_name() {
        let pads = pads_of(&board_with_pads(
            "\t\t(pad \"1\" smd rect (at -1 0) (size 1 1) (net 0 \"\"))\n",
        ))
        .await;
        assert_eq!(pads["pads"][0]["net"], json!(""));
    }
}

#[cfg(test)]
mod board_footprint_graphics_tests {
    use super::*;
    use serde_json::json;

    /// A malformed `points` is a caller mistake, so it must come back as a
    /// structured `invalid_argument` naming the field — not as an
    /// `anyhow`-flavoured handler error with the reason flattened into prose.
    /// The handler used to bubble `?` here, which is the class #194 tracks.
    #[test]
    fn a_malformed_points_argument_is_a_structured_invalid_argument() {
        let cases = [
            (json!("not an array"), "not an array"),
            (json!([{ "x": 1.0 }]), "point 0 has no numeric 'y'"),
            (json!([{ "y": 1.0 }]), "point 0 has no numeric 'x'"),
            (
                json!([{ "x": 0.0, "y": 0.0 }, { "x": 1.0, "y": "two" }]),
                "point 1 has no numeric 'y'",
            ),
        ];
        for (value, expected) in cases {
            let err = parse_points(&value).expect_err("must be refused");
            assert!(err.is_error, "{value} should be an error result");
            let text = format!("{:?}", err);
            assert!(
                text.contains("InvalidArgument") || text.contains("invalid_argument"),
                "must be structured, got: {text}"
            );
            assert!(
                text.contains(expected),
                "the message must say which point is wrong.\nwant: {expected}\ngot:  {text}"
            );
        }
    }

    #[test]
    fn well_formed_points_parse_in_order() {
        let points = parse_points(&json!([
            { "x": 0.0, "y": 0.0 },
            { "x": 2.5, "y": -1.5 },
            { "x": 2.5, "y": 2.5 }
        ]))
        .expect("valid");
        assert_eq!(points, vec![(0.0, 0.0), (2.5, -1.5), (2.5, 2.5)]);
    }

    /// An integer in JSON is a number; rejecting it would refuse
    /// `{"x": 0, "y": 0}`, which is what a caller writes for the origin.
    #[test]
    fn integer_coordinates_are_accepted() {
        assert_eq!(
            parse_points(&json!([{ "x": 0, "y": 0 }, { "x": 3, "y": 0 }, { "x": 3, "y": 3 }]))
                .expect("valid"),
            vec![(0.0, 0.0), (3.0, 0.0), (3.0, 3.0)]
        );
    }

    /// The two tools are registered, sit in `pcb_components`, and require the
    /// arguments the handlers read. A schema that drifts from its handler is
    /// the defect #217 was about, one layer up.
    #[test]
    fn both_board_graphics_tools_are_registered_with_the_arguments_they_read() {
        let tools = tools();
        for (name, required) in [
            ("list_board_footprint_graphics", vec!["board", "reference"]),
            (
                "edit_board_footprint_graphic",
                vec!["board", "reference", "uuid", "points"],
            ),
        ] {
            let def = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("{name} is not registered"));
            let got: Vec<&str> = def.input_schema["required"]
                .as_array()
                .unwrap_or_else(|| panic!("{name} declares no required list"))
                .iter()
                .filter_map(|v| v.as_str())
                .collect();
            assert_eq!(got, required, "{name} required arguments");
            for key in &required {
                assert!(
                    def.input_schema["properties"][key].is_object(),
                    "{name} requires '{key}' but does not declare it"
                );
            }
        }
    }
}

/// `place_component_array` declares `count_x` required and defaulted it to 1.
/// A caller who meant a 10x10 grid and mistyped the key got a single column of
/// real footprints committed to the live board over IPC, and `{"placed_count":
/// N}` back. The `count_x == 0` guard below it could never fire on that path
/// either, since the default was 1 (#218).
#[cfg(test)]
mod required_count_tests {
    use super::*;
    use serde_json::json;

    /// No IPC address configured, so any handler that reaches the IPC layer
    /// fails with the socket-path error — a different error therefore proves
    /// the handler refused before attempting anything.
    fn test_ctx_arc() -> std::sync::Arc<ToolContext> {
        std::sync::Arc::new(ToolContext::new(
            crate::tools::ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        ))
    }

    fn def(name: &str) -> ToolDef {
        tools()
            .into_iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is registered"))
    }

    fn error_of(result: &CallToolResult) -> serde_json::Value {
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        };
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
    }

    #[tokio::test]
    async fn place_component_array_refuses_a_missing_count_x() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("b.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb\n  (version 20250610)\n)\n").unwrap();

        let result = (def("place_component_array").handler)(
            &json!({
                "board": board.display().to_string(),
                "footprint": "Resistor_SMD:R_0402_1005Metric",
                "start_x": 10.0,
                "start_y": 10.0,
                "count_y": 10,
                "spacing_x": 2.0,
            }),
            test_ctx_arc(),
        )
        .await
        .expect("no anyhow");

        assert!(result.is_error, "a missing count_x must be refused");
        let parsed = error_of(&result);
        assert_eq!(parsed["error"]["kind"], "invalid_argument");
        assert_eq!(parsed["error"]["field"], "count_x");
    }

    /// The zero guard still applies to an argument that is present and zero —
    /// it was only ever unreachable via the default.
    #[tokio::test]
    async fn an_explicit_zero_count_is_still_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("b.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb\n  (version 20250610)\n)\n").unwrap();

        let result = (def("place_component_array").handler)(
            &json!({
                "board": board.display().to_string(),
                "footprint": "Resistor_SMD:R_0402_1005Metric",
                "start_x": 10.0, "start_y": 10.0,
                "count_x": 0, "count_y": 10, "spacing_x": 2.0,
            }),
            test_ctx_arc(),
        )
        .await
        .expect("no anyhow");
        assert!(result.is_error, "an explicit zero must still be rejected");
    }
}

#[cfg(test)]
mod off_axis_rotation_tests {
    use crate::tools::pcb_board::board_mock::{spawn_kicad_holding_items, ItemStore};
    use copperpour_ipc::builders::{self, pack_any};
    use copperpour_ipc::gen::kiapi;
    use kiapi::common::types::graphic_shape::Geometry;
    use prost::Message;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A courtyard rectangle as KiCad 10 sends it: `corner_radius` is always
    /// set, to 0 for square corners.
    fn courtyard(corner_radius_nm: i64) -> prost_types::Any {
        let mut rect = builders::board_rectangle("F.CrtYd", 0.05, 99.0, 99.0, 101.0, 101.0, false);
        if let Some(Geometry::Rectangle(r)) = rect
            .shape
            .as_mut()
            .and_then(|shape| shape.geometry.as_mut())
        {
            r.corner_radius = Some(kiapi::common::types::Distance {
                value_nm: corner_radius_nm,
            });
        }
        pack_any(&rect, "kiapi.board.types.BoardGraphicShape")
    }

    fn footprint(id: &str, reference: &str, items: Vec<prost_types::Any>) -> prost_types::Any {
        pack_any(
            &kiapi::board::types::FootprintInstance {
                id: Some(kiapi::common::types::Kiid {
                    value: id.to_string(),
                }),
                position: Some(builders::vec2(100.0, 100.0)),
                reference_field: Some(kiapi::board::types::Field {
                    text: Some(kiapi::board::types::BoardText {
                        text: Some(kiapi::common::types::Text {
                            text: reference.to_string(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                definition: Some(kiapi::board::types::Footprint {
                    items,
                    ..Default::default()
                }),
                ..Default::default()
            },
            "kiapi.board.types.FootprintInstance",
        )
    }

    #[tokio::test]
    async fn served_delete_refuses_ambiguous_or_unreadable_inventory_without_a_write() {
        use crate::tools::pcb_board::board_mock::board_document;
        use kiapi::common::{commands, types};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        let original = b"(kicad_pcb (version 20260206))";
        std::fs::write(&board, original).unwrap();
        let target = footprint("target-kiid", "R1", vec![]);
        for (items, wrong_board, status, reason) in [
            (vec![], false, types::ItemRequestStatus::IrsOk, "not found"),
            (
                vec![target.clone(), footprint("other-kiid", "R1", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "ambiguous",
            ),
            (
                vec![target.clone(), footprint("other-kiid", "", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "unreadable reference",
            ),
            (
                vec![target.clone(), footprint("", "R2", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "no readable KIID",
            ),
            (
                vec![target.clone(), footprint("target-kiid", "R2", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "duplicate KIID",
            ),
            (
                vec![target.clone()],
                true,
                types::ItemRequestStatus::IrsOk,
                "different board",
            ),
            (
                vec![target.clone()],
                false,
                types::ItemRequestStatus::IrsDocumentNotFound,
                "IRS_DOCUMENT_NOT_FOUND",
            ),
        ] {
            let store = Arc::new(Mutex::new(ItemStore {
                items,
                ..Default::default()
            }));
            let wrong_document =
                board_document(&dir.path().join("other.kicad_pcb").to_string_lossy());
            let server = spawn_kicad_holding_items(
                &board,
                vec![],
                store.clone(),
                |_| {},
                move |command, held| {
                    command.type_url.ends_with("GetItems").then(|| {
                        pack_any(
                            &commands::GetItemsResponse {
                                header: wrong_board.then(|| types::ItemHeader {
                                    document: Some(wrong_document.clone()),
                                    ..Default::default()
                                }),
                                status: status as i32,
                                items: held.items.clone(),
                            },
                            "kiapi.common.commands.GetItemsResponse",
                        )
                    })
                },
            );
            let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
                ipc_address: server.address().to_string(),
                eager_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let result = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "delete_component", "arguments": {
                        "board": board, "reference": "R1"
                    }}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(store.lock().unwrap().deletes, 0, "{reason}: {body}");
            assert_eq!(result["isError"], true, "{reason}: {body}");
            assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
            assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
            if status != types::ItemRequestStatus::IrsOk {
                assert_eq!(body["recovery"]["evidence"]["status"], reason, "{body}");
            }
            assert_eq!(std::fs::read(&board).unwrap(), original);
        }
    }

    #[tokio::test]
    async fn served_move_reports_uncertainty_when_kiid_stays_at_the_old_anchor() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        let original = b"(kicad_pcb (version 20260206))";
        std::fs::write(&board, original).unwrap();
        let fixed = footprint("target-kiid", "R1", vec![]);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![fixed.clone()],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            move |item| *item = fixed.clone(),
            |_, _| None,
        );
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reply = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "move_component", "arguments": {
                    "board": board, "reference": "R1", "x": 120.0, "y": 130.0
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("target-kiid") && reason.contains("target.kicad_pcb"),
            "{body}"
        );
        assert_eq!(store.lock().unwrap().updates, 1);
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }

    /// Serves the issue's batch, Y1 at -45° and U1 at 45°, to a KiCad
    /// holding Y1 with a courtyard of `corner_radius_nm` and U1 with none.
    async fn served_placements(corner_radius_nm: i64) -> (bool, String, Arc<Mutex<ItemStore>>) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![
                footprint("y1", "Y1", vec![courtyard(corner_radius_nm)]),
                footprint("u1", "U1", vec![]),
            ],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 224,
                "method": "tools/call",
                "params": {
                    "name": "set_component_placements",
                    "arguments": {
                        "board": board.to_string_lossy(),
                        "placements": [
                            {"reference": "Y1", "x": 100.0, "y": 100.0, "rotation": -45.0},
                            {"reference": "U1", "x": 100.0, "y": 100.0, "rotation": 45.0}
                        ]
                    }
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        (
            result["isError"] == json!(true),
            result["content"][0]["text"].as_str().unwrap().to_string(),
            store,
        )
    }

    fn held_shape(store: &ItemStore) -> Option<Geometry> {
        let fp = kiapi::board::types::FootprintInstance::decode(store.items[0].value.as_slice())
            .unwrap();
        let item = &fp.definition.unwrap().items[0];
        kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
            .unwrap()
            .shape
            .unwrap()
            .geometry
    }

    /// #224: a square-cornered rectangle rotates off-axis as a polygon, and
    /// the rest of the batch lands with it.
    #[tokio::test]
    async fn square_cornered_rectangle_rotates_off_axis_in_a_batch() {
        let (is_error, text, store) = served_placements(0).await;

        assert!(!is_error, "{text}");
        let held = store.lock().unwrap();
        assert_eq!(held.updates, 1);
        let shape = held_shape(&held);
        assert!(matches!(shape, Some(Geometry::Polygon(_))), "{shape:?}");
        let response: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(response["placements"][0]["rotation"], -45.0, "{response}");
        assert_eq!(response["placements"][1]["rotation"], 45.0, "{response}");
    }

    /// #224: a really rounded rectangle is still refused, the refusal names
    /// the footprint and the layer, and nothing in the batch is applied.
    #[tokio::test]
    async fn rounded_rectangle_refusal_names_the_part_and_applies_nothing() {
        let (is_error, text, store) = served_placements(250_000).await;

        assert!(is_error, "{text}");
        assert!(text.contains("'Y1'") && text.contains("F.CrtYd"), "{text}");
        let held = store.lock().unwrap();
        assert_eq!(held.updates, 0, "no footprint may be updated");
        assert!(matches!(held_shape(&held), Some(Geometry::Rectangle(_))));
    }
}
