//! `live_schematic` against a mock KiCad 11 that gives the netlists KiCad
//! 11.0.0-rc1 gave for the fixtures (`live_netlist_kicad11/README.md`).

use super::super::tests::{EXPORT, GATE, LEFT, RIGHT, ROOT, channels, fixture, handler};
use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::{
    RecordingCaptureSink, core_fixture, ok_json, result_json, served_call, without_kicad_profile,
};
use crate::tools::ServerConfig;
use crate::tools::sch_connectivity::{net_graph_for, saved_net_labels};
use copperpour_ipc::builders::pack_any;
use copperpour_ipc::proto::kiapi::common::{
    ApiResponse, ApiResponseStatus, ApiStatusCode, commands,
    types::{
        DocumentSpecifier, DocumentType, KiCadVersion, ProjectSpecifier,
        document_specifier::Identifier,
    },
};
use copperpour_ipc::proto::kiapi::schematic::commands::SchematicNetlistResponse;
use copperpour_sexp::parser::parse_sexp;
use copperpour_sexp::schematic::{
    extract_placed_pins, extract_wires, find_lib_symbol, symbol_instance,
};
use copperpour_tool_api::test_support::MockIpcServer;
use prost::Message;
use serde_json::json;

const AMPLI: [&str; 2] = [
    "/5b9623a5-6d01-41fc-9865-e1bc779418c8/00000000-0000-0000-0000-00004b3a1333",
    "/5b9623a5-6d01-41fc-9865-e1bc779418c8/00000000-0000-0000-0000-00004b3a13a4",
];

type Change<'a> = &'a dyn Fn(&mut Fake);

struct Fake {
    major: u32,
    /// The open root sheet.
    open: std::path::PathBuf,
    netlist: Result<SchematicNetlistResponse, ApiStatusCode>,
    /// The open sheets' text by instance path.
    sheets: BTreeMap<String, String>,
    /// The answer for a sheet not in `sheets`.
    no_sheet: ApiStatusCode,
}

impl Fake {
    fn new(root: &Path, netlist: &str, sheets: &[(String, String)]) -> Self {
        let reply = core_fixture(format!("live_netlist_kicad11/{netlist}.ipc.bin"));
        let reply = std::fs::read(reply).unwrap();
        Self {
            major: 11,
            open: root.to_owned(),
            netlist: Ok(SchematicNetlistResponse::decode(&*reply).unwrap()),
            sheets: sheets.iter().cloned().collect(),
            no_sheet: ApiStatusCode::AsBadRequest,
        }
    }

    fn nets(&mut self) -> &mut Vec<SchematicNet> {
        &mut self.netlist.as_mut().unwrap().nets
    }

    fn answer(&self, name: &str, request: &[u8]) -> Result<prost_types::Any, ApiStatusCode> {
        Ok(match name {
            "GetVersion" => pack_any(
                &commands::GetVersionResponse {
                    version: Some(KiCadVersion {
                        major: self.major,
                        full_version: format!("{}.0.0", self.major),
                        ..Default::default()
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            ),
            "GetOpenDocuments" => pack_any(
                &commands::GetOpenDocumentsResponse {
                    documents: vec![DocumentSpecifier {
                        r#type: DocumentType::DoctypeSchematic as i32,
                        project: Some(ProjectSpecifier {
                            name: self.open.file_stem().unwrap().to_str().unwrap().into(),
                            path: self.open.parent().unwrap().display().to_string(),
                        }),
                        identifier: None,
                    }],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ),
            "GetSchematicNetlist" => pack_any(
                &self.netlist.clone()?,
                "kiapi.schematic.commands.SchematicNetlistResponse",
            ),
            "SaveDocumentToString" => {
                let asked = commands::SaveDocumentToString::decode(request).unwrap();
                let Some(Identifier::SheetPath(path)) = asked.document.unwrap().identifier else {
                    panic!("no sheet named");
                };
                let sheet = self.sheets.get(&instance(&path));
                pack_any(
                    &commands::SavedDocumentResponse {
                        document: None,
                        contents: sheet.ok_or(self.no_sheet)?.clone(),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                )
            }
            other => panic!("unexpected {other}"),
        })
    }

    /// There is no kicad-cli: an answer can come from the open schematic only.
    async fn serve(self) -> (McpHandler, MockIpcServer) {
        without_kicad_profile();
        let kicad = MockIpcServer::spawn("live-netlist", move |request| {
            let command = request.message.unwrap();
            let name = command.type_url.rsplit('.').next().unwrap();
            let (status, message) = match self.answer(name, &command.value) {
                Ok(message) => (ApiStatusCode::AsOk, Some(message)),
                Err(status) => (status, None),
            };
            ApiResponse {
                status: Some(ApiResponseStatus {
                    status: status as i32,
                    error_message: "refused".into(),
                }),
                header: None,
                message,
            }
        });
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: String::new(),
            ipc_address: kicad.address().to_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
        (handler, kicad)
    }
}

/// `channels` as saved, and open with the unsaved rename of its README.
fn renamed(dir: &Path) -> (std::path::PathBuf, Fake) {
    let root = channels(dir);
    let text = |file: &str| std::fs::read_to_string(fixture().join(file)).unwrap();
    let gate = text("gate.kicad_sch").replace(r#"global_label "B""#, r#"global_label "C""#);
    let sheets = [
        (ROOT.to_owned(), text("channels.kicad_sch")),
        (format!("{ROOT}/{GATE}"), gate),
        (format!("{ROOT}/{LEFT}"), text("cell.kicad_sch")),
        (format!("{ROOT}/{RIGHT}"), text("cell.kicad_sch")),
    ];
    let fake = Fake::new(&root, "channels_renamed", &sheets);
    (root, fake)
}

/// The same questions to KiCad's export of the saved project and to the open
/// schematic have to get the same rows.
async fn agree(
    saved: (&McpHandler, &Path),
    live: (&McpHandler, &Path),
    questions: &[(&str, Value)],
) {
    for (tool, question) in questions {
        let mut answers = Vec::new();
        for ((handler, root), open) in [(saved, false), (live, true)] {
            let mut question = question.clone();
            question["schematic"] = json!(root);
            question["scope"] = json!("project");
            question["live_schematic"] = json!(open);
            let mut answer = ok_json(&served_call(handler, tool, question).await);
            let answer = answer.as_object_mut().unwrap();
            assert_eq!(answer.remove("schematic"), Some(json!(root)));
            let source = answer.remove("source").unwrap();
            assert_eq!(source, if open { "ipc" } else { "saved_kicad_netlist" });
            assert_eq!(answer.remove("sources").is_some(), open);
            assert_eq!(answer.remove("source_evidence").is_some(), open);
            answers.push(answer.clone());
        }
        assert_eq!(answers[0], answers[1], "{tool} {question}");
    }
}

#[tokio::test]
async fn unsaved_changes_answer_as_kicads_export_does_once_they_are_saved() {
    let (before, after) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (root, fake) = renamed(before.path());
    let changed = channels(after.path());
    std::fs::copy(
        after.path().join("changed.kicad_sch"),
        after.path().join("gate.kicad_sch"),
    )
    .unwrap();
    let saved = handler(after.path(), EXPORT).await;
    let (live, _kicad) = fake.serve().await;
    let mut questions = Vec::new();
    for net in ["/A", "B", "C", "/Gate/LONE", "/Left/LOCAL", "/Right/LOCAL"] {
        questions.push(("get_net_connections", json!({ "net": net })));
        questions.push(("get_net_components", json!({ "net": net })));
    }
    for (reference, number) in [("U1", "3"), ("U1", "1"), ("R1", "2"), ("R2", "1")] {
        let pin = json!({ "reference": reference, "pin_number": number });
        questions.push(("get_pin_connections", pin.clone()));
        questions.push(("get_pin_net_name", pin));
        questions.push(("get_component_nets", json!({ "reference": reference })));
    }
    agree((&saved, &changed), (&live, &root), &questions).await;

    let arguments =
        json!({ "schematic": root, "scope": "project", "live_schematic": true, "net": "C" });
    let body = ok_json(&served_call(&live, "get_net_connections", arguments).await);
    assert_eq!(body["pins"][0]["reference"], "U1", "{body:#}");
    assert_eq!(
        body["sources"],
        json!({ "schematic": "ipc", "netlist": "ipc" })
    );
    assert_eq!(body["source_evidence"]["schematic"], json!(root));
    assert_eq!(
        body["source_evidence"]["excludes_unsaved_editor_state"],
        false
    );
}

#[tokio::test]
async fn pins_on_a_pin_map_name_their_pads_as_in_kicads_export() {
    let dir = tempfile::tempdir().unwrap();
    let source = core_fixture("project_pin_map_kicad11");
    for file in ["pin_map.kicad_sch", "pin_map.xml"] {
        std::fs::copy(source.join(file), dir.path().join(file)).unwrap();
    }
    let root = dir.path().join("pin_map.kicad_sch");
    let saved = handler(dir.path(), r#"cp "$dir/pin_map.xml" "$5""#).await;
    let sheet = "/0be6c6e0-e61c-422f-a92c-ad136054f11e".to_owned();
    let text = std::fs::read_to_string(&root).unwrap();
    let (live, _kicad) = Fake::new(&root, "pin_map", &[(sheet, text)]).serve().await;
    let parts = ["R1", "R2", "R3", "R4", "R5", "U1"];
    let questions = parts.map(|part| ("get_component_nets", json!({ "reference": part })));
    agree((&saved, &root), (&live, &root), &questions).await;
}

/// `complex_hierarchy`, which places one sheet twice and draws power symbols.
fn amplifier(dir: &Path) -> (std::path::PathBuf, Fake) {
    let source = core_fixture("project_ownership");
    for file in [
        "complex_hierarchy.kicad_pro",
        "complex_hierarchy.kicad_sch",
        "ampli_ht.kicad_sch",
    ] {
        std::fs::copy(source.join(file), dir.join(file)).unwrap();
    }
    // No installed library has these footprints, so no test depends on one.
    let text = |file: &str| {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        text.replace(
            r#"(property "Footprint" ""#,
            r#"(property "Footprint" "absent-"#,
        )
    };
    let sheets = [
        (
            AMPLI[0][..37].to_owned(),
            text("complex_hierarchy.kicad_sch"),
        ),
        (AMPLI[0].to_owned(), text("ampli_ht.kicad_sch")),
        (AMPLI[1].to_owned(), text("ampli_ht.kicad_sch")),
    ];
    let root = dir.join("complex_hierarchy.kicad_sch");
    let fake = Fake::new(&root, "complex_hierarchy", &sheets);
    (root, fake)
}

async fn ask(live: &McpHandler, root: &Path, tool: &str, mut question: Value) -> Value {
    question["schematic"] = json!(root);
    for (key, value) in [("scope", json!("project")), ("live_schematic", json!(true))] {
        if question.get(key).is_none() {
            question[key] = value;
        }
    }
    let result = served_call(live, tool, question).await;
    let mut body = result_json(&result);
    body["is_error"] = json!(result.is_error);
    body
}

#[tokio::test]
async fn nets_have_plain_names_and_each_place_of_a_sheet_has_its_own_parts() {
    let dir = tempfile::tempdir().unwrap();
    let (root, mut fake) = amplifier(dir.path());
    // How KiCad gives the name of a net whose label has a slash.
    let net = fake.nets().iter_mut().find(|net| net.name == "/12Vext");
    net.unwrap().name = "/12V{slash}ext".into();
    // A net that only has a label on it.
    fake.nets().push(SchematicNet {
        name: "/SPARE".into(),
        sheets: vec![],
    });
    let (live, _kicad) = fake.serve().await;

    let supply = ask(
        &live,
        &root,
        "get_net_connections",
        json!({ "net": "-VAA" }),
    )
    .await;
    let pins: Vec<_> = supply["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pin| {
            let text = |key: &str| pin[key].as_str().unwrap();
            (text("reference"), text("pin"), text("sheet_path"))
        })
        .collect();
    let main = &AMPLI[0][..37];
    assert_eq!(
        pins,
        [
            ("C103", "2", main),
            ("U102", "5", main),
            ("U201", "4", AMPLI[0]),
            ("U301", "4", AMPLI[1])
        ]
    );
    let named = ask(
        &live,
        &root,
        "get_pin_net_name",
        json!({ "reference": "P102", "pin_number": "1" }),
    )
    .await;
    assert_eq!(named["net"], "/12V/ext", "{named:#}");
    let spare = ask(
        &live,
        &root,
        "get_net_connections",
        json!({ "net": "/SPARE" }),
    )
    .await;
    assert_eq!(spare["pins"], json!([]), "{spare:#}");
    let reports = RecordingCaptureSink::install(&live);
    let absent = ask(
        &live,
        &root,
        "get_net_connections",
        json!({ "net": "NONE" }),
    )
    .await;
    assert_eq!(absent["error"]["kind"], "stale_target", "{absent:#}");
    assert!(
        absent.to_string().contains("in the live KiCad netlist"),
        "{absent:#}"
    );
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn a_stacked_pin_answers_with_each_of_its_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let (root, mut fake) = amplifier(dir.path());
    for text in fake.sheets.values_mut() {
        let pin = text.replace(r#"(pin "1""#, r#"(pin "[91,95-96]""#);
        *text = pin.replace(r#"(number "1""#, r#"(number "[91,95-96]""#);
    }
    let (live, _kicad) = fake.serve().await;
    let body = ask(
        &live,
        &root,
        "get_component_nets",
        json!({ "reference": "C103" }),
    )
    .await;
    let pins = body["pins"].as_array().unwrap().iter();
    let pins: Vec<_> = pins
        .map(|pin| (pin["pin"].as_str().unwrap(), pin.get("pad")))
        .collect();
    assert_eq!(
        pins,
        [("2", None), ("91", None), ("95", None), ("96", None)],
        "{body:#}"
    );
}

/// KiCad 11 leaves such a pin out of its export of the saved project.
#[tokio::test]
async fn a_pin_its_footprint_has_no_pad_for_has_a_null_pad() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("parts.pretty");
    std::fs::create_dir(&library).unwrap();
    for (name, text) in [
        ("one", r#"(footprint "one" (pad "1" smd rect))"#),
        (
            "kicad_11",
            r#"(kicad_footprint_lib (version 20260101) (footprint "k" (pad "1" smd rect)))"#,
        ),
        (
            "unnumbered",
            r#"(footprint "unnumbered" (pad "" smd rect))"#,
        ),
        // Closed too early, so KiCad cannot load it.
        ("broken", r#"(footprint "broken") (pad "1" smd rect))"#),
    ] {
        std::fs::write(library.join(format!("{name}.kicad_mod")), text).unwrap();
    }
    let table =
        r#"(fp_lib_table (lib (name "parts") (type "KiCad") (uri "${KIPRJMOD}/parts.pretty")))"#;
    std::fs::write(dir.path().join("fp-lib-table"), table).unwrap();
    for (footprint, edit, second) in [
        ("parts:one", "", Some(Value::Null)),
        ("parts:kicad_11", "", Some(Value::Null)),
        // A pin map names the pad, whatever the footprint has.
        ("parts:one", r#"(pin_map_override (edit "2" "2"))"#, None),
        // KiCad then takes the pin to have a pad of its own number.
        ("parts:unnumbered", "", None),
        ("parts:broken", "", None),
        ("parts:missing", "", None),
        ("unknown:one", "", None),
    ] {
        let (root, mut fake) = amplifier(dir.path());
        for text in fake.sheets.values_mut() {
            let drawn = r#"(property "Footprint" "absent-Capacitor_THT:CP_Axial_L10.0mm_D4.5mm_P15.00mm_Horizontal""#;
            let now = format!(r#"{edit} (property "Footprint" "{footprint}""#);
            *text = text.replace(drawn, &now);
        }
        let (live, _kicad) = fake.serve().await;
        let body = ask(
            &live,
            &root,
            "get_component_nets",
            json!({ "reference": "C103" }),
        )
        .await;
        let pins = body["pins"].as_array().unwrap().iter();
        let pads: Vec<_> = pins
            .map(|pin| (pin["pin"].as_str().unwrap(), pin.get("pad").cloned()))
            .collect();
        assert_eq!(pads, [("2", second), ("1", None)], "{footprint} {edit}");
    }
}

/// Copperpour's own reading of one sheet groups its pins as KiCad does.
#[test]
fn net_graph_groups_the_pins_of_a_sheet_as_kicad_does() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut fake) = amplifier(dir.path());
    let nets = std::mem::take(fake.nets());
    for (path, text) in &fake.sheets {
        let tree = parse_sexp(text).unwrap();
        let mut graph = net_graph_for(&tree, &extract_wires(&tree), &saved_net_labels(&tree));
        let library = tree.find("lib_symbols").unwrap().find_all("symbol");
        let mut ours = BTreeMap::<_, BTreeSet<String>>::new();
        for symbol in tree.find_all("symbol") {
            let placed = symbol_instance(symbol).unwrap();
            let lib = find_lib_symbol(&library, &placed).unwrap();
            for pin in extract_placed_pins(symbol, lib, placed.unit) {
                let (x, y) = graph.pin_position(&pin, placed.pin_transform());
                let id = symbol
                    .find_all("pin")
                    .into_iter()
                    .find(|node| node.get(1).and_then(SexpNode::as_str) == Some(&pin.number));
                let id = id.unwrap().find_str("uuid").unwrap().to_owned();
                ours.entry(graph.root_at(x, y)).or_default().insert(id);
            }
        }
        let kicads: BTreeSet<BTreeSet<String>> = nets
            .iter()
            .map(|net| {
                let here = net
                    .sheets
                    .iter()
                    .filter(|s| instance(s.path.as_ref().unwrap()) == *path);
                here.flat_map(|sheet| &sheet.items)
                    .map(|id| id.value.clone())
                    .collect()
            })
            .filter(|pins: &BTreeSet<String>| !pins.is_empty())
            .collect();
        assert!(kicads.len() > 5, "{path} has {} nets", kicads.len());
        assert_eq!(
            ours.into_values().collect::<BTreeSet<_>>(),
            kicads,
            "{path}"
        );
    }
}

#[tokio::test]
async fn an_answer_the_open_schematic_cannot_give_is_refused_not_read_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let net = || json!({ "net": "GND" });
    let refused = async |change: Change, tool: &str, question: Value| {
        let (root, mut fake) = amplifier(dir.path());
        change(&mut fake);
        let (live, _kicad) = fake.serve().await;
        let reports = RecordingCaptureSink::install(&live);
        let body = ask(&live, &root, tool, question).await;
        assert_eq!(body["is_error"], true, "{body:#}");
        // Only the failure nobody expects is kept for a problem report.
        let unexpected = body["error"]["kind"] == "handler_error";
        assert_eq!(reports.captured().is_empty(), !unexpected, "{body:#}");
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        (
            text(&body["error"]["kind"]),
            text(&body["message"]),
            text(&body["error"]["field"]),
        )
    };
    let first_pin = |fake: &mut Fake, net: &str| {
        let net = fake.nets().iter().find(|n| n.name == net).unwrap();
        net.sheets[0].items[0].clone()
    };
    let cases: [(Change, &str, &str); 10] = [
        (
            &|fake| fake.major = 10,
            "unsupported_capability",
            "cannot read the netlist over its API",
        ),
        (
            &|fake| fake.open.set_file_name("other.kicad_sch"),
            "wrong_document",
            "Nothing was read.",
        ),
        (
            &|fake| fake.netlist = Err(ApiStatusCode::AsBusy),
            "plan_blocked",
            "then retry",
        ),
        (
            &|fake| fake.netlist = Err(ApiStatusCode::AsNotReady),
            "plan_blocked",
            "AS_NOT_READY",
        ),
        (
            &|fake| fake.netlist = Err(ApiStatusCode::AsBadRequest),
            "handler_error",
            "gave no netlist",
        ),
        (
            // Deleted between the netlist and its sheet's text.
            &|fake| fake.nets()[0].sheets[0].items[0].value = "gone".into(),
            "conflict",
            "changed in KiCad while its netlist was read",
        ),
        (
            // The whole sheet deleted in that time.
            &|fake| drop(fake.sheets.remove(AMPLI[0])),
            "conflict",
            "changed in KiCad while its netlist was read",
        ),
        (
            &|fake| {
                fake.sheets.remove(AMPLI[0]);
                fake.no_sheet = ApiStatusCode::AsBusy;
            },
            "plan_blocked",
            "then retry",
        ),
        (
            &|fake| {
                for text in fake.sheets.values_mut() {
                    let pin = text.replace("(pin \"1\"", "(pin \"[1-999999999]\"");
                    *text = pin.replace("(number \"1\"", "(number \"[1-999999999]\"");
                }
            },
            "plan_blocked",
            "stands for too many pads",
        ),
        (
            &|fake| {
                let pin = first_pin(fake, "/12Vext");
                let other = fake.nets().iter_mut().find(|n| n.name == "-VAA").unwrap();
                other.sheets[0].items.push(pin);
            },
            "plan_blocked",
            "is on two nets",
        ),
    ];
    for (change, kind, message) in cases {
        let (found, text, _) = refused(change, "get_net_connections", net()).await;
        assert_eq!(found, kind, "{text}");
        assert!(text.contains(message), "{text}");
    }
    let (kind, text, _) = refused(
        &|fake| {
            let again = fake.nets()[0].clone();
            fake.nets().push(SchematicNet {
                sheets: vec![],
                ..again
            });
        },
        "get_net_connections",
        net(),
    )
    .await;
    assert_eq!(kind, "plan_blocked", "{text}");
    assert!(text.contains("Repeated KiCad net name"), "{text}");

    for (tool, question, field) in [
        (
            "get_net_connections",
            json!({ "net": "GND", "scope": "sheet" }),
            "live_schematic",
        ),
        (
            "get_net_connections",
            json!({ "net": "GND", "through_prefixes": ["R"] }),
            "live_schematic",
        ),
        ("find_single_pin_nets", json!({}), "live_schematic"),
    ] {
        let (kind, text, named) = refused(&|_| (), tool, question).await;
        assert_eq!(
            (kind.as_str(), named.as_str()),
            ("invalid_argument", field),
            "{text}"
        );
    }
    let (_, fake) = amplifier(dir.path());
    let (live, _kicad) = fake.serve().await;
    let reports = RecordingCaptureSink::install(&live);
    let child = dir.path().join("ampli_ht.kicad_sch");
    let body = ask(&live, &child, "get_net_connections", net()).await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
    assert_eq!(body["error"]["field"], "schematic", "{body:#}");
    assert!(reports.captured().is_empty());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Pass the saved root")
    );
}
