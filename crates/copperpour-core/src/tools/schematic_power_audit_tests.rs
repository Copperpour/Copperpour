use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_tools_schematic::tools::power_witness::{Witness, rows, string_column};
use serde_json::json;
use std::path::Path;

async fn handler() -> copperpour_tool_api::mcp::handler::McpHandler<crate::router::ToolRouter> {
    McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap()
    .into_shared()
}

#[tokio::test]
async fn audits_use_the_primary_name_and_still_classify_the_ground_alias() {
    let handler = handler().await;
    let sheet = Witness::new("audits");
    let original = sheet.files();
    let decoupling = "Power pin 'VDD' on U1 has no decoupling capacitor (net: VCC)";
    let connections = "Reset pin 'RESET' on U1 (net: VCC) has no pull-up resistor";
    let power = "Power rail 'VCC' has no decoupling capacitors";
    let test_point = "Power rail 'VCC' has no test point";
    for (tool, expected) in [
        ("audit_decoupling", vec![decoupling]),
        ("audit_connections", vec![connections]),
        ("audit_power_rails", vec![power, test_point]),
    ] {
        let body = sheet.ok(&handler, tool, json!({})).await;
        assert_eq!(
            string_column(&body["findings"], "issue"),
            expected,
            "{tool}: {body}"
        );
        if tool == "audit_power_rails" {
            assert_eq!(body["power_nets"], json!(["VCC"]));
            assert_eq!(string_column(&body["findings"], "rail"), ["VCC", "VCC"]);
            assert!(
                rows(&body["findings"])
                    .iter()
                    .all(|f| f["global_rail"] == true)
            );
        }
    }
    let review = sheet
        .ok(
            &handler,
            "run_design_review",
            json!({"severity_filter": "info"}),
        )
        .await;
    let mut issues: Vec<_> = rows(&review["design_review"]["findings"])
        .iter()
        .filter(|finding| {
            matches!(
                finding["category"].as_str(),
                Some("decoupling" | "connection" | "power")
            )
        })
        .map(|finding| finding["issue"].as_str().unwrap())
        .collect();
    issues.sort_unstable();
    assert_eq!(issues, [decoupling, power, test_point, connections]);
    let ground = Witness::new("before");
    let files = ground.files();
    let rails = ground.ok(&handler, "audit_power_rails", json!({})).await;
    assert_eq!(rails["power_nets"], json!(["VCC"]));
    assert_eq!(rails["findings"], json!([]), "{rails}");
    assert_eq!(ground.files(), files);
    assert_eq!(sheet.files(), original);
}

#[tokio::test]
async fn local_child_capacitor_does_not_decouple_the_global_root_rail() {
    let handler = handler().await;
    let sheet = Witness::new("hierarchy");
    let original = sheet.files();
    // KiCad exports root U1.1/U1.2 on VCC and child C1.1 on /B/VCC.
    let hierarchy = sheet
        .ok(
            &handler,
            "audit_power_rails",
            json!({"schematic_scope": "hierarchy"}),
        )
        .await;
    assert_eq!(hierarchy["status"], "complete");
    assert_eq!(hierarchy["coverage"]["audited_sheet_instances"], 2);
    let review = sheet
        .ok(
            &handler,
            "run_design_review",
            json!({"severity_filter": "info"}),
        )
        .await;
    let review = &review["design_review"];
    assert_eq!(review["audits"]["power_rails"]["completed"], 2);
    for findings in [&hierarchy["findings"], &review["findings"]] {
        let mut power: Vec<_> = rows(findings)
            .iter()
            .filter(|row| row["rail"].is_string())
            .map(|row| {
                (
                    row["issue"].as_str().unwrap(),
                    row["severity"].as_str().unwrap(),
                    row["global_rail"].as_bool().unwrap(),
                    Path::new(row["source"].as_str().unwrap())
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap(),
                )
            })
            .collect();
        power.sort_unstable();
        let root = sheet.path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            power,
            [
                (
                    "Power rail 'VCC' has no decoupling capacitors",
                    "error",
                    true,
                    root
                ),
                (
                    "Power rail 'VCC' has no test point",
                    "info",
                    false,
                    "B.kicad_sch"
                ),
                ("Power rail 'VCC' has no test point", "info", true, root),
            ],
            "{findings}"
        );
    }
    assert_eq!(sheet.files(), original);
}

#[tokio::test]
async fn a_pull_up_on_another_sheet_counts_only_for_a_global_net() {
    let handler = handler().await;
    let sheet = Witness::from_fixture(Path::new(
        "cross_sheet_pull_ups_kicad10/cross_sheet_pull_ups.kicad_sch",
    ));
    // KiCad exports U1.1 with R1.2 on AUX_SDA, B's other global name for SDA,
    // but U1.4 on /SCL apart from R2.2 on SCL, and U1.6 on NRST apart from R3.2
    // on AUX_RST, which B's local label also calls NRST.
    let nrst = "Reset pin '~{RESET}' on U1 (net: NRST) has no pull-up resistor";
    let scl = "I2C SCL pin on U1 (net: SCL) has no pull-up resistor";
    let sda = "I2C SDA pin on U1 (net: SDA) has no pull-up resistor";
    let file = sheet.ok(&handler, "audit_connections", json!({})).await;
    assert_eq!(string_column(&file["findings"], "issue"), [scl, sda, nrst]);

    let hierarchy = sheet
        .ok(
            &handler,
            "audit_connections",
            json!({"schematic_scope": "hierarchy"}),
        )
        .await;
    assert_eq!(hierarchy["coverage"]["audited_sheet_instances"], 2);
    assert_eq!(
        hierarchy["sheet_results"][0]["findings"]
            .as_array()
            .map(Vec::len),
        Some(3),
        "each sheet's own result is left as the file scope reports it"
    );
    assert_eq!(
        hierarchy["sheet_results"][1]["pulled_up_global_nets"],
        json!(["+3V3", "AUX_RST", "AUX_SDA", "SCL"])
    );
    assert_eq!(
        hierarchy["sheet_results"][1]["global_net_aliases"],
        json!([["AUX_SDA", "SDA"]])
    );
    let review = sheet.ok(&handler, "run_design_review", json!({})).await;
    let review = &review["design_review"];
    assert_eq!(review["audits"]["connections"]["findings"], 2, "{review}");
    for findings in [&hierarchy["findings"], &review["findings"]] {
        let connections: Vec<_> = rows(findings)
            .iter()
            .filter(|row| row["category"] == "connection")
            .map(|row| {
                (
                    row["issue"].as_str().unwrap(),
                    row["net"].as_str().unwrap(),
                    row["global_net"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            connections,
            [(scl, "SCL", false), (nrst, "NRST", true)],
            "{findings}"
        );
    }
}

/// What sheet `B` of `pull_up_rails_kicad10` lacks, beside its arrays.
const ARRAY_FINDINGS: [&str; 2] = [
    "I2C SDA pin on U3 (net: TIED) has no pull-up resistor",
    "Reset pin '~{RESET}' on U3 (net: RST3) has no pull-up resistor",
];

#[tokio::test]
async fn a_rail_is_known_by_its_supply_pin_and_ground_pulls_up_nothing() {
    let handler = handler().await;
    let sheet = Witness::from_fixture(Path::new("pull_up_rails_kicad10/pull_up_rails.kicad_sch"));
    // KiCad exports R1 from SDA to IOVDD, with U1's VDD; R2 from SCL to GND,
    // and R5 to COM, a ground symbol renamed; and on B, R3 from NRST to 0V,
    // with U2's VSS, and R4 from U2's Reset to GND, there a power symbol alone.
    let scl = "I2C SCL pin on U1 (net: SCL) has no pull-up resistor";
    let nrst = "Reset pin '~{RESET}' on U1 (net: NRST) has no pull-up resistor";
    let file = sheet.ok(&handler, "audit_connections", json!({})).await;
    assert_eq!(string_column(&file["findings"], "issue"), [scl, nrst]);
    assert_eq!(
        string_column(&file["findings"], "check"),
        ["i2c_pull_up", "reset_pull_up"]
    );

    let hierarchy = sheet
        .ok(
            &handler,
            "audit_connections",
            json!({"schematic_scope": "hierarchy"}),
        )
        .await;
    let [sda3, rst3] = ARRAY_FINDINGS;
    assert_eq!(
        string_column(&hierarchy["findings"], "issue"),
        [scl, sda3, rst3]
    );
    let [root, child] = rows(&hierarchy["sheet_results"]) else {
        panic!("{hierarchy}");
    };
    assert_eq!(root["pulled_up_global_nets"], json!(["IOVDD", "SDA"]));
    assert_eq!(root["pulled_down_global_nets"], json!(["GND", "SCL"]));
    assert_eq!(
        child["pulled_down_global_nets"],
        json!(["0V", "GND", "NRST"])
    );
}

#[tokio::test]
async fn each_resistor_of_an_array_pulls_alone() {
    let handler = handler().await;
    let sheet = Witness::from_fixture(Path::new("pull_up_rails_kicad10/B.kicad_sch"));
    // Of the array RN1, KiCad exports one resistor with both ends on TIED, with
    // U3's SDA and VDD; one from U3's reset to DRIVE; one from 0V to ENABLE; and
    // one from PULLED to IOVDD. The network RN2 has its common pin on IOVDD and
    // R1 on U3's SCL. RN3, a divider from IOVDD to 0V with its tap on DIVIDED,
    // names no pin.
    let body = sheet.ok(&handler, "audit_connections", json!({})).await;
    assert_eq!(string_column(&body["findings"], "issue"), ARRAY_FINDINGS);
    assert_eq!(body["pulled_up_global_nets"], json!(["IOVDD", "PULLED"]));
}

#[tokio::test]
async fn electrical_checks_keep_their_fixture_results() {
    let handler = handler().await;
    let sheet = Witness::from_fixture(Path::new("pin_contact_kicad10/pin_contact.kicad_sch"));
    let orphans = sheet.ok(&handler, "find_orphan_items", json!({})).await;
    let items = orphans["orphans"].as_array().unwrap();
    assert_eq!(items.len(), 14);
    assert!(items.iter().all(|item| item["type"] == "unconnected_pin"));
    assert_eq!(
        sheet
            .ok(&handler, "validate_component_connections", json!({}))
            .await["unconnected_count"],
        14
    );
    assert_eq!(
        sheet
            .ok(&handler, "validate_wire_connections", json!({}))
            .await["valid"],
        true
    );
    let single = sheet.ok(&handler, "find_single_pin_nets", json!({})).await;
    let mut nets: Vec<_> = single["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["net"].as_str().unwrap())
        .collect();
    nets.sort_unstable();
    assert_eq!(nets, ["SIG_A", "SIG_B"]);
    assert_eq!(
        sheet.ok(&handler, "audit_connections", json!({})).await["findings"],
        json!([])
    );
}
