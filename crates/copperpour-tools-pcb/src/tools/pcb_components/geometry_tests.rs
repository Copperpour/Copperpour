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

    use copperpour_tool_api::test_support::test_ctx;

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
    use copperpour_ipc::builders::{any_is, pack_any};
    use copperpour_ipc::proto::kiapi;
    use kiapi::common::types::{PolyLine, graphic_shape::Geometry};
    use prost::Message;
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
        let tools = tools::<crate::tools::Standalone>();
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

    /// A KiCad holding U1 at (10, 20) mm turned 90 degrees, with one silkscreen
    /// triangle in the absolute board coordinates KiCad sends it in: the
    /// footprint-local points (2, 0), (2, 1) and (3, 0).
    fn kicad_holding_turned_u1(board: &std::path::Path) -> crate::test_support::MockIpcServer {
        let shape = copperpour_ipc::builders::board_polygon(
            "F.SilkS",
            0.12,
            true,
            &[vec![(10.0, 18.0), (11.0, 18.0), (10.0, 17.0)]],
        );
        kicad_holding_u1_with(board, vec![shape])
    }

    /// A KiCad holding U1 at (10, 20) mm turned 90 degrees, with `shapes`.
    fn kicad_holding_u1_with(
        board: &std::path::Path,
        shapes: Vec<kiapi::board::types::BoardGraphicShape>,
    ) -> crate::test_support::MockIpcServer {
        let footprint = kiapi::board::types::FootprintInstance {
            position: Some(copperpour_ipc::builders::vec2(10.0, 20.0)),
            orientation: Some(kiapi::common::types::Angle {
                value_degrees: 90.0,
            }),
            reference_field: Some(kiapi::board::types::Field {
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: "U1".to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint {
                items: shapes
                    .iter()
                    .map(|shape| pack_any(shape, "kiapi.board.types.BoardGraphicShape"))
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(board, move |command| {
            command.type_url.ends_with("GetItems").then(|| {
                pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: vec![pack_any(&footprint, "kiapi.board.types.FootprintInstance")],
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )
            })
        })
    }

    /// Call `list_board_footprint_graphics` for U1 through the served
    /// `tools/call` boundary, issue capture on in a store of its own, and
    /// return the reply body and how many issue reports it captured.
    async fn list_u1_graphics(
        ipc_address: &str,
        arguments: serde_json::Value,
    ) -> (serde_json::Value, usize) {
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: ipc_address.to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "list_board_footprint_graphics", "arguments": arguments}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let captured = reporter.captured().len();
        (
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap(),
            captured,
        )
    }

    /// `coordinates: "board"` lists a turned footprint's graphic where it
    /// stands on the board, as KiCad holds it; the default, and `footprint`
    /// named, still list it in the footprint's own frame.
    #[tokio::test]
    async fn board_coordinates_list_the_points_as_kicad_holds_them() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("graphic.kicad_pcb");
        // A bare board KiCad never writes: it only names the board KiCad holds.
        std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
        let server = kicad_holding_turned_u1(&board);

        let points = |body: &serde_json::Value| -> Vec<(f64, f64)> {
            body["graphics"][0]["points"]
                .as_array()
                .unwrap_or_else(|| panic!("{body:#}"))
                .iter()
                .map(|p| (p["x"].as_f64().unwrap(), p["y"].as_f64().unwrap()))
                .collect()
        };
        let close = |got: Vec<(f64, f64)>, want: [(f64, f64); 3]| {
            assert_eq!(got.len(), 3, "{got:?}");
            for ((gx, gy), (wx, wy)) in got.into_iter().zip(want) {
                assert!(
                    (gx - wx).abs() < 1e-6 && (gy - wy).abs() < 1e-6,
                    "{gx} {gy}"
                );
            }
        };

        let (on_board, _) = list_u1_graphics(
            server.address(),
            json!({ "board": board, "reference": "U1", "coordinates": "board" }),
        )
        .await;
        assert_eq!(on_board["coordinates"], "board", "{on_board:#}");
        assert_eq!(on_board["sources"]["graphics"], "ipc", "{on_board:#}");
        assert_eq!(
            on_board["source_evidence"]["board_state"], "ipc",
            "{on_board:#}"
        );
        close(
            points(&on_board),
            [(10.0, 18.0), (11.0, 18.0), (10.0, 17.0)],
        );

        let (local, _) = list_u1_graphics(
            server.address(),
            json!({ "board": board, "reference": "U1" }),
        )
        .await;
        assert_eq!(local["coordinates"], "footprint", "{local:#}");
        close(points(&local), [(2.0, 0.0), (2.0, 1.0), (3.0, 0.0)]);

        let (named, _) = list_u1_graphics(
            server.address(),
            json!({ "board": board, "reference": "U1", "coordinates": "footprint" }),
        )
        .await;
        assert_eq!(named["coordinates"], "footprint", "{named:#}");
        close(points(&named), [(2.0, 0.0), (2.0, 1.0), (3.0, 0.0)]);
    }

    /// #1187: copper whose solder mask is open lists `solder_mask: true`, and
    /// its own margin when it has one; other graphics list neither key, nor
    /// does a shape off F.Cu and B.Cu that still holds the flag. The
    /// shapes carry the mask as `PCB_SHAPE::Serialize` sends it (KiCad
    /// 10.0.7+, `pcbnew/pcb_shape.cpp`): only when it is open, with the margin
    /// only when the shape sets its own.
    #[tokio::test]
    async fn masked_copper_lists_its_mask_and_own_margin() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("graphic.kicad_pcb");
        // A bare board KiCad never writes: it only names the board KiCad holds.
        std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
        // `expose`: the `solder_mask` sent, if any, with its `expose_copper`.
        let square = |layer: &str, margin_nm: Option<i64>, expose: Option<bool>| {
            let mut shape = copperpour_ipc::builders::board_polygon(
                layer,
                0.0,
                true,
                &[vec![(10.0, 18.0), (11.0, 18.0), (11.0, 17.0), (10.0, 17.0)]],
            );
            shape.solder_mask =
                expose.map(|expose_copper| kiapi::board::types::SolderMaskOverrides {
                    solder_mask_margin: margin_nm
                        .map(|value_nm| kiapi::common::types::Distance { value_nm }),
                    expose_copper,
                });
            shape
        };
        let server = kicad_holding_u1_with(
            &board,
            vec![
                square("F.Cu", Some(50_000), Some(true)),
                square("B.Cu", None, Some(true)),
                square("F.Cu", None, None),
                // KiCad never sends this; its `Deserialize` reads it as closed.
                square("B.Cu", Some(10_000), Some(false)),
                // A masked shape moved off outer copper: `SetLayer` keeps the
                // flag and `Serialize` sends it, but `GetLayerSet` opens no
                // mask there.
                square("In1.Cu", Some(30_000), Some(true)),
                square("F.SilkS", None, Some(true)),
            ],
        );

        let (body, _) = list_u1_graphics(
            server.address(),
            json!({ "board": board, "reference": "U1" }),
        )
        .await;

        let graphics = body["graphics"]
            .as_array()
            .unwrap_or_else(|| panic!("{body:#}"));
        assert_eq!(graphics.len(), 6, "{body:#}");
        assert_eq!(graphics[0]["layer"], "F.Cu", "{body:#}");
        assert_eq!(graphics[0]["solder_mask"], true, "{body:#}");
        assert_eq!(graphics[0]["solder_mask_margin_mm"], 0.05, "{body:#}");
        assert_eq!(graphics[1]["layer"], "B.Cu", "{body:#}");
        assert_eq!(graphics[1]["solder_mask"], true, "{body:#}");
        assert!(
            graphics[1].get("solder_mask_margin_mm").is_none(),
            "{body:#}"
        );
        assert!(graphics[2].get("solder_mask").is_none(), "{body:#}");
        assert!(
            graphics[2].get("solder_mask_margin_mm").is_none(),
            "{body:#}"
        );
        for off_outer_copper in &graphics[3..] {
            assert!(off_outer_copper.get("solder_mask").is_none(), "{body:#}");
            assert!(
                off_outer_copper.get("solder_mask_margin_mm").is_none(),
                "{body:#}"
            );
        }
        assert_eq!(graphics[4]["layer"], "In1.Cu", "{body:#}");
    }

    /// An unknown `coordinates` is the caller's mistake: it is refused as an
    /// `invalid_argument` on that field before KiCad is asked anything, and
    /// captures no issue report; the handler refuses one as well when it is
    /// called past the schema.
    #[tokio::test]
    async fn an_unknown_coordinates_value_is_refused_before_kicad_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("graphic.kicad_pcb");
        // A bare board KiCad never writes: it only names the board KiCad holds.
        std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        let server = crate::test_support::MockIpcServer::spawn("graphics-coordinates", move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsNotReady as i32,
                    error_message: "KiCad is not ready".to_string(),
                }),
                header: None,
                message: None,
            }
        });

        let (body, captured) = list_u1_graphics(
            server.address(),
            json!({ "board": board, "reference": "U1", "coordinates": "absolute" }),
        )
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], "coordinates", "{body:#}");
        assert!(body.to_string().contains("is not one of"), "{body:#}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(captured, 0, "{body:#}");

        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig {
                ipc_address: server.address().to_string(),
                ..Default::default()
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let result = handle_list_board_footprint_graphics(
            &json!({ "board": board, "reference": "U1", "coordinates": 5 }),
            &ctx,
        )
        .await
        .unwrap();
        let body: serde_json::Value = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
            other => panic!("expected text content, got {other:?}"),
        };
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], "coordinates", "{body:#}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    const GRAPHIC: &str = "5c0f5c5e-6f7e-4f3a-9d43-1289aa000001";

    /// A KiCad holding U1, placed at (10, 20) mm with a three-point silkscreen
    /// polygon. `store` does to each outline an `UpdateItems` sends what KiCad
    /// does before keeping it, and only `GetItems` shows what it kept. With
    /// `lose_readback`, U1 is listed without its graphics once the update is
    /// kept.
    fn kicad_holding_u1(
        board: &std::path::Path,
        store: fn(&mut PolyLine),
        lose_readback: bool,
    ) -> crate::test_support::MockIpcServer {
        let mut shape = copperpour_ipc::builders::board_polygon(
            "F.SilkS",
            0.12,
            true,
            &[vec![(10.0, 20.0), (11.0, 20.0), (11.0, 21.0)]],
        );
        shape.id = Some(kiapi::common::types::Kiid {
            value: GRAPHIC.to_string(),
        });
        let footprint = kiapi::board::types::FootprintInstance {
            position: Some(copperpour_ipc::builders::vec2(10.0, 20.0)),
            reference_field: Some(kiapi::board::types::Field {
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: "U1".to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint {
                items: vec![pack_any(&shape, "kiapi.board.types.BoardGraphicShape")],
                ..Default::default()
            }),
            ..Default::default()
        };
        let held = std::sync::Mutex::new((footprint, false));
        crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(board, move |command| {
            let mut held = held.lock().unwrap();
            if command.type_url.ends_with("GetItems") {
                let mut listed = held.0.clone();
                if lose_readback && held.1 {
                    listed.definition.as_mut().unwrap().items.clear();
                }
                return Some(pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: vec![pack_any(&listed, "kiapi.board.types.FootprintInstance")],
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if !command.type_url.ends_with("UpdateItems") {
                return None;
            }
            let request =
                kiapi::common::commands::UpdateItems::decode(command.value.as_slice()).unwrap();
            let mut footprint =
                kiapi::board::types::FootprintInstance::decode(request.items[0].value.as_slice())
                    .unwrap();
            for item in &mut footprint.definition.as_mut().unwrap().items {
                if !any_is(item, "kiapi.board.types.BoardGraphicShape") {
                    continue;
                }
                let mut shape =
                    kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
                if let Some(Geometry::Polygon(set)) =
                    shape.shape.as_mut().and_then(|s| s.geometry.as_mut())
                {
                    set.polygons
                        .iter_mut()
                        .for_each(|polygon| store(polygon.outline.as_mut().unwrap()));
                }
                *item = pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
            }
            *held = (footprint, true);
            Some(pack_any(
                &kiapi::common::commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items: vec![kiapi::common::commands::ItemUpdateResult {
                        status: Some(kiapi::common::commands::ItemStatus {
                            code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(request.items[0].clone()),
                    }],
                },
                "kiapi.common.commands.UpdateItemsResponse",
            ))
        })
    }

    /// KiCad 10.0.8's `UnpackPolyLine` closes a closed outline with
    /// `SHAPE_LINE_CHAIN::SetClosed`, which drops a last point that repeats the
    /// first; an open outline keeps it (#949).
    fn as_kicad_keeps(outline: &mut PolyLine) {
        if outline.closed && outline.nodes.first() == outline.nodes.last() {
            outline.nodes.pop();
        }
    }

    /// A KiCad that drops a repeated last point however the outline is sent.
    fn dropping_the_closing_point(outline: &mut PolyLine) {
        if outline.nodes.first() == outline.nodes.last() {
            outline.nodes.pop();
        }
    }

    /// Send U1's polygon four points, the fourth repeating the first, as the
    /// #1289 report did, through the served `tools/call` boundary.
    async fn edit_triangle(
        store: fn(&mut PolyLine),
        lose_readback: bool,
    ) -> (bool, serde_json::Value, usize) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("graphic.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb\n  (version 20260206)\n)\n").unwrap();
        let server = kicad_holding_u1(&board, store, lose_readback);
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1289, "method": "tools/call",
                "params": {"name": "edit_board_footprint_graphic", "arguments": {
                    "board": board, "reference": "U1", "uuid": GRAPHIC,
                    "points": [
                        {"x": 0, "y": 0}, {"x": 2, "y": 0}, {"x": 2, "y": 2}, {"x": 0, "y": 0}
                    ]
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let reports = reporter.captured().len();
        let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        (response["isError"] == json!(true), body, reports)
    }

    /// #1289: the repeated closing point goes out on an open outline, so
    /// KiCad keeps all four points, and the reply says DRC sees it after a
    /// reopen, as placement's does.
    #[tokio::test]
    async fn a_repeated_closing_point_is_kept_and_noted() {
        let (is_error, body, reports) = edit_triangle(as_kicad_keeps, false).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["points"], 4, "{body:#}");
        let diagnostics = body["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{body:#}");
        assert_eq!(
            diagnostics[0]["code"],
            "lib_footprint_mismatch_until_reopen"
        );
        assert_eq!(diagnostics[0]["reference"], "U1");
        assert_eq!(reports, 0);
    }

    /// #1289: the count is the one KiCad stored, not the one sent.
    #[tokio::test]
    async fn the_reply_counts_the_points_kicad_stored() {
        let (is_error, body, reports) = edit_triangle(dropping_the_closing_point, false).await;
        assert!(!is_error, "{body:#}");
        assert_eq!(body["points"], 3, "{body:#}");
        assert!(body.get("diagnostics").is_none(), "{body:#}");
        assert_eq!(reports, 0);
    }

    /// KiCad kept the edit, so a readback that fails is an uncertain outcome,
    /// never a success, and stays reportable.
    #[tokio::test]
    async fn a_failed_readback_is_an_uncertain_outcome() {
        let (is_error, body, reports) = edit_triangle(as_kicad_keeps, true).await;
        assert!(is_error, "{body:#}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body:#}"
        );
        assert_eq!(body["error"]["operation"], "edit_board_footprint_graphic");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("KiCad accepted the new outline, but reading graphic")
                && message.contains("KiCad no longer lists the graphic")
                && message.contains("Call list_board_footprint_graphics before retrying."),
            "{body:#}"
        );
        assert_eq!(reports, 1);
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
    use copperpour_tool_api::test_support::test_ctx_arc;

    fn def(name: &str) -> ToolDef {
        tools()
            .into_iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is registered"))
    }

    use copperpour_tool_api::test_support::result_json as error_of;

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
    use crate::tools::pcb_board::board_mock::{
        ItemStore, item_responder, spawn_kicad_holding_board_with_reply_override,
        spawn_kicad_holding_items,
    };
    use copperpour_ipc::builders::{self, pack_any};
    use copperpour_ipc::proto::kiapi;
    use kiapi::common::types::graphic_shape::Geometry;
    use prost::Message;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    /// KiCad's own save of a board with R1 and R2.
    const TWO_RESISTORS: &str =
        include_str!("../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    const R1_UUID: &str = "11111111-1111-4111-8111-111111111111";
    const R2_UUID: &str = "22222222-2222-4222-8222-222222222222";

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
        for (items, wrong_board, status, reason, kind) in [
            (
                vec![],
                false,
                types::ItemRequestStatus::IrsOk,
                "not found",
                "invalid_argument",
            ),
            (
                vec![target.clone(), footprint("other-kiid", "R1", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "ambiguous",
                "invalid_argument",
            ),
            (
                vec![target.clone(), footprint("", "R2", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "no readable KIID",
                "plan_blocked",
            ),
            (
                vec![target.clone(), footprint("target-kiid", "R2", vec![])],
                false,
                types::ItemRequestStatus::IrsOk,
                "duplicate KIID",
                "plan_blocked",
            ),
            (
                vec![target.clone()],
                true,
                types::ItemRequestStatus::IrsOk,
                "different board",
                "plan_blocked",
            ),
            (
                vec![target.clone()],
                false,
                types::ItemRequestStatus::IrsDocumentNotFound,
                "IRS_DOCUMENT_NOT_FOUND",
                "plan_blocked",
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
            let handler = crate::test_handler(crate::tools::ServerConfig {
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
            assert_eq!(body["error"]["kind"], kind, "{reason}: {body}");
            match kind {
                "invalid_argument" => assert_eq!(body["error"]["field"], "reference", "{body}"),
                _ => assert_eq!(body["error"]["operation"], "delete_component", "{body}"),
            }
            assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
            assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
            if status != types::ItemRequestStatus::IrsOk {
                assert_eq!(body["recovery"]["evidence"]["status"], reason, "{body}");
            }
            assert_eq!(std::fs::read(&board).unwrap(), original);
        }
    }

    /// A footprint with an empty reference neither blocks the delete of another
    /// one nor is deleted with it (#1881).
    #[tokio::test]
    async fn served_delete_leaves_an_unreferenced_footprint_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
        let unreferenced = footprint("logo-kiid", "", vec![]);
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![unreferenced.clone(), footprint("target-kiid", "R1", vec![])],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        // The empty reference first: it must not pick the unreferenced one.
        for (reference, is_error) in [("", true), ("R1", false)] {
            let arguments = json!({ "board": board, "reference": reference });
            let result =
                crate::test_support::served_call(&handler, "delete_component", arguments).await;
            let body = crate::test_support::result_json(&result);
            assert_eq!(result.is_error, is_error, "{reference:?}: {body}");
        }
        assert_eq!(store.lock().unwrap().items, [unreferenced]);
    }

    /// The served tool's reply when KiCad answers the delete of the one `R1` it
    /// holds with `answer`, or refuses the command with a status, and keeps R1.
    async fn served_delete_answered_with(
        answer: Result<kiapi::common::commands::DeleteItemsResponse, kiapi::common::ApiStatusCode>,
    ) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![footprint("target-kiid", "R1", vec![])],
            ..Default::default()
        }));
        let held = store.clone();
        let server = spawn_kicad_holding_board_with_reply_override(
            &board,
            vec![],
            move |command| {
                command.type_url.ends_with("DeleteItems").then(|| {
                    held.lock().unwrap().deletes += 1;
                    let status = answer.as_ref().err().copied();
                    kiapi::common::ApiResponse {
                        header: None,
                        status: Some(kiapi::common::ApiResponseStatus {
                            status: status.unwrap_or(kiapi::common::ApiStatusCode::AsOk) as i32,
                            error_message: String::new(),
                        }),
                        message: answer.as_ref().ok().map(|answer| {
                            pack_any(answer, "kiapi.common.commands.DeleteItemsResponse")
                        }),
                    }
                })
            },
            item_responder(vec![], store.clone(), |_| {}, |_, _| None),
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1779, "method": "tools/call",
                "params": { "name": "delete_component", "arguments": {
                    "board": board, "reference": "R1"
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(store.lock().unwrap().deletes, 1);
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// #1779: an answer that names the footprint as not deleted is a typed
    /// refusal, and one that does not say what happened is an unknown outcome.
    #[tokio::test]
    async fn served_delete_types_what_kicad_answered() {
        use kiapi::common::{ApiStatusCode, commands, types};
        use types::ItemRequestStatus::{IrsDocumentNotFound, IrsOk, IrsUnknown};

        let answer = |request: types::ItemRequestStatus,
                      item: Option<(&str, commands::ItemDeletionStatus)>| {
            Ok(commands::DeleteItemsResponse {
                header: None,
                status: request as i32,
                deleted_items: item
                    .map(|(id, status)| commands::ItemDeletionResult {
                        id: Some(types::Kiid { value: id.into() }),
                        status: status as i32,
                    })
                    .into_iter()
                    .collect(),
            })
        };
        use commands::ItemDeletionStatus::{IdsImmutable, IdsNonexistent, IdsOk, IdsUnknown};
        for (answer, kind, outcome, reason) in [
            (
                answer(IrsOk, Some(("target-kiid", IdsNonexistent))),
                "stale_target",
                "none",
                "IDS_NONEXISTENT",
            ),
            (
                answer(IrsOk, Some(("target-kiid", IdsImmutable))),
                "plan_blocked",
                "none",
                "IDS_IMMUTABLE",
            ),
            (
                answer(IrsDocumentNotFound, None),
                "plan_blocked",
                "none",
                "IRS_DOCUMENT_NOT_FOUND",
            ),
            (
                answer(IrsUnknown, None),
                "ipc_outcome_unknown",
                "unknown",
                "IRS_UNKNOWN",
            ),
            (
                answer(IrsOk, Some(("target-kiid", IdsUnknown))),
                "ipc_outcome_unknown",
                "unknown",
                "IDS_UNKNOWN",
            ),
            (
                answer(IrsOk, Some(("other-kiid", IdsOk))),
                "ipc_outcome_unknown",
                "unknown",
                "unexpected item",
            ),
            (
                Err(ApiStatusCode::AsUnhandled),
                "plan_blocked",
                "none",
                "AS_UNHANDLED",
            ),
            // KiCad may have deleted it before it timed out.
            (
                Err(ApiStatusCode::AsTimeout),
                "handler_error",
                "unknown",
                "AS_TIMEOUT",
            ),
        ] {
            let body = served_delete_answered_with(answer).await;
            assert_eq!(body["error"]["kind"], kind, "{reason}: {body}");
            assert_eq!(
                body["recovery"]["mutation_outcome"], outcome,
                "{reason}: {body}"
            );
            assert_eq!(body["recovery"]["retry_safe"], false, "{reason}: {body}");
            assert!(body["message"].as_str().unwrap().contains(reason), "{body}");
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
        let handler = crate::test_handler(crate::tools::ServerConfig {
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
        let handler = crate::test_handler(crate::tools::ServerConfig {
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

    /// Calls of the tools that pick the footprints they change by reference,
    /// each with an empty one, and the argument at fault.
    fn unnamed_writes(board: &std::path::Path) -> Vec<(&'static str, &'static str, Value)> {
        let mut calls = Vec::new();
        for dry_run in [true, false] {
            for (tool, field, mut arguments) in [
                (
                    "move_component",
                    "reference",
                    json!({ "x": 90.0, "y": 90.0 }),
                ),
                ("rotate_component", "reference", json!({ "rotation": 90.0 })),
                ("flip_component", "reference", json!({ "layer": "B.Cu" })),
                (
                    "align_components",
                    "references[1]",
                    json!({ "references": ["R2", ""], "axis": "x", "value": 90.0 }),
                ),
                (
                    "place_decoupling_caps",
                    "ic_reference",
                    json!({ "ic_reference": "", "capacitor_references": ["R2"] }),
                ),
                (
                    "place_decoupling_caps",
                    "capacitor_references[1]",
                    json!({ "ic_reference": "R2", "capacitor_references": ["R2", ""] }),
                ),
                (
                    "refine_placement_force_directed",
                    "references[1]",
                    json!({ "references": ["R2", ""], "max_displacement_mm": 50.0 }),
                ),
            ] {
                arguments["board"] = json!(board);
                arguments["dry_run"] = json!(dry_run);
                if field == "reference" {
                    arguments["reference"] = json!("");
                }
                calls.push((tool, field, arguments));
            }
        }
        for tool in ["duplicate_component", "delete_component"] {
            let mut arguments = json!({ "board": board, "reference": "" });
            if tool == "duplicate_component" {
                arguments["new_reference"] = json!("R9");
                arguments["x"] = json!(90.0);
                arguments["y"] = json!(90.0);
            }
            calls.push((tool, "reference", arguments));
        }
        calls.push((
            "plan_bga_fanout",
            "reference",
            json!({ "board": board, "reference": "", "apply": true }),
        ));
        calls
    }

    /// #1926: an empty `reference` picked the first footprint without one.
    /// With its `kiid`, `flip_component` still reaches that footprint.
    #[tokio::test]
    async fn an_empty_reference_names_no_footprint_on_a_live_board() {
        use crate::test_support::{ok_json, result_json, served_call};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, TWO_RESISTORS).unwrap();
        let items = vec![
            footprint("logo", "", vec![]),
            footprint("hole", "", vec![]),
            footprint("r2", "R2", vec![]),
        ];
        let store = Arc::new(Mutex::new(ItemStore {
            items: items.clone(),
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();

        for (tool, field, arguments) in unnamed_writes(&board) {
            let result = served_call(&handler, tool, arguments).await;
            let body = result_json(&result);
            assert!(result.is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], field, "{tool}: {body}");
            assert_eq!(
                body["error"]["reason"], "must not be empty",
                "{tool}: {body}"
            );
            let held = store.lock().unwrap();
            assert_eq!(held.items, items, "{tool}");
            assert_eq!(
                (held.creates, held.updates, held.deletes),
                (0, 0, 0),
                "{tool}"
            );
        }

        let by_kiid = json!({
            "board": board, "reference": "", "kiid": "hole", "layer": "B.Cu", "dry_run": true
        });
        ok_json(&served_call(&handler, "flip_component", by_kiid).await);
    }

    /// The same on a board no KiCad holds, whose one footprint without a
    /// reference the file edit would have taken.
    #[tokio::test]
    async fn an_empty_reference_names_no_footprint_in_a_board_file() {
        use crate::test_support::{ok_json, result_json, served_call};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("closed.kicad_pcb");
        let original = TWO_RESISTORS.replacen(
            "(property \"Reference\" \"R1\"",
            "(property \"Reference\" \"\"",
            1,
        );
        assert_ne!(original, TWO_RESISTORS);
        std::fs::write(&board, &original).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: "ipc:///nonexistent-copperpour-test-1926.sock".to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();

        for (tool, field, arguments) in unnamed_writes(&board) {
            let result = served_call(&handler, tool, arguments).await;
            let body = result_json(&result);
            assert!(result.is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], field, "{tool}: {body}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), original, "{tool}");
        }

        let by_kiid = json!({
            "board": board, "reference": "", "kiid": R1_UUID, "layer": "B.Cu"
        });
        let body = ok_json(&served_call(&handler, "flip_component", by_kiid).await);
        assert_eq!(body["changed"], true, "{body}");
        let saved = copperpour_sexp::parse_sexp(&std::fs::read_to_string(&board).unwrap()).unwrap();
        let sides: Vec<_> = saved
            .find_all("footprint")
            .into_iter()
            .map(|footprint| (footprint.find_str("uuid"), footprint.find_str("layer")))
            .collect();
        assert_eq!(
            sides,
            [(Some(R1_UUID), Some("B.Cu")), (Some(R2_UUID), Some("F.Cu"))]
        );
    }
}
