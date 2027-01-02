//! `design_review` toolset — AI-powered design audits.
//!
//! Analyzes schematic and PCB files for common design issues. Returns structured
//! findings that Claude can explain, prioritize, and suggest fixes for.
//!
//! These tools work on the S-expression files directly — no KiCAD running required.

use super::cli;
use super::fab_profile_jlcpcb::{Limits, Unchecked};
use crate::fab::capability::Limit;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::sch_connectivity::{
    COINCIDENT_TOLERANCE, NetGraph, NetRoot, net_graph_for, saved_net_labels,
    schematic_pin_endpoint,
};
use crate::tools::{
    ToolContext, ToolDef, get_path, invalid_arg, is_power_symbol_reference,
    placed_pins_by_reference, project_name_for, sch_hierarchy,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    geometry::points_coincident,
    parser::parse_sexp,
    schematic::{
        Label, LabelKind, extract_all_net_labels, extract_lib_pins, extract_lib_pins_for_unit,
        extract_no_connects, extract_symbol_instances, extract_wires, find_lib_symbol,
        read_schematic,
    },
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use tracing::info;

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "audit_decoupling",
            "Audit schematic connectivity between IC power nets and decoupling capacitors. \
             This does not inspect PCB placement distance; use PCB clearance/placement tools \
             for a physical review. Defaults to one file; set schematic_scope to 'hierarchy' \
             to audit every reachable sheet instance.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "schematic_scope": {
                        "type": "string",
                        "enum": ["file", "hierarchy"],
                        "description": "Audit only the supplied file (default) or every reachable hierarchy instance",
                        "default": "file"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_audit_decoupling(args, ctx).await }
        ),
        tool!(
            "audit_connections",
            "Check that a part's first SDA and SCL pins, and its pins named RESET, NRST or RST, \
             have a pull-up resistor when their net is named: one to a net that has a part's \
             supply pin on it or a rail's name. For a reset pin, a resistor to ground counts \
             too. Nothing else is checked; run_erc reports undriven inputs and outputs \
             shorted together. \
             Defaults to one file; set schematic_scope to 'hierarchy' to audit every \
             reachable sheet instance. There, a resistor on any sheet counts for a net named \
             by a global label or global power symbol; a net that crosses sheets by \
             hierarchical labels is still judged per sheet.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "schematic_scope": {
                        "type": "string",
                        "enum": ["file", "hierarchy"],
                        "description": "Audit only the supplied file (default) or every reachable hierarchy instance",
                        "default": "file"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_audit_connections(args, ctx).await }
        ),
        tool!(
            "audit_power_rails",
            "Check power rail integrity: missing bulk capacitance, no test points on power rails, \
             voltage regulator output caps missing. Defaults to one file; set schematic_scope \
             to 'hierarchy' to audit every reachable sheet instance. There, a rail named by a \
             global power symbol or global label is pooled by its primary name, so its capacitors and \
             test points are counted on every sheet and it is reported once.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "schematic_scope": {
                        "type": "string",
                        "enum": ["file", "hierarchy"],
                        "description": "Audit only the supplied file (default) or every reachable hierarchy instance",
                        "default": "file"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_audit_power_rails(args, ctx).await }
        ),
        tool!(
            "audit_manufacturing",
            "Basic DFM checks on the saved .kicad_pcb file on disk (unsaved KiCad editor \
             changes are excluded) with provenance: checks whether `Edge.Cuts` appears in the \
             saved board text (does not verify a drawn outline), reports front/back \
             (`F.Cu`/`B.Cu`) footprint counts and adds an `info` finding when both sides have \
             footprints, warns when two footprints with a readable `Reference` property and \
             placement have anchors less than 1 mm apart (including opposite sides; does not \
             inspect silkscreen geometry), and compares the minimum track width rule in the \
             same-stem `.kicad_pro` beside the board against the selected fab profile's limit \
             (not routed track widths; once the board is read, `diagnostics` says when it \
             could not be read). With profile 'jlcpcb_2layer', or a file of your own fab's limits \
             in profile_path, it also measures the saved board against the profile's limits: \
             overlapping holes, hole-to-hole webs, hole-to-board-edge webs (JLCPCB's is derived \
             from published tolerances), solder-mask bridges between openings, and silkscreen \
             line width and text size. Each check names its limit and source and lists in \
             `not_measured` what it could not measure; `profile.not_measured` lists the limits \
             no check compared, those the profile leaves out included. Without findings the \
             board meets the limits the profile gives only if `profile.complete` is true.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "fab_house": {
                        "type": "string",
                        "description": "Target manufacturer, in any case: 'jlcpcb' (default), 'pcbway', 'oshpark'. JLCPCB's minimum track width is its 1 oz figure for the board's copper layer count; heavier copper needs wider tracks. Any other value, 'generic' included, uses the generic profile's minimum track width, and `summary` says so",
                        "default": "jlcpcb"
                    },
                    "profile": {
                        "type": "string",
                        "enum": ["jlcpcb_2layer"],
                        "description": "Fab limits to measure the board against: 'jlcpcb_2layer' (JLCPCB 2-layer, 1 oz, from its capabilities page); fab_house must then be omitted or 'jlcpcb'. Omitted, only the basic checks run"
                    },
                    "profile_path": {
                        "type": "string",
                        "description": "Path to a .toml or .json file of your fab's limits, in place of profile and fab_house (format: docs/FAB_PROFILES.md). Its track width replaces fab_house's"
                    },
                    "solder_mask_color": {
                        "type": "string",
                        "enum": ["Green", "Red", "Yellow", "Blue", "Purple", "Black", "White"],
                        "description": "Solder mask colour for the profile's bridge limit, only with profile or profile_path; default the colour in the board's stackup, else green"
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_audit_manufacturing(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::SavedSnapshot),
        tool!(
            "run_design_review",
            "Run all available audit checks and produce a consolidated design review report. \
             Audits every reachable schematic sheet, and when a board is supplied also runs \
             KiCAD's DRC, folding its errors, unconnected items and schematic-parity findings \
             into the verdict. Reads saved schematic and board files on disk and runs kicad-cli \
             DRC on the saved board (unsaved editor changes are excluded) and reports provenance. \
             Reports status, coverage, and diagnostics. Returns an INCOMPLETE \
             verdict instead of approval when coverage is partial, when an audit failed, or \
             when DRC could not run. The DRC summary names the checks KiCad's report \
             lists as ignored, as run_drc does. This is the tool to call when the user \
             asks 'is my board ready?' or 'review my design'.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "board": { "type": "string", "description": "Path to .kicad_pcb file (optional)" },
                    "severity_filter": {
                        "type": "string",
                        "description": "Minimum severity to include: 'error', 'warning' (default), 'info'",
                        "default": "warning"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_run_design_review(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "check_bom_health",
            "Analyze the BOM for supply chain risks: parts with no MPN, lifecycle warnings, \
             low stock, parts not available from preferred distributors. Defaults to one \
             file; set schematic_scope to 'hierarchy' to audit every reachable sheet instance.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "schematic_scope": {
                        "type": "string",
                        "enum": ["file", "hierarchy"],
                        "description": "Audit only the supplied file (default) or every reachable hierarchy instance",
                        "default": "file"
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_check_bom_health(args, ctx).await }
        ),
        super::design_requirements::tool(),
        super::file_compare::tool(),
    ]
}

// ─── Audit types ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
struct AuditFinding {
    severity: &'static str, // "error", "warning", "info"
    category: &'static str, // "decoupling", "connection", "power", "dfm", "bom"
    component: Option<String>,
    issue: String,
    recommendation: String,
}

#[derive(Clone, Copy)]
enum StandaloneSchematicAudit {
    Decoupling,
    Connections,
    PowerRails,
    BomHealth,
}

impl StandaloneSchematicAudit {
    fn name(self) -> &'static str {
        match self {
            Self::Decoupling => "decoupling",
            Self::Connections => "connections",
            Self::PowerRails => "power_rails",
            Self::BomHealth => "bom_health",
        }
    }

    async fn run_file(self, args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
        match self {
            Self::Decoupling => handle_audit_decoupling_file(args, ctx).await,
            Self::Connections => handle_audit_connections_file(args, ctx).await,
            Self::PowerRails => handle_audit_power_rails_file(args, ctx).await,
            Self::BomHealth => handle_check_bom_health_file(args, ctx).await,
        }
    }
}

async fn handle_audit_decoupling(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_scoped_schematic_audit(StandaloneSchematicAudit::Decoupling, args, ctx).await
}

async fn handle_audit_connections(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_scoped_schematic_audit(StandaloneSchematicAudit::Connections, args, ctx).await
}

async fn handle_audit_power_rails(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_scoped_schematic_audit(StandaloneSchematicAudit::PowerRails, args, ctx).await
}

async fn handle_check_bom_health(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_scoped_schematic_audit(StandaloneSchematicAudit::BomHealth, args, ctx).await
}

// ─── Decoupling audit ────────────────────────────────────────────────────────

async fn handle_audit_decoupling_file(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    info!(target: "copperpour_core::tools::design_review", schematic = %sch_path.display(), "[BETA] Running decoupling audit");
    let (_, tree) = read_schematic(&sch_path)?;

    let placed = placed_pins_by_reference(&tree);
    let wires = extract_wires(&tree);
    let mut labels = saved_net_labels(&tree);
    labels.extend(hidden_power_pin_labels(
        &super::placed_pins_for_power_drivers(&tree),
    ));
    let no_connects = extract_no_connects(&tree);
    let mut graph = net_graph_for(&tree, &wires, &labels);

    let mut findings = Vec::new();
    let mut pass_count = 0;
    let mut total_power_pins = 0;

    // Collect all capacitor references and their net connections
    let (cap_roots, _) = capacitor_nets(&mut graph, &placed);

    // For each IC (non-passive, non-connector component), check power pins
    for (inst, pins) in &placed {
        let is_passive = inst.lib_id.contains("R_")
            || inst.lib_id.contains("C_")
            || inst.lib_id.contains("L_")
            || inst.lib_id.contains("D_");
        let is_connector = inst.lib_id.contains("Conn_")
            || inst.lib_id.contains("Jack")
            || inst.lib_id.contains("Header");

        // A power symbol's pin is `power_in` too, but it names a rail; it is
        // not a part's supply input.
        if is_passive || is_connector || is_power_symbol_reference(&inst.reference) {
            continue;
        }

        for (pin, transform) in pins {
            if !is_supply_pin(pin) {
                continue;
            }

            // Get the endpoint position of this power pin
            let (px, py) = graph.pin_position(pin, *transform);

            // A no-connect flag on the pin leaves it unused on purpose.
            if no_connects
                .iter()
                .any(|&(nx, ny)| points_coincident(px, py, nx, ny, COINCIDENT_TOLERANCE))
            {
                continue;
            }

            // Check if there's a capacitor connected to a net that this pin is on
            let pin_root = graph.root_at(px, py);

            // A ground pin is the return the capacitors share, not a supply,
            // whether its own name or a name of its net says so.
            if is_ground_name(&pin.name)
                || graph
                    .aliases_of_root(pin_root)
                    .iter()
                    .any(|net| is_ground_name(net))
            {
                continue;
            }
            total_power_pins += 1;

            if cap_roots.contains(&pin_root) {
                pass_count += 1;
            } else {
                let pin_net = graph.name_of_root(pin_root);
                findings.push(AuditFinding {
                    severity: "error",
                    category: "decoupling",
                    component: Some(inst.reference.clone()),
                    issue: format!(
                        "Power pin '{}' on {} has no decoupling capacitor{}",
                        pin.name,
                        inst.reference,
                        pin_net
                            .as_ref()
                            .map(|n| format!(" (net: {})", n))
                            .unwrap_or_default()
                    ),
                    recommendation: format!(
                        "Add a 100nF ceramic capacitor close to {} pin '{}'",
                        inst.reference, pin.name
                    ),
                });
            }
        }
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "audit": "decoupling",
            "scope": "schematic_connectivity",
            "pcb_distance_checked": false,
            "findings": findings,
            "pass_count": pass_count,
            "total_power_pins": total_power_pins,
            "summary": format!(
                "{}/{} power pins have decoupling. {} issues found.",
                pass_count, total_power_pins, findings.len()
            )
        }))
        .unwrap(),
    ))
}

// ─── Connection audit ────────────────────────────────────────────────────────

async fn handle_audit_connections_file(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    info!(target: "copperpour_core::tools::design_review", schematic = %sch_path.display(), "[BETA] Running connection audit");
    let (_, tree) = read_schematic(&sch_path)?;

    let placed = placed_pins_by_reference(&tree);
    let wires = extract_wires(&tree);
    let labels = saved_net_labels(&tree);
    let mut graph = net_graph_for(&tree, &wires, &labels);
    let pulls = resistor_pulls(&mut graph, &placed);

    let mut findings = Vec::new();
    // The check and the net each finding is about, so a hierarchy-wide review
    // can look for a global net's resistor on the whole design.
    let mut finding_checks: Vec<(&str, NetRoot)> = Vec::new();

    for (inst, pins) in &placed {
        // Check for I2C pull-ups
        if has_i2c_pins(pins) {
            let named = |needle: &str| {
                pins.iter()
                    .find(|(pin, _)| pin.name.to_uppercase().contains(needle))
            };

            for (pin_name, placed_pin) in [("SDA", named("SDA")), ("SCL", named("SCL"))] {
                if let Some((pin, transform)) = placed_pin {
                    let (px, py) = graph.pin_position(pin, *transform);
                    let root = graph.root_at(px, py);
                    let net = graph.name_of_root(root);
                    if let Some(ref net_name) = net
                        && !pulls.up.contains(&root)
                    {
                        findings.push(AuditFinding {
                            severity: "warning",
                            category: "connection",
                            component: Some(inst.reference.clone()),
                            issue: format!(
                                "I2C {} pin on {} (net: {}) has no pull-up resistor",
                                pin_name, inst.reference, net_name
                            ),
                            recommendation: format!(
                                "Add a 4.7k pull-up resistor from {} to VCC",
                                net_name
                            ),
                        });
                        finding_checks.push((I2C_PULL_UP, root));
                    }
                }
            }
        }

        // Check for reset pins without pull-up. A resistor to ground holds an
        // active-high reset, and DDR3's active-low one through power-up.
        for (pin, transform) in pins {
            let name_upper = pin.name.to_uppercase();
            if (name_upper.contains("RESET") || name_upper.contains("NRST") || name_upper == "RST")
                && !name_upper.contains("OUT")
            {
                let (px, py) = graph.pin_position(pin, *transform);
                let root = graph.root_at(px, py);
                let net = graph.name_of_root(root);
                if let Some(ref net_name) = net
                    && !pulls.up.contains(&root)
                    && !pulls.down.contains(&root)
                {
                    findings.push(AuditFinding {
                        severity: "warning",
                        category: "connection",
                        component: Some(inst.reference.clone()),
                        issue: format!(
                            "Reset pin '{}' on {} (net: {}) has no pull-up resistor",
                            pin.name, inst.reference, net_name
                        ),
                        recommendation: format!(
                            "Add a 10k pull-up resistor from {} to VCC with 100nF cap to GND",
                            net_name
                        ),
                    });
                    finding_checks.push((RESET_PULL_UP, root));
                }
            }
        }
    }

    let mut findings_json = serde_json::to_value(&findings)?;
    for (finding, (check, root)) in findings_json
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(finding_checks)
    {
        finding["check"] = json!(check);
        finding["net"] = json!(graph.name_of_root(root));
        finding["global_net"] = json!(graph.primary_name_is_global(root));
    }
    let global_names = |roots: &HashSet<NetRoot>| -> BTreeSet<String> {
        roots
            .iter()
            .filter(|root| graph.primary_name_is_global(**root))
            .filter_map(|root| graph.name_of_root(*root))
            .collect()
    };

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "audit": "connections",
            "pulled_up_global_nets": global_names(&pulls.up),
            "pulled_down_global_nets": global_names(&pulls.down),
            "global_net_aliases": graph.global_net_aliases(),
            "findings": findings_json,
            "summary": format!("{} connection issues found.", findings.len())
        }))
        .unwrap(),
    ))
}

/// Drops each finding on a global net that any sheet pulls up, or for a reset
/// pin down: such a net is one across the design, so its resistor may be drawn
/// on another sheet, and that sheet may call the net by another global name.
fn drop_findings_pulled_on_any_sheet(findings: &mut Vec<Value>, bodies: &[Value]) {
    let rows = |key: &'static str| {
        bodies
            .iter()
            .filter_map(move |body| body[key].as_array())
            .flatten()
    };
    // A sheet with two global names on one net makes them one net on every sheet.
    let aliases: Vec<(&str, &str)> = rows("global_net_aliases")
        .filter_map(|pair| Some((pair[0].as_str()?, pair[1].as_str()?)))
        .collect();
    let listed = |key: &'static str| -> HashSet<&str> {
        let mut names: HashSet<&str> = rows(key).filter_map(Value::as_str).collect();
        loop {
            let known = names.len();
            for &(name, alias) in &aliases {
                if names.contains(name) || names.contains(alias) {
                    names.extend([name, alias]);
                }
            }
            if names.len() == known {
                return names;
            }
        }
    };
    let up = listed("pulled_up_global_nets");
    let down = listed("pulled_down_global_nets");
    findings.retain(|finding| {
        let net = finding["net"].as_str().unwrap_or_default();
        finding["global_net"] != true
            || !(up.contains(net) || finding["check"] == RESET_PULL_UP && down.contains(net))
    });
}

// ─── Power rail audit ────────────────────────────────────────────────────────

async fn handle_audit_power_rails_file(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    info!(target: "copperpour_core::tools::design_review", schematic = %sch_path.display(), "[BETA] Running power rail audit");
    let (_, tree) = read_schematic(&sch_path)?;

    let placed = placed_pins_by_reference(&tree);
    let wires = extract_wires(&tree);
    let labels = saved_net_labels(&tree);
    let mut graph = net_graph_for(&tree, &wires, &labels);

    let mut findings = Vec::new();
    // The rail each finding is about, and whether that rail is global, so a
    // hierarchy-wide review can judge global rails on the whole design.
    let mut finding_rails: Vec<&PowerRail> = Vec::new();

    // Find all power nets (from power symbols and labels)
    let rails = power_rails(&mut graph, &labels);

    // Check each power net for bulk capacitance
    let (cap_roots, bulk_cap_roots) = capacitor_nets(&mut graph, &placed);

    for rail in &rails {
        let PowerRail {
            root, name: net, ..
        } = rail;
        if rail.any_name_contains("GND") || rail.any_name_contains("VSS") {
            continue; // Ground nets don't need caps
        }

        if !cap_roots.contains(root) {
            findings.push(AuditFinding {
                severity: "error",
                category: "power",
                component: None,
                issue: format!("Power rail '{}' has no decoupling capacitors", net),
                recommendation: format!("Add at least one 100nF ceramic cap on the '{}' rail", net),
            });
            finding_rails.push(rail);
        } else if !bulk_cap_roots.contains(root) {
            findings.push(AuditFinding {
                severity: "warning",
                category: "power",
                component: None,
                issue: format!("Power rail '{}' has no bulk capacitance (>= 10uF)", net),
                recommendation: format!(
                    "Add a 10uF or larger electrolytic/ceramic cap on the '{}' rail near the power source",
                    net
                ),
            });
            finding_rails.push(rail);
        }
    }

    // Check for test points on power rails
    let test_point_roots = test_point_nets(&mut graph, &placed);
    for rail in &rails {
        let PowerRail {
            root, name: net, ..
        } = rail;
        if rail.any_name_contains("GND") {
            continue;
        }
        if !test_point_roots.contains(root) {
            findings.push(AuditFinding {
                severity: "info",
                category: "power",
                component: None,
                issue: format!("Power rail '{}' has no test point", net),
                recommendation: format!("Add a test point on '{}' for debugging", net),
            });
            finding_rails.push(rail);
        }
    }

    let mut findings_json = serde_json::to_value(&findings)?;
    for (finding, rail) in findings_json
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&finding_rails)
    {
        finding["rail"] = json!(rail.name);
        finding["global_rail"] = json!(rail.global);
    }
    let rail_coverage: Vec<Value> = rails
        .iter()
        .filter(|rail| !rail.any_name_contains("GND") && !rail.any_name_contains("VSS"))
        .map(|rail| {
            json!({
                "name": rail.name,
                "global": rail.global,
                "decoupled": cap_roots.contains(&rail.root),
                "bulk": bulk_cap_roots.contains(&rail.root),
                "test_point": test_point_roots.contains(&rail.root),
            })
        })
        .collect();

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "audit": "power_rails",
            "power_nets": rails.iter().map(|rail| &rail.name).collect::<Vec<_>>(),
            "rail_coverage": rail_coverage,
            "findings": findings_json,
            "summary": format!("{} power rail issues found across {} rails.", findings.len(), rails.len())
        }))
        .unwrap(),
    ))
}

fn pool_global_rail_findings(findings: Vec<Value>, bodies: &[(String, Value)]) -> Vec<Value> {
    if bodies.len() < 2 {
        return findings;
    }
    #[derive(Default)]
    struct Pooled {
        decoupled: bool,
        bulk: bool,
        test_point: bool,
        sources: BTreeSet<String>,
    }
    let mut pooled: BTreeMap<String, Pooled> = BTreeMap::new();
    for (source, body) in bodies {
        for rail in body["rail_coverage"].as_array().into_iter().flatten() {
            if rail["global"] != true {
                continue;
            }
            let entry = pooled
                .entry(rail["name"].as_str().unwrap_or_default().to_string())
                .or_default();
            entry.decoupled |= rail["decoupled"] == true;
            entry.bulk |= rail["bulk"] == true;
            entry.test_point |= rail["test_point"] == true;
            entry.sources.insert(source.clone());
        }
    }

    let mut kept: Vec<Value> = findings
        .into_iter()
        .filter(|finding| {
            finding["global_rail"] != true
                || !pooled.contains_key(finding["rail"].as_str().unwrap_or_default())
        })
        .collect();
    for (name, rail) in &pooled {
        let mut push = |severity: &str, issue: String, recommendation: String| {
            kept.push(json!({
                "severity": severity,
                "category": "power",
                "component": null,
                "issue": issue,
                "recommendation": recommendation,
                "audit": "power_rails",
                "rail": name,
                "global_rail": true,
                "source": rail.sources.iter().next(),
                "sources": rail.sources,
            }));
        };
        if !rail.decoupled {
            push(
                "error",
                format!("Power rail '{name}' has no decoupling capacitors"),
                format!("Add at least one 100nF ceramic cap on the '{name}' rail"),
            );
        } else if !rail.bulk {
            push(
                "warning",
                format!("Power rail '{name}' has no bulk capacitance (>= 10uF)"),
                format!(
                    "Add a 10uF or larger electrolytic/ceramic cap on the '{name}' rail near the power source"
                ),
            );
        }
        if !rail.test_point {
            push(
                "info",
                format!("Power rail '{name}' has no test point"),
                format!("Add a test point on '{name}' for debugging"),
            );
        }
    }
    kept
}

// ─── Manufacturing audit ─────────────────────────────────────────────────────

/// Three decimals, or all of a caller's own limit that has more: 0.152 is under
/// 6 mil, 0.1524.
fn shown_mm(mm: f64) -> String {
    let short = format!("{mm:.3}");
    if short.parse() == Ok(mm) {
        short
    } else {
        mm.to_string()
    }
}

async fn handle_audit_manufacturing(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let fab_house = args["fab_house"].as_str().unwrap_or("jlcpcb");
    let built_in = match &args["profile"] {
        Value::Null => None,
        Value::String(id) if id == super::fab_profile_jlcpcb::PROFILE_ID => {
            Some(&*crate::fab::capability::JLCPCB_2LAYER)
        }
        _ => {
            return Ok(invalid_arg(
                "profile",
                format!("must be '{}'", super::fab_profile_jlcpcb::PROFILE_ID),
            ));
        }
    };
    let mask_color = match &args["solder_mask_color"] {
        Value::Null => None,
        Value::String(color)
            if ["Green", "Red", "Yellow", "Blue", "Purple", "Black", "White"]
                .contains(&color.as_str()) =>
        {
            Some(color.as_str())
        }
        _ => {
            return Ok(invalid_arg(
                "solder_mask_color",
                "must be one of Green, Red, Yellow, Blue, Purple, Black, White",
            ));
        }
    };
    let profile_path = args["profile_path"].as_str().map(Path::new);
    if profile_path.is_some() {
        for field in ["profile", "fab_house"] {
            if !args[field].is_null() {
                return Ok(invalid_arg(
                    field,
                    "the file in profile_path names its own fab house and limits; omit one of the two",
                ));
            }
        }
    }
    if built_in.is_some() && !fab_house.eq_ignore_ascii_case("jlcpcb") {
        return Ok(invalid_arg(
            "fab_house",
            format!(
                "the 'jlcpcb_2layer' profile holds JLCPCB's limits, not those of '{fab_house}'; omit one of the two"
            ),
        ));
    }
    if built_in.is_none() && profile_path.is_none() && mask_color.is_some() {
        return Ok(invalid_arg(
            "solder_mask_color",
            "only a profile uses it; pass profile or profile_path too",
        ));
    }
    let custom = match profile_path.map(crate::fab::capability::read_profile) {
        None => None,
        Some(Ok(profile)) => Some(profile),
        Some(Err(refusal)) => return Ok(refusal),
    };
    let fab_house = custom
        .as_ref()
        .map_or(fab_house, |profile| profile.fab_house.as_str());
    info!(target: "copperpour_core::tools::design_review", board = %board_path.display(), fab_house = %fab_house, "[BETA] Running DFM audit");

    let content = tokio::fs::read_to_string(&board_path).await?;
    let tree = parse_sexp(&content)?;

    let mut findings = Vec::new();

    let limits = custom
        .as_ref()
        .or(built_in)
        .map(|profile| Limits::of(profile, &tree));
    // The built-in profile leaves the track width to its fab house.
    let (min_trace, generic_note, mut track_unchecked) = match &limits {
        Some(limits) if custom.is_some() => (
            limits.row(Limit::TrackWidth).map(|row| row.min_mm),
            None,
            limits.unchecked(Limit::TrackWidth, &[]),
        ),
        _ => {
            let profile = crate::fab::profile(fab_house);
            let copper_layers = copperpour_sexp::layers::copper_layer_count(&tree);
            (
                Some(profile.min_trace_mm(copper_layers)),
                profile.generic_note(fab_house),
                None,
            )
        }
    };
    let capability_owner = if generic_note.is_some() {
        "the generic profile's"
    } else {
        fab_house
    };

    // Check board outline exists
    let has_edge_cuts = content.contains("Edge.Cuts");
    if !has_edge_cuts {
        findings.push(AuditFinding {
            severity: "error",
            category: "dfm",
            component: None,
            issue: "No board outline found (Edge.Cuts layer is empty)".to_string(),
            recommendation: "Add a board outline on the Edge.Cuts layer using add_board_outline"
                .to_string(),
        });
    }

    // Check for footprints on both sides (assembly complexity)
    let fps = tree.find_all("footprint");
    let mut front_count = 0;
    let mut back_count = 0;
    for fp in &fps {
        if let Some(layer) = fp
            .find("layer")
            .and_then(|l| l.get(1))
            .and_then(|l| l.as_str())
        {
            if layer == "F.Cu" {
                front_count += 1;
            }
            if layer == "B.Cu" {
                back_count += 1;
            }
        }
    }
    if back_count > 0 && front_count > 0 {
        findings.push(AuditFinding {
            severity: "info",
            category: "dfm",
            component: None,
            issue: format!(
                "Components on both sides: {} front, {} back. This requires dual-side assembly.",
                front_count, back_count
            ),
            recommendation: "Verify your fab house supports dual-side assembly. JLCPCB charges extra for back-side SMT.".to_string(),
        });
    }

    // Warn when footprint anchors are closer than 1 mm
    let silkscreen_issues = check_silkscreen_overlap(&content, &tree);
    findings.extend(silkscreen_issues);

    // The minimum track width rule, which KiCad keeps in the project file
    let mut diagnostics = Vec::new();
    let rule = super::verification::project_min_track_width(&board_path);
    let project_settings = match &rule {
        Ok(_) => super::board_source::FROM_PROJECT_FILE,
        Err(_) => super::board_source::FROM_UNAVAILABLE,
    };
    match (rule, min_trace) {
        (Ok(trace_min), Some(min_trace)) => {
            if trace_min < min_trace {
                let min_trace = shown_mm(min_trace);
                findings.push(AuditFinding {
                    severity: "error",
                    category: "dfm",
                    component: None,
                    issue: format!(
                        "Configured minimum track width ({trace_min}mm) is below \
                         {capability_owner} capability ({min_trace}mm)"
                    ),
                    recommendation: format!(
                        "Increase the minimum track width to at least {min_trace}mm"
                    ),
                });
            }
        }
        (Err(reason), Some(min_trace)) => {
            track_unchecked = Some(Unchecked::new(
                Limit::TrackWidth,
                Some(min_trace),
                "the project's minimum track width rule could not be read: see diagnostics",
            ));
            let min_trace = shown_mm(min_trace);
            diagnostics.push(json!({
                "code": "min_track_width_not_compared",
                "source": board_path.with_extension("kicad_pro").display().to_string(),
                "message": format!(
                    "the configured minimum track width was not compared with {capability_owner} \
                     capability ({min_trace}mm): {reason}. Save the project with a minimum \
                     track width (Board Setup > Design Rules > Constraints) beside the board"
                )
            }));
        }
        (_, None) => {}
    }

    let mut findings: Vec<Value> = findings
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    let mut profile_body = None;
    let mut custom_rules = super::board_source::FROM_UNAVAILABLE;
    if let Some(limits) = &limits {
        let rules = match tokio::fs::read_to_string(board_path.with_extension("kicad_dru")).await {
            Ok(text) => {
                custom_rules = super::board_source::FROM_CUSTOM_RULES_FILE;
                Some(Ok(text))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(error.to_string())),
        };
        let mask_rules = super::fab_profile_jlcpcb::mask_rules_not_measured(
            rules,
            &super::dru_rules::RulesBoard::of(&tree),
        );
        match super::fab_profile_jlcpcb::run(&tree, limits, mask_color, mask_rules, track_unchecked)
        {
            Ok(mut result) => {
                if let Some(Value::Array(found)) = result.get_mut("findings").map(Value::take) {
                    findings.extend(found);
                }
                if let Some(map) = result.as_object_mut() {
                    map.remove("findings");
                }
                profile_body = Some(result);
            }
            Err(reason) => {
                let field = if custom.is_some() {
                    "profile_path"
                } else {
                    "profile"
                };
                return Ok(invalid_arg(field, &reason));
            }
        }
    }

    let mut summary = format!("{} DFM issues found for {}.", findings.len(), fab_house);
    if let Some(note) = generic_note {
        summary.push_str(&format!(" {note}."));
    }
    if let Some(profile) = &profile_body {
        let id = profile["id"].as_str().unwrap_or_default();
        let omitted: Vec<&str> = profile["not_measured"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|limit| limit["reason"] == super::fab_profile_jlcpcb::NOT_GIVEN)
            .filter_map(|limit| limit["what"].as_str())
            .collect();
        if !omitted.is_empty() {
            let omitted = omitted.join(", ");
            summary.push_str(&format!(" The {id} profile has no limit for {omitted}."));
        }
        if profile["complete"] != true {
            summary.push_str(&format!(
                " The {id} profile could not measure everything: see each check's status and not_measured."
            ));
        }
    }
    let mut sources = json!({
        "board": super::board_source::FROM_SAVED_BOARD,
        "project_settings": project_settings,
    });
    let mut body = json!({
        "audit": "manufacturing",
        "fab_house": fab_house,
        "components": { "front": front_count, "back": back_count },
        "findings": findings,
        "diagnostics": diagnostics,
        "summary": summary
    });
    if let Some(profile) = profile_body {
        body["profile"] = profile;
        sources["custom_rules"] = json!(custom_rules);
    }
    super::board_source::provenance(
        &mut body,
        sources,
        super::board_source::saved_snapshot_evidence(ctx, &board_path),
    );
    Ok(CallToolResult::text(serde_json::to_string(&body).unwrap()))
}

// ─── Unified design review ───────────────────────────────────────────────────

#[derive(Default)]
struct SchematicReviewCoverage {
    sheet_instances: usize,
    schematic_files: usize,
    symbol_instances: usize,
    resolved_symbols: usize,
    unresolved_symbols: usize,
    named_nets: usize,
    multi_unit_symbols: usize,
}

#[derive(Default)]
struct BoardReviewCoverage {
    footprints: usize,
    pads: usize,
    named_nets: usize,
}

struct AuditAggregate {
    name: &'static str,
    requested: usize,
    completed: usize,
    failed: usize,
    findings: Vec<Value>,
}

impl AuditAggregate {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            requested: 0,
            completed: 0,
            failed: 0,
            findings: Vec::new(),
        }
    }

    fn record(
        &mut self,
        source: &Path,
        result: anyhow::Result<CallToolResult>,
        diagnostics: &mut Vec<Value>,
    ) {
        self.requested += 1;
        match result {
            Ok(result) => match extract_findings(&result) {
                Ok(findings) => {
                    self.completed += 1;
                    self.findings
                        .extend(findings.into_iter().map(|mut finding| {
                            finding["audit"] = json!(self.name);
                            finding["source"] = json!(source.display().to_string());
                            finding
                        }));
                }
                Err(reason) => {
                    self.failed += 1;
                    diagnostics.push(json!({
                        "code": "invalid_audit_result",
                        "audit": self.name,
                        "source": source.display().to_string(),
                        "message": reason
                    }));
                }
            },
            Err(error) => {
                self.failed += 1;
                diagnostics.push(json!({
                    "code": "audit_failed",
                    "audit": self.name,
                    "source": source.display().to_string(),
                    "message": error.to_string()
                }));
            }
        }
    }

    fn status(&self) -> &'static str {
        if self.failed == 0 {
            "complete"
        } else if self.completed > 0 {
            "partial"
        } else {
            "failed"
        }
    }

    fn summary(&self) -> Value {
        json!({
            "status": self.status(),
            "requested": self.requested,
            "completed": self.completed,
            "failed": self.failed,
            "findings": self.findings.len()
        })
    }
}

#[derive(Clone)]
struct SchematicSheetInstance {
    path: PathBuf,
    instance_path: String,
}

#[derive(Default)]
struct SchematicHierarchyTraversal {
    sheet_instances: usize,
    schematic_files: Vec<PathBuf>,
    auditable_instances: Vec<SchematicSheetInstance>,
    diagnostics: Vec<Value>,
    seen_files: HashSet<PathBuf>,
}

fn collect_hierarchy(
    path: &Path,
    instance_path: &str,
    node: &Value,
    traversal: &mut SchematicHierarchyTraversal,
) {
    traversal.sheet_instances += 1;
    if traversal
        .seen_files
        .insert(crate::tools::canonical_or_raw(path))
    {
        traversal.schematic_files.push(path.to_path_buf());
    }

    let hierarchy_error = node.get("error").and_then(Value::as_str);
    if let Some(error) = hierarchy_error {
        traversal.diagnostics.push(json!({
            "code": "hierarchy_error",
            "source": path.display().to_string(),
            "sheet_instance_path": instance_path,
            "message": error
        }));
    } else {
        traversal.auditable_instances.push(SchematicSheetInstance {
            path: path.to_path_buf(),
            instance_path: instance_path.to_string(),
        });
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            let Some(file) = child.get("file").and_then(Value::as_str) else {
                traversal.diagnostics.push(json!({
                    "code": "hierarchy_error",
                    "source": path.display().to_string(),
                    "sheet_instance_path": instance_path,
                    "message": "hierarchy entry has no child file"
                }));
                continue;
            };
            let child_uuid = child
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    traversal.diagnostics.push(json!({
                        "code": "hierarchy_error",
                        "source": path.display().to_string(),
                        "sheet_instance_path": instance_path,
                        "message": "hierarchy entry has no sheet UUID"
                    }));
                    format!("unknown-{index}")
                });
            collect_hierarchy(
                &parent.join(file),
                &format!("{instance_path}{child_uuid}/"),
                child,
                traversal,
            );
        }
    }
}

fn inspect_hierarchy(root_path: &Path) -> anyhow::Result<SchematicHierarchyTraversal> {
    let project_name = project_name_for(root_path);
    let mut hierarchy_visited = HashSet::new();
    let hierarchy =
        sch_hierarchy::build_hierarchy_node(root_path, &project_name, 0, &mut hierarchy_visited)?;
    let mut traversal = SchematicHierarchyTraversal::default();
    collect_hierarchy(root_path, "/", &hierarchy, &mut traversal);
    Ok(traversal)
}

fn inspect_schematic_coverage(
    path: &Path,
    coverage: &mut SchematicReviewCoverage,
    diagnostics: &mut Vec<Value>,
) {
    let (_, tree) = match read_schematic(path) {
        Ok(loaded) => loaded,
        Err(error) => {
            diagnostics.push(json!({
                "code": "schematic_parse_failed",
                "source": path.display().to_string(),
                "message": error.to_string()
            }));
            return;
        }
    };

    let instances = extract_symbol_instances(&tree);
    let lib_syms = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    coverage.symbol_instances += instances.len();
    coverage.named_nets += extract_all_net_labels(&tree)
        .into_iter()
        .map(|label| label.net)
        .collect::<HashSet<_>>()
        .len();

    let mut multi_unit_references = HashSet::new();
    for instance in &instances {
        let Some(lib_symbol) = find_lib_symbol(&lib_syms, instance) else {
            coverage.unresolved_symbols += 1;
            diagnostics.push(json!({
                "code": "unresolved_library_symbol",
                "source": path.display().to_string(),
                "reference": instance.reference,
                "library_symbol": instance.lib_symbol_name(),
                "message": "symbol was skipped by one or more design-review audits"
            }));
            continue;
        };
        coverage.resolved_symbols += 1;

        // A count, not a diagnostic: the audits select the placed unit's own
        // pins, so a multi-unit component is reviewed like any other. It stays
        // in coverage because "which parts here have several units" is what a
        // reader checks this number against.
        if extract_lib_pins(lib_symbol).len()
            > extract_lib_pins_for_unit(lib_symbol, instance.unit).len()
            && multi_unit_references.insert(instance.reference.clone())
        {
            coverage.multi_unit_symbols += 1;
        }
    }
}

fn inspect_board_coverage(path: &Path) -> anyhow::Result<BoardReviewCoverage> {
    let content = std::fs::read_to_string(path)?;
    let tree = parse_sexp(&content)?;
    Ok(BoardReviewCoverage {
        footprints: copperpour_sexp::board::footprints(&tree).len(),
        // Pads are nested inside each footprint, so asking the root for them
        // returned 0 for every board this review has ever run on (#246).
        pads: copperpour_sexp::board::count_pads(&tree),
        named_nets: copperpour_sexp::net::count_distinct_nets(&tree),
    })
}

fn args_for_schematic(args: &Value, path: &Path) -> Value {
    let mut sheet_args = args.clone();
    sheet_args["schematic"] = json!(path.display().to_string());
    sheet_args
}

fn audit_result_json(result: CallToolResult) -> anyhow::Result<Value> {
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
        Some(_) => anyhow::bail!("audit returned non-text content"),
        None => anyhow::bail!("audit returned no content"),
    };
    if result.is_error {
        anyhow::bail!("audit returned an error result: {text}");
    }
    let body: Value = serde_json::from_str(text)?;
    if !body.is_object() {
        anyhow::bail!("audit result was not a JSON object");
    }
    Ok(body)
}

fn schematic_symbol_count(path: &Path) -> anyhow::Result<usize> {
    let (_, tree) = read_schematic(path)?;
    Ok(extract_symbol_instances(&tree).len())
}

fn decorate_file_audit_result(body: &mut Value, symbol_instances: usize) {
    body["schematic_scope"] = json!("file");
    body["status"] = json!("complete");
    body["coverage"] = json!({
        "sheet_instances": 1,
        "audited_sheet_instances": 1,
        "schematic_files": 1,
        "symbol_instances": symbol_instances
    });
    body["diagnostics"] = json!([]);
}

fn sum_sheet_metric(sheet_results: &[Value], key: &str) -> u64 {
    sheet_results
        .iter()
        .filter_map(|result| result.get(key).and_then(Value::as_u64))
        .sum()
}

async fn handle_scoped_schematic_audit(
    audit: StandaloneSchematicAudit,
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let schematic_scope = match crate::tools::sch_components::requested_schematic_scope(args) {
        Ok(scope) => scope,
        Err(error) => return Ok(error),
    };
    let root_path = get_path(args, "schematic")?;

    if schematic_scope == "file" {
        let result = audit.run_file(args, ctx).await?;
        let mut body = audit_result_json(result)?;
        decorate_file_audit_result(&mut body, schematic_symbol_count(&root_path)?);
        return Ok(CallToolResult::text(serde_json::to_string(&body)?));
    }

    let traversal = inspect_hierarchy(&root_path)?;
    let sheet_instances = traversal.sheet_instances;
    let schematic_files = traversal.schematic_files.len();
    let mut diagnostics = traversal.diagnostics;
    let mut sheet_results = Vec::new();
    let mut findings = Vec::new();
    let mut rail_bodies = Vec::new();
    let mut symbol_instances = 0usize;

    for sheet in &traversal.auditable_instances {
        let sheet_args = args_for_schematic(args, &sheet.path);
        let result = match audit.run_file(&sheet_args, ctx).await {
            Ok(result) => result,
            Err(error) => {
                diagnostics.push(json!({
                    "code": "audit_failed",
                    "audit": audit.name(),
                    "source": sheet.path.display().to_string(),
                    "sheet_instance_path": sheet.instance_path,
                    "message": error.to_string()
                }));
                continue;
            }
        };
        let mut body = match audit_result_json(result) {
            Ok(body) => body,
            Err(error) => {
                diagnostics.push(json!({
                    "code": "invalid_audit_result",
                    "audit": audit.name(),
                    "source": sheet.path.display().to_string(),
                    "sheet_instance_path": sheet.instance_path,
                    "message": error.to_string()
                }));
                continue;
            }
        };
        let sheet_symbol_instances = match schematic_symbol_count(&sheet.path) {
            Ok(count) => count,
            Err(error) => {
                diagnostics.push(json!({
                    "code": "schematic_parse_failed",
                    "source": sheet.path.display().to_string(),
                    "sheet_instance_path": sheet.instance_path,
                    "message": error.to_string()
                }));
                continue;
            }
        };
        symbol_instances += sheet_symbol_instances;
        decorate_file_audit_result(&mut body, sheet_symbol_instances);
        body["source"] = json!(sheet.path.display().to_string());
        body["sheet_instance_path"] = json!(sheet.instance_path);
        if matches!(audit, StandaloneSchematicAudit::PowerRails) {
            rail_bodies.push((sheet.path.display().to_string(), body.clone()));
        }
        if let Some(sheet_findings) = body.get_mut("findings").and_then(Value::as_array_mut) {
            for finding in sheet_findings {
                finding["source"] = json!(sheet.path.display().to_string());
                finding["sheet_instance_path"] = json!(sheet.instance_path);
                findings.push(finding.clone());
            }
        }
        sheet_results.push(body);
    }
    match audit {
        StandaloneSchematicAudit::Connections => {
            drop_findings_pulled_on_any_sheet(&mut findings, &sheet_results);
        }
        StandaloneSchematicAudit::PowerRails => {
            findings = pool_global_rail_findings(findings, &rail_bodies);
        }
        StandaloneSchematicAudit::Decoupling | StandaloneSchematicAudit::BomHealth => {}
    }

    let status = if sheet_results.is_empty() {
        "failed"
    } else if diagnostics.is_empty() {
        "complete"
    } else {
        "partial"
    };
    let audited_sheet_instances = sheet_results.len();
    let finding_count = findings.len();
    let mut body = json!({
        "audit": audit.name(),
        "schematic_scope": "hierarchy",
        "status": status,
        "coverage": {
            "sheet_instances": sheet_instances,
            "audited_sheet_instances": audited_sheet_instances,
            "schematic_files": schematic_files,
            "symbol_instances": symbol_instances
        },
        "findings": findings,
        "sheet_results": sheet_results.clone(),
        "diagnostics": diagnostics,
        "summary": format!(
            "{} audit covered {}/{} sheet instances across {} schematic files; {} findings.",
            audit.name(),
            audited_sheet_instances,
            sheet_instances,
            schematic_files,
            finding_count
        )
    });

    match audit {
        StandaloneSchematicAudit::Decoupling => {
            // Preserve the pre-existing field that distinguishes connectivity
            // review from a physical PCB-distance check. `schematic_scope` is
            // the new file-versus-hierarchy contract.
            body["scope"] = json!("schematic_connectivity");
            body["pcb_distance_checked"] = json!(false);
            body["pass_count"] = json!(sum_sheet_metric(&sheet_results, "pass_count"));
            body["total_power_pins"] = json!(sum_sheet_metric(&sheet_results, "total_power_pins"));
        }
        StandaloneSchematicAudit::Connections => {}
        StandaloneSchematicAudit::PowerRails => {
            body["power_nets"] = json!(
                sheet_results
                    .iter()
                    .filter_map(|result| result.get("power_nets").and_then(Value::as_array))
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
            );
        }
        StandaloneSchematicAudit::BomHealth => {
            for key in [
                "total_components",
                "missing_mpn",
                "missing_footprint",
                "missing_value",
            ] {
                body[key] = json!(sum_sheet_metric(&sheet_results, key));
            }
        }
    }

    Ok(CallToolResult::text(serde_json::to_string(&body)?))
}

async fn handle_run_design_review(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    info!(target: "copperpour_core::tools::design_review", "[BETA] Running full design review");
    let severity_filter = args["severity_filter"].as_str().unwrap_or("warning");
    let min_rank = crate::tools::severity_rank(severity_filter);

    let root_path = get_path(args, "schematic")?;
    let traversal = inspect_hierarchy(&root_path)?;
    let mut diagnostics = traversal.diagnostics;
    let mut schematic_coverage = SchematicReviewCoverage {
        sheet_instances: traversal.sheet_instances,
        schematic_files: traversal.schematic_files.len(),
        ..SchematicReviewCoverage::default()
    };
    for sheet in &traversal.auditable_instances {
        // A reused child file represents a distinct KiCad sheet instance each
        // time it appears. Count its symbols and named nets once per instance,
        // while the file-level audit calls below remain deduplicated.
        inspect_schematic_coverage(&sheet.path, &mut schematic_coverage, &mut diagnostics);
    }

    let mut audits = vec![
        AuditAggregate::new("decoupling"),
        AuditAggregate::new("connections"),
        AuditAggregate::new("power_rails"),
        AuditAggregate::new("bom_health"),
    ];

    let mut connection_bodies = Vec::new();
    let mut rail_bodies = Vec::new();
    for schematic_path in &traversal.schematic_files {
        let sheet_args = args_for_schematic(args, schematic_path);

        let result = handle_audit_decoupling_file(&sheet_args, ctx).await;
        audits[0].record(schematic_path, result, &mut diagnostics);
        let result = handle_audit_connections_file(&sheet_args, ctx).await;
        connection_bodies.extend(result.as_ref().ok().and_then(result_body));
        audits[1].record(schematic_path, result, &mut diagnostics);
        let result = handle_audit_power_rails_file(&sheet_args, ctx).await;
        if let Some(body) = result.as_ref().ok().and_then(result_body) {
            rail_bodies.push((schematic_path.display().to_string(), body));
        }
        audits[2].record(schematic_path, result, &mut diagnostics);
        let result = handle_check_bom_health_file(&sheet_args, ctx).await;
        audits[3].record(schematic_path, result, &mut diagnostics);
    }
    drop_findings_pulled_on_any_sheet(&mut audits[1].findings, &connection_bodies);
    audits[2].findings =
        pool_global_rail_findings(std::mem::take(&mut audits[2].findings), &rail_bodies);

    if schematic_coverage.symbol_instances == 0 {
        diagnostics.push(json!({
            "code": "zero_symbol_instances",
            "source": root_path.display().to_string(),
            "message": "no symbol instances were found in the schematic hierarchy"
        }));
    }
    if schematic_coverage.named_nets == 0 {
        diagnostics.push(json!({
            "code": "zero_named_nets",
            "source": root_path.display().to_string(),
            "message": "no named nets were found in the schematic hierarchy"
        }));
    }

    let mut board_coverage = None;
    let mut drc_summary = None;
    let mut project_settings = json!(super::board_source::FROM_UNAVAILABLE);
    if let Some(board) = args["board"].as_str() {
        let board_path = PathBuf::from(board);
        match inspect_board_coverage(&board_path) {
            Ok(coverage) => {
                if coverage.footprints == 0 {
                    diagnostics.push(json!({
                        "code": "zero_footprints",
                        "source": board_path.display().to_string(),
                        "message": "the supplied board contains no footprints"
                    }));
                } else if coverage.pads == 0 {
                    // A board with footprints and no pads is not a design, it
                    // is a failed read. #185 added the zero-footprint and
                    // zero-net diagnostics and missed this one, so an
                    // impossible pad count was absorbed into a "complete"
                    // review that then said LOOKS GOOD (#246).
                    diagnostics.push(json!({
                        "code": "zero_pads",
                        "source": board_path.display().to_string(),
                        "message": format!(
                            "the supplied board has {} footprints but no pads; \
                             the board was not read correctly, so this review \
                             cannot speak for it",
                            coverage.footprints
                        )
                    }));
                }
                board_coverage = Some(coverage);
            }
            Err(error) => diagnostics.push(json!({
                "code": "board_parse_failed",
                "source": board_path.display().to_string(),
                "message": error.to_string()
            })),
        }

        let mut manufacturing = AuditAggregate::new("manufacturing");
        let result = handle_audit_manufacturing(args, ctx).await;
        if let Some(body) = result.as_ref().ok().and_then(result_body) {
            // A check the audit could not run, such as the minimum track width.
            diagnostics.extend(
                body["diagnostics"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            project_settings = body["sources"]["project_settings"].clone();
        }
        manufacturing.record(&board_path, result, &mut diagnostics);
        audits.push(manufacturing);

        // KiCad's own DRC is the authority on whether a board is clean, and
        // this review never asked it. It ran four schematic audits plus a DFM
        // check, found nothing, and said LOOKS GOOD about a board carrying 25
        // DRC errors and an unrouted net (#247). A review that has not
        // consulted DRC has not reviewed the board.
        match cli::run_drc(&ctx.config.kicad_cli, &board_path, false).await {
            Ok(report) => {
                for missing in report.missing_categories() {
                    // Parity is null for one of two reasons, and the fix is
                    // different: an older kicad-cli, or no schematic beside
                    // the board for it to compare against (#516).
                    let message = match (missing, &report.schematic_parity_diagnostic) {
                        ("schematic_parity", Some(reason)) => format!(
                            "schematic parity was not checked: {reason}; this review \
                             cannot speak to whether the board matches its schematic"
                        ),
                        _ => format!(
                            "kicad-cli did not report '{missing}', so this review \
                             cannot speak to that class of problem"
                        ),
                    };
                    diagnostics.push(json!({
                        "code": "drc_category_not_reported",
                        "source": board_path.display().to_string(),
                        "message": message
                    }));
                }
                drc_summary = Some(super::drc::readiness_summary(&report));
                let mut drc = AuditAggregate::new("drc");
                drc.requested += 1;
                drc.completed += 1;
                drc.findings.extend(report.all().map(|violation| {
                    json!({
                        "severity": violation.severity,
                        "category": "drc",
                        "rule": violation.rule,
                        "message": violation.description,
                        "location": violation.pos.as_ref().map(|p| json!({ "x": p.x, "y": p.y })),
                        "items": violation.items,
                    })
                }));
                audits.push(drc);
            }
            Err(error) => diagnostics.push(json!({
                "code": "drc_unavailable",
                "source": board_path.display().to_string(),
                "message": format!(
                    "DRC could not run, so no verdict here accounts for design \
                     rule violations or unrouted nets: {error:#}"
                )
            })),
        }
    }

    let audit_summaries = audits
        .iter()
        .map(|audit| (audit.name.to_string(), audit.summary()))
        .collect::<serde_json::Map<_, _>>();
    let completed_audits = audits.iter().map(|audit| audit.completed).sum::<usize>();
    let failed_audits = audits.iter().map(|audit| audit.failed).sum::<usize>();
    let mut all_findings = audits
        .iter()
        .flat_map(|audit| audit.findings.iter().cloned())
        .collect::<Vec<_>>();

    // Collect and filter findings
    let mut error_count = 0;
    let mut warning_count = 0;
    let mut info_count = 0;

    for finding in &all_findings {
        match finding["severity"].as_str().unwrap_or("info") {
            "error" => error_count += 1,
            "warning" => warning_count += 1,
            _ => info_count += 1,
        }
    }
    all_findings.retain(|finding| {
        crate::tools::severity_rank(finding["severity"].as_str().unwrap_or("info")) >= min_rank
    });

    // Sort by severity (errors first)
    all_findings.sort_by_key(|finding| {
        std::cmp::Reverse(crate::tools::severity_rank(
            finding["severity"].as_str().unwrap_or(""),
        ))
    });

    let status = if completed_audits == 0 {
        "failed"
    } else if failed_audits > 0 || !diagnostics.is_empty() {
        "partial"
    } else {
        "complete"
    };
    let verdict = if status != "complete" {
        "INCOMPLETE — review could not evaluate the full design"
    } else if error_count > 0 {
        "NOT READY — critical issues must be fixed before manufacturing"
    } else if warning_count > 0 {
        "NEEDS ATTENTION — review warnings before manufacturing"
    } else {
        "LOOKS GOOD — no critical issues found"
    };

    let requested_audits = audits.iter().map(|audit| audit.requested).sum::<usize>();
    let retry = if status == "complete" {
        None
    } else {
        Some(json!({
            "safe": true,
            "scope": "failed_checks",
            "instruction": "rerun only the unavailable or failed checks after resolving their diagnostics"
        }))
    };
    let outcome_status = match status {
        "complete" => crate::outcome::OutcomeStatus::Complete,
        "partial" => crate::outcome::OutcomeStatus::Partial,
        _ => crate::outcome::OutcomeStatus::Failed,
    };
    let mut outcome = crate::outcome::summary(
        outcome_status,
        root_path.display().to_string(),
        "saved_schematic_hierarchy_and_optional_saved_board",
        requested_audits,
        completed_audits,
        failed_audits,
        retry,
    );
    outcome["diagnostic_count"] = json!(diagnostics.len());

    let (sources, source_evidence) = if let Some(board) = args["board"].as_str() {
        let board_path = PathBuf::from(board);
        let evidence = if board_coverage.is_some() || drc_summary.is_some() {
            super::board_source::saved_snapshot_evidence(ctx, &board_path)
        } else {
            super::board_source::saved_board_unavailable_evidence(ctx, &board_path)
        };
        (
            json!({
                "schematic": super::board_source::FROM_SAVED_SCHEMATIC,
                "board": if board_coverage.is_some() {
                    super::board_source::FROM_SAVED_BOARD
                } else {
                    super::board_source::FROM_UNAVAILABLE
                },
                "drc": if drc_summary.is_some() {
                    super::board_source::FROM_KICAD_CLI
                } else {
                    super::board_source::FROM_UNAVAILABLE
                },
                "project_settings": project_settings,
            }),
            evidence,
        )
    } else {
        (
            json!({
                "schematic": super::board_source::FROM_SAVED_SCHEMATIC,
            }),
            super::board_source::schematic_only_evidence(),
        )
    };
    let mut body = json!({
        "design_review": {
            "status": status,
            "verdict": verdict,
            "errors": error_count,
            "warnings": warning_count,
            "info": info_count,
            "severity_filter": severity_filter,
            "findings": all_findings,
            "audits": audit_summaries,
            "coverage": {
                "schematic": {
                    "sheet_instances": schematic_coverage.sheet_instances,
                    "schematic_files": schematic_coverage.schematic_files,
                    "symbol_instances": schematic_coverage.symbol_instances,
                    "resolved_symbols": schematic_coverage.resolved_symbols,
                    "unresolved_symbols": schematic_coverage.unresolved_symbols,
                    "named_nets": schematic_coverage.named_nets,
                    "multi_unit_symbols": schematic_coverage.multi_unit_symbols
                },
                "board": board_coverage.map(|coverage| json!({
                    "footprints": coverage.footprints,
                    "pads": coverage.pads,
                    "named_nets": coverage.named_nets
                }))
            },
            // Null when no board was supplied, or when DRC could not run
            // — in the latter case `diagnostics` says so and the verdict
            // is INCOMPLETE. Never zero: this review must not be able to
            // imply a clean board it did not check.
            "drc": drc_summary,
            "diagnostics": diagnostics
        }
    });
    let source_evidence =
        super::board_source::with_saved_schematic_evidence(source_evidence, Some(&root_path));
    super::board_source::provenance(&mut body, sources, source_evidence);

    Ok(crate::outcome::attach(
        CallToolResult::text(serde_json::to_string(&body).unwrap()),
        outcome,
    ))
}

// ─── BOM health check ───────────────────────────────────────────────────────

async fn handle_check_bom_health_file(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    info!(target: "copperpour_core::tools::design_review", schematic = %sch_path.display(), "[BETA] Running BOM health check");

    let sch = cse::Schematic::load(&sch_path)
        .map_err(|e| anyhow::anyhow!("Failed to load schematic: {e}"))?;

    let mut findings = Vec::new();
    let mut total_components = 0;
    let mut missing_mpn = 0;
    let mut missing_footprint = 0;
    let mut missing_value = 0;

    for sym in sch.symbols.iter() {
        let reference = match sym.reference() {
            Some(r) => r,
            None => continue,
        };

        if crate::tools::is_power_symbol_reference(reference) {
            continue;
        }
        total_components += 1;

        let value = sym.value_str().unwrap_or("");

        // Check for missing value
        if value.is_empty() || value == "~" {
            missing_value += 1;
            findings.push(AuditFinding {
                severity: "warning",
                category: "bom",
                component: Some(reference.to_owned()),
                issue: format!("{} has no value assigned", reference),
                recommendation: "Set the component value (e.g., '100nF', '10k', 'STM32F411')"
                    .to_string(),
            });
        }

        // Check for missing footprint
        let footprint = sym.footprint().unwrap_or("");
        if footprint.is_empty() || footprint == "~" {
            missing_footprint += 1;
            findings.push(AuditFinding {
                severity: "error",
                category: "bom",
                component: Some(reference.to_owned()),
                issue: format!("{} ({}) has no footprint assigned", reference, value),
                recommendation: "Assign a footprint before PCB layout".to_string(),
            });
        }

        // Check for missing MPN (per-component check via properties)
        let has_mpn = sym.property("MPN").is_some() || sym.property("LCSC").is_some();
        if reference.starts_with('U') && !has_mpn {
            missing_mpn += 1;
            findings.push(AuditFinding {
                severity: "warning",
                category: "bom",
                component: Some(reference.to_owned()),
                issue: format!(
                    "{} ({}) has no MPN (Manufacturer Part Number)",
                    reference, value
                ),
                recommendation:
                    "Add an MPN property for accurate BOM generation and supply chain lookup"
                        .to_string(),
            });
        }
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "audit": "bom_health",
            "total_components": total_components,
            "missing_mpn": missing_mpn,
            "missing_footprint": missing_footprint,
            "missing_value": missing_value,
            "findings": findings,
            "summary": format!(
                "{} components, {} issues. {} missing footprints, {} missing values.",
                total_components, findings.len(), missing_footprint, missing_value
            )
        }))
        .unwrap(),
    ))
}

// ─── Helper functions ────────────────────────────────────────────────────────

/// A pin the decoupling audit treats as a supply input.
///
/// KiCad's electrical type decides: a `power_in` pin is one, whatever it is
/// called (`IOVDD`, `VREG_IN`). The name list is only for pins typed
/// `unspecified` or `passive`, as many imported symbols' supply pins are. Any
/// other type is not one, so a bidirectional `3V3_EN` or a module's
/// `power_out` `3V3` is not audited (#120).
fn is_supply_pin(pin: &copperpour_sexp::schematic::LibPin) -> bool {
    match pin.electrical_type.as_str() {
        "power_in" => true,
        "unspecified" | "passive" | "" => is_power_pin_name(&pin.name),
        _ => false,
    }
}

/// A ground name, as KiCad's ERC reads a power pin's name and its net's
/// (`ERC_TESTER::TestGroundPins`, `eeschema/erc/erc.cpp`).
fn is_ground_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.contains("GND")
        || upper == "EARTH"
        || upper.starts_with("EARTH_")
        || upper == "VSS"
        || upper == "VSSA"
}

fn is_power_pin_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.starts_with("VCC")
        || upper.starts_with("VDD")
        || upper.starts_with("VBUS")
        || upper.starts_with("V+")
        || upper.starts_with("VIN")
        || upper.starts_with("3V3")
        || upper.starts_with("5V")
        || upper.starts_with("1V")
        || upper.starts_with("2V")
        || upper == "AVCC"
        || upper == "AVDD"
        || upper == "DVCC"
        || upper == "DVDD"
        || upper.starts_with("VCAP")
        || upper.starts_with("VREF")
        || upper.contains("POWER")
        || upper.contains("PWR")
}

fn has_i2c_pins(pins: &[PlacedPin]) -> bool {
    let names: Vec<String> = pins.iter().map(|(p, _)| p.name.to_uppercase()).collect();
    names.iter().any(|n| n.contains("SDA")) && names.iter().any(|n| n.contains("SCL"))
}

/// One pin of one placed unit, with the transform that put it on the sheet.
type PlacedPin = (
    copperpour_sexp::schematic::LibPin,
    copperpour_sexp::geometry::PinTransform,
);

/// A placed unit and the pins it draws — one entry of [`placed_pins_by_reference`].
type PlacedUnit = (copperpour_sexp::schematic::SymbolInstance, Vec<PlacedPin>);

/// Every net a placed unit's pins reach, as graph roots.
///
/// Nets come from the shared net graph, so a pin reaches its net along the
/// wires and junctions it is drawn with, and a rail named by a power symbol is
/// a net like any other. The audits used to scan the file for a label within
/// 0.5 mm of the pin, which followed neither.
///
/// Roots rather than names, because an audit asks whether two pins are on *one
/// net* and a net can carry more than one name. Comparing names made a rail
/// named by both a power symbol and a label fail that comparison against
/// itself, reporting the name the capacitors did not resolve to as an
/// undecoupled rail of its own. A pin on an unnamed net has a root like any
/// other and is counted here; it is the reporting sites that need a name.
///
/// `pins` comes from [`placed_pins_by_reference`], so it holds this unit's pins
/// only: a triode of an ECC83 does not report the heater's net at its own
/// coordinates (#182).
fn pin_net_roots(graph: &mut NetGraph, pins: &[PlacedPin]) -> HashSet<NetRoot> {
    pins.iter()
        .map(|(pin, transform)| {
            let (px, py) = graph.pin_position(pin, *transform);
            graph.root_at(px, py)
        })
        .collect()
}

/// The net each hidden `power_in` pin names, as a power symbol's label.
///
/// KiCad makes such a pin of a symbol that is not a power symbol a global net
/// of the pin's name (`SCH_PIN::IsGlobalPower`, `eeschema/sch_pin.cpp:357-373`),
/// so a hidden `+3V3` pin is on the `+3V3` rail with nothing drawn to it. Without
/// these the pin sits alone at its own end and is reported undecoupled.
fn hidden_power_pin_labels(placed: &[PlacedUnit]) -> Vec<Label> {
    placed
        .iter()
        .filter(|(inst, _)| !is_power_symbol_reference(&inst.reference))
        .flat_map(|(inst, pins)| {
            pins.iter()
                .filter(|(pin, _)| {
                    pin.hidden && pin.electrical_type == "power_in" && !pin.name.is_empty()
                })
                .map(move |(pin, transform)| {
                    let (x, y) = schematic_pin_endpoint(pin, *transform);
                    Label {
                        kind: LabelKind::PowerSymbol,
                        net: pin.name.clone(),
                        x,
                        y,
                        rotation: 0.0,
                        uuid: inst.uuid.clone(),
                    }
                })
        })
        .collect()
}

/// `C1` is a capacitor, `CN1` is a connector.
fn is_capacitor(inst: &copperpour_sexp::schematic::SymbolInstance) -> bool {
    inst.reference.starts_with('C') && !inst.reference.starts_with("CN")
}

/// Whether a capacitor's value reads as bulk capacitance (>= 10uF).
///
/// The `10µ`/`22µ`/`47µ` arms never match — `to_uppercase` maps U+00B5 MICRO
/// SIGN to Greek `Μ`. Left as found: that is a value-parsing bug, not a
/// net-resolution one.
fn is_bulk_capacitor_value(value: &str) -> bool {
    let upper = value.to_uppercase();
    upper.contains("10U")
        || upper.contains("22U")
        || upper.contains("47U")
        || upper.contains("100U")
        || upper.contains("220U")
        || upper.contains("470U")
        || upper.contains("1000U")
        || upper.contains("10µ")
        || upper.contains("22µ")
        || upper.contains("47µ")
}

/// Nets with a capacitor on them, and the subset carrying bulk capacitance
/// (>= 10uF). One pass, since the second is a subset of the first.
fn capacitor_nets(
    graph: &mut NetGraph,
    placed: &[PlacedUnit],
) -> (HashSet<NetRoot>, HashSet<NetRoot>) {
    let mut all = HashSet::new();
    let mut bulk = HashSet::new();
    for (inst, pins) in placed.iter().filter(|(inst, _)| is_capacitor(inst)) {
        let nets = pin_net_roots(graph, pins);
        if is_bulk_capacitor_value(&inst.value) {
            bulk.extend(nets.iter().cloned());
        }
        all.extend(nets);
    }
    (all, bulk)
}

/// Nets with a test point on them.
fn test_point_nets(graph: &mut NetGraph, placed: &[PlacedUnit]) -> HashSet<NetRoot> {
    let is_test_point = |inst: &copperpour_sexp::schematic::SymbolInstance| {
        inst.reference.starts_with("TP") || inst.value.to_uppercase().contains("TESTPOINT")
    };
    let mut nets = HashSet::new();
    for (_, pins) in placed.iter().filter(|(inst, _)| is_test_point(inst)) {
        nets.extend(pin_net_roots(graph, pins));
    }
    nets
}

/// The `check` of a connection finding.
const I2C_PULL_UP: &str = "i2c_pull_up";
const RESET_PULL_UP: &str = "reset_pull_up";

/// The nets resistors tie to a rail, and those they tie to ground, the rail and
/// the ground included.
#[derive(Default)]
struct ResistorPulls {
    up: HashSet<NetRoot>,
    down: HashSet<NetRoot>,
}

/// Every net a resistor pulls: one of its ends is on a rail or on ground, so
/// the net at its other end is pulled there.
///
/// A rail is a net with a part's supply pin on it, whatever it is called
/// (`IOVDD`), or one whose name reads like a rail. A ground pin is `power_in`
/// too, so a net with one on it, or with a ground name, is ground and not a
/// rail. A power symbol's pin is `power_in` on a rail and on ground alike, so
/// it says nothing here; the symbol counts through the name it gives its net.
///
/// Built once per sheet. Asking per pin instead re-walked every resistor on
/// the sheet for each I2C or reset pin found.
fn resistor_pulls(graph: &mut NetGraph, placed: &[PlacedUnit]) -> ResistorPulls {
    let mut supplied = HashSet::new();
    let mut grounded = HashSet::new();
    for (pin, transform) in placed
        .iter()
        .filter(|(inst, _)| !is_power_symbol_reference(&inst.reference))
        .flat_map(|(_, pins)| pins)
    {
        if is_supply_pin(pin) {
            let (px, py) = graph.pin_position(pin, *transform);
            let root = graph.root_at(px, py);
            if is_ground_name(&pin.name) {
                grounded.insert(root);
            } else {
                supplied.insert(root);
            }
        }
    }

    let mut pulls = ResistorPulls::default();
    let resistors: Vec<_> = placed
        .iter()
        .filter(|(inst, _)| inst.reference.starts_with('R'))
        .flat_map(|(_, pins)| resistor_ends(graph, pins))
        .collect();
    for nets in resistors {
        // Both ends on one net: it pulls that net nowhere.
        if nets[0] == nets[1] {
            continue;
        }
        let (mut on_a_rail, mut on_ground) = (false, false);
        for root in &nets {
            // Every name on the net, not the winning one: a rail KiCad calls
            // `SYS` because a global label outranks its `+3V3` symbol is still
            // the rail this resistor pulls to.
            let names = graph.aliases_of_root(*root);
            if grounded.contains(root) || names.iter().any(|name| is_ground_name(name)) {
                on_ground = true;
            } else if supplied.contains(root) || names.iter().any(|name| is_power_net_name(name)) {
                on_a_rail = true;
            }
        }
        if on_a_rail {
            pulls.up.extend(&nets);
        }
        if on_ground {
            pulls.down.extend(&nets);
        }
    }
    pulls
}

/// The nets at the two ends of each resistor in a placed unit.
///
/// A unit of two pins is one resistor. In a larger one KiCad's pin names tell
/// the resistors apart: `R1.1` and `R1.2` are the ends of one
/// (`Device:R_Pack04`), and `common` is an end of every one
/// (`Device:R_Network04`). Where no name tells (`Device:VoltageDivider`),
/// there is none here, so the part hides no missing pull-up.
fn resistor_ends(graph: &mut NetGraph, pins: &[PlacedPin]) -> Vec<[NetRoot; 2]> {
    let named = |name: &str| pins.iter().find(|(pin, _)| pin.name == name);
    let resistors: Vec<[&PlacedPin; 2]> = if let [one, other] = pins {
        vec![[one, other]]
    } else if let Some(common) = named("common") {
        pins.iter()
            .filter(|(pin, _)| pin.name != "common")
            .map(|end| [common, end])
            .collect()
    } else {
        pins.iter()
            .filter_map(|end| {
                let resistor = end.0.name.strip_suffix(".1")?;
                Some([end, named(&format!("{resistor}.2"))?])
            })
            .collect()
    };
    resistors
        .into_iter()
        .map(|ends| {
            ends.map(|(pin, transform)| {
                let (px, py) = graph.pin_position(pin, *transform);
                graph.root_at(px, py)
            })
        })
        .collect()
}

/// One rail of the sheet: the net's graph root, and what that net is called.
struct PowerRail {
    root: NetRoot,
    /// The name KiCad would print for this net.
    name: String,
    /// Every name on it. The ground skips read all of them: a rail a power
    /// symbol calls `GND` and a global label calls `RETURN` is still ground,
    /// even though the global label wins the name.
    names: BTreeSet<String>,
    /// Named by a power symbol or a global label, so one net across every
    /// sheet of the design rather than this sheet's alone.
    global: bool,
}

impl PowerRail {
    fn any_name_contains(&self, needle: &str) -> bool {
        self.names
            .iter()
            .any(|name| name.to_uppercase().contains(needle))
    }
}

/// The power rails on the sheet: every net a power symbol names, plus every
/// label whose name reads like a rail.
///
/// `labels` must be `extract_all_net_labels` — a `+3V3` symbol names a rail
/// exactly as a label does. `PWR_FLAG` is not a rail and does not appear: its
/// pin is `power_out`, which the extractor skips.
///
/// One rail per *net*, not per name. A rail named by both a `+3V3` power symbol
/// and a `VCC` label is one net that KiCad calls `+3V3`, and listing it twice
/// made every audit below report the name the capacitors did not resolve to as
/// a rail with nothing on it. The name is [`NetGraph::name_of_root`]'s, so it is
/// the one KiCad's netlister would print.
fn power_rails(graph: &mut NetGraph, labels: &[Label]) -> Vec<PowerRail> {
    // Which nets are rails, and what each is known as, are separate questions,
    // asked in that order. Collecting names while deciding made the answer
    // depend on label order: a rail claimed by the `+3V3` symbol lost the `VCC`
    // label read before it.
    let mut rail_roots: BTreeSet<NetRoot> = BTreeSet::new();
    for label in labels {
        if label.kind == LabelKind::PowerSymbol || is_power_net_name(&label.net) {
            rail_roots.insert(graph.root_at(label.x, label.y));
        }
    }
    let mut rails: Vec<PowerRail> = rail_roots
        .into_iter()
        .map(|root| {
            let names = graph.aliases_of_root(root);
            PowerRail {
                name: graph
                    .name_of_root(root)
                    .or_else(|| names.iter().next().cloned())
                    .unwrap_or_default(),
                root,
                names,
                global: graph.primary_name_is_global(root),
            }
        })
        .collect();
    rails.sort_by(|a, b| a.name.cmp(&b.name).then(a.root.cmp(&b.root)));
    rails
}

fn is_power_net_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.starts_with("VCC")
        || upper.starts_with("VDD")
        || upper.starts_with("3V3")
        || upper.starts_with("5V")
        || upper.starts_with("12V")
        || upper.starts_with("VBUS")
        || upper == "GND"
        || upper == "DGND"
        || upper == "AGND"
        || upper.starts_with("+")
        || upper.starts_with("V+")
}

fn check_silkscreen_overlap(
    _content: &str,
    tree: &copperpour_sexp::parser::SexpNode,
) -> Vec<AuditFinding> {
    // Simplified check: look for footprints that are very close together
    // A full implementation would check bounding boxes of silkscreen elements
    let fps = tree.find_all("footprint");
    let mut findings = Vec::new();

    let positions: Vec<(String, f64, f64)> = fps
        .iter()
        .filter_map(|fp| {
            let reference = fp.property_value("Reference")?.to_string();
            let (x, y, _) = copperpour_sexp::board::footprint_placement(fp).ok()?;
            Some((reference, x, y))
        })
        .collect();

    for i in 0..positions.len() {
        for j in (i + 1)..positions.len() {
            let (ref ref_a, xa, ya) = positions[i];
            let (ref ref_b, xb, yb) = positions[j];
            let dist = ((xa - xb).powi(2) + (ya - yb).powi(2)).sqrt();
            if dist < 1.0 {
                // Less than 1mm apart
                findings.push(AuditFinding {
                    severity: "warning",
                    category: "dfm",
                    component: Some(format!("{}, {}", ref_a, ref_b)),
                    issue: format!(
                        "{} and {} are only {:.2}mm apart — possible silkscreen overlap or assembly issue",
                        ref_a, ref_b, dist
                    ),
                    recommendation: "Increase spacing between components to at least 1mm for reliable assembly".to_string(),
                });
            }
        }
    }
    findings
}

/// The JSON body of a successful audit result, or `None` for an error or a
/// body that is not JSON (which `AuditAggregate::record` then reports).
fn result_body(result: &CallToolResult) -> Option<Value> {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) if !result.is_error => {
            serde_json::from_str(text).ok()
        }
        _ => None,
    }
}

fn extract_findings(result: &CallToolResult) -> Result<Vec<Value>, String> {
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
        Some(_) => return Err("audit returned non-text content".to_string()),
        None => return Err("audit returned no content".to_string()),
    };
    if result.is_error {
        return Err(format!("audit returned an error result: {text}"));
    }

    let parsed = serde_json::from_str::<Value>(text)
        .map_err(|error| format!("audit result was not valid JSON: {error}"))?;
    let findings = parsed
        .get("findings")
        .and_then(Value::as_array)
        .ok_or_else(|| "audit result did not contain a findings array".to_string())?;
    if findings.iter().any(|finding| !finding.is_object()) {
        return Err("audit findings must be JSON objects".to_string());
    }
    Ok(findings.clone())
}

/// A context with no `kicad_cli`, no board and no project — every field of
/// `ServerConfig` at its default. Both test modules below run tools that only
/// read a schematic off disk.
#[cfg(test)]
use copperpour_tool_api::test_support::test_ctx;

#[cfg(test)]
mod review_completion_tests {
    use super::*;
    use copperpour_sexp::schematic::HierarchicalSheetSpec;
    use copperpour_sexp::schematic::{format_blank_schematic, format_hierarchical_sheet};
    use tempfile::TempDir;

    fn single_unit_schematic(footprint: &str) -> String {
        format!(
            r#"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols
    (symbol "Device:R"
      (property "Reference" "R" (at 0 0 0))
      (property "Value" "R" (at 0 0 0))
      (symbol "R_1_1"
        (pin passive line (at 0 0 0) (length 2.54) (name "~") (number "1"))
      )
    )
  )
  (label "SIG" (at 20 20 0) (uuid "22222222-2222-4222-8222-222222222222"))
  (symbol
    (lib_id "Device:R")
    (at 20 20 0)
    (unit 1)
    (in_bom yes)
    (on_board yes)
    (dnp no)
    (uuid "33333333-3333-4333-8333-333333333333")
    (property "Reference" "R1" (at 20 20 0))
    (property "Value" "10k" (at 20 20 0))
    (property "Footprint" "{footprint}" (at 20 20 0))
    (pin "1" (uuid "44444444-4444-4444-8444-444444444444"))
  )
)
"#
        )
    }

    fn multi_unit_schematic() -> String {
        r#"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols
    (symbol "Logic:DUAL"
      (property "Reference" "U" (at 0 0 0))
      (property "Value" "DUAL" (at 0 0 0))
      (symbol "DUAL_1_1"
        (pin input line (at 0 0 0) (length 2.54) (name "A") (number "1"))
      )
      (symbol "DUAL_2_1"
        (pin output line (at 0 0 0) (length 2.54) (name "Y") (number "2"))
      )
    )
  )
  (label "SIG" (at 20 20 0) (uuid "22222222-2222-4222-8222-222222222222"))
  (symbol
    (lib_id "Logic:DUAL")
    (at 20 20 0)
    (unit 1)
    (in_bom yes)
    (on_board yes)
    (dnp no)
    (uuid "33333333-3333-4333-8333-333333333333")
    (property "Reference" "U1" (at 20 20 0))
    (property "Value" "DUAL" (at 20 20 0))
    (property "Footprint" "Package_DIP:DIP-8_W7.62mm" (at 20 20 0))
    (property "MPN" "TEST-DUAL" (at 20 20 0))
    (pin "1" (uuid "44444444-4444-4444-8444-444444444444"))
  )
)
"#
        .to_string()
    }

    fn unresolved_symbol_schematic() -> String {
        r#"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols)
  (label "SIG" (at 20 20 0) (uuid "22222222-2222-4222-8222-222222222222"))
  (symbol
    (lib_id "Missing:Part")
    (at 20 20 0)
    (unit 1)
    (in_bom yes)
    (on_board yes)
    (dnp no)
    (uuid "33333333-3333-4333-8333-333333333333")
    (property "Reference" "R1" (at 20 20 0))
    (property "Value" "10k" (at 20 20 0))
    (property "Footprint" "Resistor_SMD:R_0603_1608Metric" (at 20 20 0))
  )
)
"#
        .to_string()
    }

    fn root_with_child(file: &str) -> String {
        let mut root = format_blank_schematic();
        let insert_at = root.rfind(')').expect("blank schematic has a root close");
        let block = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "Power",
            file,
            x: 20.0,
            y: 20.0,
            width: 80.0,
            height: 50.0,
            project_name: "root",
            parent_instance_path: "/11111111-1111-4111-8111-111111111111",
            page: "2",
        });
        root.insert_str(insert_at, &block);
        root
    }

    fn root_with_reused_child(file: &str) -> String {
        let mut root = root_with_child(file);
        let insert_at = root.rfind(')').expect("blank schematic has a root close");
        let block = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "Power B",
            file,
            x: 120.0,
            y: 20.0,
            width: 80.0,
            height: 50.0,
            project_name: "root",
            parent_instance_path: "/11111111-1111-4111-8111-111111111111",
            page: "3",
        });
        root.insert_str(insert_at, &block);
        root
    }

    fn tool_json(result: CallToolResult) -> Value {
        assert!(!result.is_error, "audit must return a structured result");
        crate::test_support::result_json(&result)
    }

    fn review_json(result: CallToolResult) -> Value {
        assert!(
            !result.is_error,
            "incomplete review is a verdict, not a tool error"
        );
        crate::test_support::result_json(&result)
    }

    async fn review(schematic: &Path, board: Option<&Path>) -> Value {
        let mut args = json!({"schematic": schematic.display().to_string()});
        if let Some(board) = board {
            args["board"] = json!(board.display().to_string());
        }
        review_json(handle_run_design_review(&args, &test_ctx()).await.unwrap())
    }

    #[test]
    fn audit_errors_and_shape_mismatches_are_not_empty_successes() {
        assert!(extract_findings(&CallToolResult::error("boom")).is_err());
        assert!(
            extract_findings(&CallToolResult::text("{}"))
                .unwrap_err()
                .contains("findings array")
        );
        assert!(
            extract_findings(&CallToolResult::text(r#"{"findings":["not an object"]}"#))
                .unwrap_err()
                .contains("JSON objects")
        );
    }

    #[tokio::test]
    async fn blank_schematic_is_incomplete_instead_of_looking_good() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("blank.kicad_sch");
        std::fs::write(&root, format_blank_schematic()).unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "partial");
        assert_eq!(
            report["verdict"],
            "INCOMPLETE — review could not evaluate the full design"
        );
        assert_eq!(report["coverage"]["schematic"]["symbol_instances"], 0);
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "zero_symbol_instances")
        );
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "zero_named_nets")
        );
    }

    #[tokio::test]
    async fn hierarchical_child_is_included_in_coverage_and_audits() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root.kicad_sch");
        let child = tmp.path().join("power.kicad_sch");
        std::fs::write(&root, root_with_child("power.kicad_sch")).unwrap();
        std::fs::write(&child, single_unit_schematic("")).unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["coverage"]["schematic"]["sheet_instances"], 2);
        assert_eq!(report["coverage"]["schematic"]["schematic_files"], 2);
        assert_eq!(report["coverage"]["schematic"]["symbol_instances"], 1);
        assert_ne!(report["verdict"], "LOOKS GOOD — no critical issues found");
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| finding["source"] == child.display().to_string())
        );
    }

    /// One sheet pulls `C` up, a second also calls it `B`, and a third calls
    /// `B` also `A`.
    #[test]
    fn a_pulled_net_is_followed_through_its_global_names() {
        let finding = |net| json!({"check": I2C_PULL_UP, "net": net, "global_net": true});
        let mut findings = vec![finding("A"), finding("D")];
        let bodies = [
            json!({"global_net_aliases": [["A", "B"]]}),
            json!({"global_net_aliases": [["B", "C"]]}),
            json!({"pulled_up_global_nets": ["C"]}),
        ];
        drop_findings_pulled_on_any_sheet(&mut findings, &bodies);
        assert_eq!(findings, [finding("D")]);
    }

    #[test]
    fn every_standalone_schematic_audit_declares_hierarchy_scope() {
        for name in [
            "audit_decoupling",
            "audit_connections",
            "audit_power_rails",
            "check_bom_health",
        ] {
            let tool = tools()
                .into_iter()
                .find(|tool| tool.name == name)
                .expect("standalone audit must exist");
            assert_eq!(
                tool.input_schema["properties"]["schematic_scope"]["enum"],
                json!(["file", "hierarchy"]),
                "{name} must make its schematic scope explicit"
            );
            assert_eq!(
                tool.input_schema["properties"]["schematic_scope"]["default"], "file",
                "{name} must preserve the existing one-file default"
            );
        }
    }

    #[tokio::test]
    async fn hierarchy_scope_counts_reused_child_instances_for_every_audit() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root.kicad_sch");
        let child = tmp.path().join("shared.kicad_sch");
        std::fs::write(&root, root_with_reused_child("shared.kicad_sch")).unwrap();
        std::fs::write(&child, single_unit_schematic("")).unwrap();
        let args = json!({
            "schematic": root.display().to_string(),
            "schematic_scope": "hierarchy"
        });

        let results = [
            handle_audit_decoupling(&args, &test_ctx()).await.unwrap(),
            handle_audit_connections(&args, &test_ctx()).await.unwrap(),
            handle_audit_power_rails(&args, &test_ctx()).await.unwrap(),
            handle_check_bom_health(&args, &test_ctx()).await.unwrap(),
        ];

        for result in results {
            let audit = tool_json(result);
            assert_eq!(audit["schematic_scope"], "hierarchy", "{audit}");
            assert_eq!(audit["status"], "complete", "{audit}");
            assert_eq!(audit["coverage"]["sheet_instances"], 3, "{audit}");
            assert_eq!(audit["coverage"]["schematic_files"], 2, "{audit}");
            assert_eq!(audit["coverage"]["symbol_instances"], 2, "{audit}");
            assert_eq!(audit["sheet_results"].as_array().unwrap().len(), 3);
            assert!(audit["diagnostics"].as_array().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn design_review_uses_shared_instance_aware_hierarchy_coverage() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root.kicad_sch");
        let child = tmp.path().join("shared.kicad_sch");
        std::fs::write(&root, root_with_reused_child("shared.kicad_sch")).unwrap();
        std::fs::write(&child, single_unit_schematic("")).unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["coverage"]["schematic"]["sheet_instances"], 3);
        assert_eq!(report["coverage"]["schematic"]["schematic_files"], 2);
        assert_eq!(report["coverage"]["schematic"]["symbol_instances"], 2);
        assert_eq!(
            report["audits"]["bom_health"]["requested"], 2,
            "file-level review work remains deduplicated even though coverage is instance-aware"
        );
    }

    #[tokio::test]
    async fn standalone_file_scope_remains_the_default() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("root.kicad_sch");
        let child = tmp.path().join("child.kicad_sch");
        std::fs::write(&root, root_with_child("child.kicad_sch")).unwrap();
        std::fs::write(&child, single_unit_schematic("")).unwrap();

        let result = tool_json(
            handle_check_bom_health(
                &json!({"schematic": root.display().to_string()}),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(result["schematic_scope"], "file");
        assert_eq!(result["status"], "complete");
        assert_eq!(result["total_components"], 0);
        assert_eq!(result["coverage"]["sheet_instances"], 1);
        assert_eq!(result["coverage"]["schematic_files"], 1);
        assert_eq!(result["coverage"]["symbol_instances"], 0);
    }

    #[tokio::test]
    async fn invalid_schematic_scope_is_a_structured_argument_error() {
        let result = handle_check_bom_health(
            &json!({"schematic": "unused.kicad_sch", "schematic_scope": "project"}),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("argument error must be text JSON")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "schematic_scope");
    }

    #[tokio::test]
    async fn missing_or_cyclic_hierarchy_is_incomplete_with_diagnostics() {
        let tmp = TempDir::new().unwrap();
        let missing_root = tmp.path().join("missing_root.kicad_sch");
        std::fs::write(&missing_root, root_with_child("missing.kicad_sch")).unwrap();

        let missing = tool_json(
            handle_check_bom_health(
                &json!({
                    "schematic": missing_root.display().to_string(),
                    "schematic_scope": "hierarchy"
                }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(missing["status"], "partial", "{missing}");
        assert!(
            missing["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == "hierarchy_error")
        );

        let cyclic_root = tmp.path().join("cyclic_root.kicad_sch");
        std::fs::write(&cyclic_root, root_with_child("cyclic_root.kicad_sch")).unwrap();
        let cyclic = tool_json(
            handle_check_bom_health(
                &json!({
                    "schematic": cyclic_root.display().to_string(),
                    "schematic_scope": "hierarchy"
                }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(cyclic["status"], "partial", "{cyclic}");
        assert!(
            cyclic["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("cycle detected")))
        );
    }

    #[tokio::test]
    async fn clean_single_sheet_can_still_look_good() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "complete");
        assert_eq!(result["outcome"]["status"], "complete");
        assert_eq!(result["outcome"]["target"], root.display().to_string());
        assert_eq!(report["verdict"], "LOOKS GOOD — no critical issues found");
        assert_eq!(report["coverage"]["schematic"]["symbol_instances"], 1);
        assert_eq!(report["coverage"]["schematic"]["named_nets"], 1);
    }

    /// A multi-unit part is counted, not held against the review: the audits
    /// walk each placement's own pins, so nothing about it is unreviewed.
    #[tokio::test]
    async fn multi_unit_symbol_is_counted_without_degrading_the_review() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("multi.kicad_sch");
        std::fs::write(&root, multi_unit_schematic()).unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "complete");
        assert_eq!(report["coverage"]["schematic"]["multi_unit_symbols"], 1);
        assert!(report["diagnostics"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unresolved_library_symbol_is_reported_as_partial_coverage() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("unresolved.kicad_sch");
        std::fs::write(&root, unresolved_symbol_schematic()).unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "partial");
        assert_eq!(report["coverage"]["schematic"]["unresolved_symbols"], 1);
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "unresolved_library_symbol")
        );
    }

    #[tokio::test]
    async fn supplied_board_with_zero_footprints_is_incomplete() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        let board = tmp.path().join("empty.kicad_pcb");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();
        std::fs::write(
            &board,
            "(kicad_pcb (version 20250610) (generator pcbnew) (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal)))",
        )
        .unwrap();

        let result = review(&root, Some(&board)).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "partial");
        assert_eq!(report["coverage"]["board"]["footprints"], 0);
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "zero_footprints")
        );
    }

    /// A board KiCad wrote, in KiCad's own tab-indented layout, with pads
    /// where pads actually live: nested inside each `(footprint …)`.
    fn board_with_two_pads() -> &'static str {
        "(kicad_pcb\n\
         \t(version 20260206)\n\
         \t(generator \"pcbnew\")\n\
         \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
         \t(footprint \"Resistor_SMD:R_0603_1608Metric\"\n\
         \t\t(layer \"F.Cu\")\n\
         \t\t(at 10 10)\n\
         \t\t(pad \"1\" smd roundrect\n\t\t\t(at -0.8 0)\n\t\t\t(size 0.9 0.95)\n\t\t)\n\
         \t\t(pad \"2\" smd roundrect\n\t\t\t(at 0.8 0)\n\t\t\t(size 0.9 0.95)\n\t\t)\n\
         \t)\n\
         )"
    }

    /// #247: this review never consulted DRC. It ran four schematic audits
    /// plus a DFM check, found nothing, and said `LOOKS GOOD` about a board
    /// carrying 25 DRC errors and an unrouted net.
    ///
    /// The test context has no kicad-cli, so DRC cannot run — which is the
    /// case that matters: missing evidence must produce `INCOMPLETE`, not a
    /// verdict that quietly means "clean except for everything I didn't
    /// check".
    #[tokio::test]
    async fn a_board_review_without_drc_evidence_cannot_look_good() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        let board = tmp.path().join("two_pads.kicad_pcb");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();
        std::fs::write(&board, board_with_two_pads()).unwrap();

        let result = review(&root, Some(&board)).await;
        let report = &result["design_review"];

        assert_eq!(report["status"], "partial");
        assert_eq!(result["outcome"]["status"], "partial");
        assert_eq!(result["outcome"]["retry"]["scope"], "failed_checks");
        assert!(result["outcome"]["diagnostic_count"].as_u64().unwrap() > 0);
        assert_eq!(
            report["verdict"],
            "INCOMPLETE — review could not evaluate the full design"
        );
        assert!(report["drc"].is_null(), "no DRC ran, so no DRC summary");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "drc_unavailable")
        );
    }

    /// A schematic-only review is unaffected: DRC is required when a board is
    /// in scope, not always. Otherwise this change would make every
    /// schematic review permanently INCOMPLETE.
    #[tokio::test]
    async fn a_schematic_only_review_does_not_need_drc() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();

        let result = review(&root, None).await;
        let report = &result["design_review"];
        assert_eq!(report["status"], "complete");
        assert!(
            !report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "drc_unavailable")
        );
    }

    /// #246: `find_all` is direct-children-only and pads are nested, so the
    /// old `tree.find_all("pad")` on the board root reported 0 for every board
    /// ever reviewed — including this one, which plainly has two.
    #[tokio::test]
    async fn board_coverage_counts_pads_inside_footprints() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        let board = tmp.path().join("two_pads.kicad_pcb");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();
        std::fs::write(&board, board_with_two_pads()).unwrap();

        let result = review(&root, Some(&board)).await;
        let report = &result["design_review"];
        assert_eq!(report["coverage"]["board"]["footprints"], 1);
        assert_eq!(report["coverage"]["board"]["pads"], 2);
        assert!(
            !report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "zero_pads"),
            "a board with pads must not be flagged as unread: {report}"
        );
    }

    /// #1354: KiCad 10 keeps the minimum track width in the project file and
    /// writes none into the board, so the manufacturing audit reads it there,
    /// and the review says when it could not.
    #[tokio::test]
    async fn the_manufacturing_audit_compares_the_project_minimum_track_width() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        let board = tmp.path().join("board.kicad_pcb");
        let project_path = board.with_extension("kicad_pro");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
            ),
        )
        .unwrap();
        let track_findings = |result: &Value| -> Vec<Value> {
            result["design_review"]["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|finding| {
                    finding["audit"] == "manufacturing"
                        && finding["issue"]
                            .as_str()
                            .is_some_and(|text| text.contains("minimum track width"))
                })
                .cloned()
                .collect()
        };
        let not_compared = |result: &Value| -> Vec<Value> {
            result["design_review"]["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["code"] == "min_track_width_not_compared")
                .cloned()
                .collect()
        };

        let missing = review(&root, Some(&board)).await;
        assert_eq!(missing["sources"]["project_settings"], "unavailable");
        assert!(track_findings(&missing).is_empty(), "{missing}");
        let diagnostics = not_compared(&missing);
        assert_eq!(diagnostics.len(), 1, "{missing}");
        assert_eq!(diagnostics[0]["source"], project_path.display().to_string());
        let message = diagnostics[0]["message"].as_str().unwrap();
        assert!(
            message.contains("was not compared with jlcpcb capability (0.100mm)")
                && message.contains("could not be read"),
            "{message}"
        );

        let mut project: Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        std::fs::write(&project_path, project.to_string()).unwrap();
        let within = review(&root, Some(&board)).await;
        assert_eq!(within["sources"]["project_settings"], "project_file");
        assert!(not_compared(&within).is_empty(), "{within}");
        assert!(
            track_findings(&within).is_empty(),
            "KiCad's 0.2mm is within 0.100mm: {within}"
        );

        project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.05);
        std::fs::write(&project_path, project.to_string()).unwrap();
        let below = track_findings(&review(&root, Some(&board)).await);
        assert_eq!(below.len(), 1, "{below:?}");
        assert_eq!(below[0]["severity"], "error");
        assert_eq!(
            below[0]["issue"],
            "Configured minimum track width (0.05mm) is below jlcpcb capability (0.100mm)"
        );

        let rules = project["board"]["design_settings"]["rules"]
            .as_object_mut()
            .unwrap();
        rules.remove("min_track_width");
        std::fs::write(&project_path, project.to_string()).unwrap();
        let unset = not_compared(&review(&root, Some(&board)).await);
        assert_eq!(unset.len(), 1, "{unset:?}");
        assert!(
            unset[0]["message"]
                .as_str()
                .unwrap()
                .contains("has no numeric board.design_settings.rules.min_track_width"),
            "{unset:?}"
        );
    }

    /// JLCPCB's 1 oz minimum is 0.10 mm up to two copper layers and 0.09 mm above.
    #[tokio::test]
    async fn jlcpcbs_track_minimum_follows_the_boards_copper_layers() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let mut project: serde_json::Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        let two = include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
        );
        let four =
            include_str!("../../../copperpour-core/tests/fixtures/specctra_four_layers.kicad_pcb");
        for (content, configured, limit) in [
            (two, 0.1, None),
            (two, 0.095, Some("(0.100mm)")),
            (four, 0.09, None),
            (four, 0.085, Some("(0.090mm)")),
        ] {
            std::fs::write(&board, content).unwrap();
            project["board"]["design_settings"]["rules"]["min_track_width"] = json!(configured);
            std::fs::write(board.with_extension("kicad_pro"), project.to_string()).unwrap();
            let report = review_json(
                handle_audit_manufacturing(&json!({ "board": board }), &test_ctx())
                    .await
                    .unwrap(),
            );
            let issues: Vec<&str> = report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| item["issue"].as_str())
                .filter(|issue| issue.contains("minimum track width"))
                .collect();
            assert_eq!(
                issues.len(),
                usize::from(limit.is_some()),
                "{configured}: {report}"
            );
            assert!(
                limit.is_none_or(|limit| issues[0].ends_with(limit)),
                "{configured}: {report}"
            );
        }
    }

    /// #1370: the vendor's own spelling gets JLCPCB's limit with no generic
    /// note, while an unknown fab house names the generic profile in `summary`
    /// (even when the track-width check passes) and attributes 0.150mm to it.
    #[tokio::test]
    async fn the_manufacturing_audit_takes_the_fab_house_in_any_case_and_names_the_generic_profile()
    {
        let tmp = TempDir::new().unwrap();
        let board = tmp.path().join("board.kicad_pcb");
        let project_path = board.with_extension("kicad_pro");
        std::fs::write(
            &board,
            include_str!(
                "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pcb"
            ),
        )
        .unwrap();
        let audit_for = |fab_house: &'static str| {
            let board = board.clone();
            async move {
                review_json(
                    handle_audit_manufacturing(
                        &json!({ "board": board, "fab_house": fab_house }),
                        &test_ctx(),
                    )
                    .await
                    .unwrap(),
                )
            }
        };
        let expected_note = " fab_house 'Acme' uses the generic fab profile: only jlcpcb, oshpark, pcbway have profiles of their own.";

        let jlcpcb = audit_for("JLCPCB").await;
        assert!(
            jlcpcb["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("was not compared with JLCPCB capability (0.100mm)"),
            "{jlcpcb}"
        );
        assert!(
            !jlcpcb["summary"].as_str().unwrap().contains("generic"),
            "{jlcpcb}"
        );

        let acme_missing = audit_for("Acme").await;
        assert!(
            acme_missing["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("was not compared with the generic profile's capability (0.150mm)"),
            "{acme_missing}"
        );
        assert!(
            acme_missing["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_missing}"
        );

        // When `.kicad_pro` passes the comparison (0.2mm >= 0.150mm), `summary` still names the generic profile.
        let mut project: Value = serde_json::from_str(include_str!(
            "../../../copperpour-core/tests/fixtures/netclass_diff_pair_kicad10.kicad_pro"
        ))
        .unwrap();
        std::fs::write(&project_path, project.to_string()).unwrap();
        let acme_within = audit_for("Acme").await;
        assert_eq!(acme_within["diagnostics"], json!([]), "{acme_within}");
        assert!(
            !acme_within["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["issue"]
                    .as_str()
                    .is_some_and(|s| s.contains("minimum track width"))),
            "{acme_within}"
        );
        assert!(
            acme_within["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_within}"
        );

        // Below 0.150mm, the finding attributes the limit to the generic profile, not Acme.
        project["board"]["design_settings"]["rules"]["min_track_width"] = json!(0.1);
        std::fs::write(&project_path, project.to_string()).unwrap();
        let acme_below = audit_for("Acme").await;
        let track_findings: Vec<&str> = acme_below["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| {
                f["issue"]
                    .as_str()
                    .filter(|s| s.contains("minimum track width"))
            })
            .collect();
        assert_eq!(
            track_findings,
            [
                "Configured minimum track width (0.1mm) is below the generic profile's capability (0.150mm)"
            ],
            "{acme_below}"
        );
        assert!(
            acme_below["summary"]
                .as_str()
                .unwrap()
                .ends_with(expected_note),
            "{acme_below}"
        );
    }

    /// #1371: `audit_manufacturing`'s description must not claim checks the
    /// handler does not run, and must name the checks and limits it actually has.
    #[test]
    fn audit_manufacturing_description_matches_actual_checks() {
        let def = tools()
            .into_iter()
            .find(|t| t.name == "audit_manufacturing")
            .expect("audit_manufacturing tool");
        let desc = def.description.to_lowercase().replace('`', "");

        for unimplemented in [
            "silkscreen overlap",
            "via-in-pad",
            "acid trap",
            "board outline issues",
        ] {
            assert!(
                !desc.contains(unimplemented),
                "description must not claim unimplemented check `{unimplemented}`: {}",
                def.description
            );
        }

        for expected in [
            "edge.cuts",
            "does not verify a drawn outline",
            "f.cu",
            "b.cu",
            "reference property",
            "less than 1 mm",
            "does not inspect silkscreen",
            ".kicad_pro",
            "not routed track widths",
            "diagnostics",
        ] {
            assert!(
                desc.contains(expected),
                "description should describe `{expected}`: {}",
                def.description
            );
        }
    }

    /// Footprints but no pads is not a design, it is a failed read — and #185's
    /// coverage guard checked footprints and nets but never pads, so the
    /// impossible count passed straight through to a `LOOKS GOOD` verdict.
    #[tokio::test]
    async fn a_board_whose_footprints_have_no_pads_cannot_be_reviewed() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("clean.kicad_sch");
        let board = tmp.path().join("padless.kicad_pcb");
        std::fs::write(
            &root,
            single_unit_schematic("Resistor_SMD:R_0603_1608Metric"),
        )
        .unwrap();
        std::fs::write(
            &board,
            "(kicad_pcb\n\
             \t(version 20260206)\n\
             \t(generator \"pcbnew\")\n\
             \t(footprint \"Resistor_SMD:R_0603_1608Metric\"\n\
             \t\t(layer \"F.Cu\")\n\
             \t\t(at 10 10)\n\
             \t)\n\
             )",
        )
        .unwrap();

        let result = review(&root, Some(&board)).await;
        let report = &result["design_review"];
        assert_eq!(report["coverage"]["board"]["footprints"], 1);
        assert_eq!(report["coverage"]["board"]["pads"], 0);
        assert_eq!(report["status"], "partial");
        assert_ne!(report["verdict"], "LOOKS GOOD — no critical issues found");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "zero_pads")
        );
    }

    const LOAD_SHEET: &str = r##"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "55555555-5555-4555-8555-555555555555")
  (paper "A4")
  (lib_symbols
    (symbol "power:+3V3"
      (power)
      (symbol "+3V3_0_1"
        (pin power_in line (at 0 0 270) (length 0) (name "+3V3") (number "1"))
      )
    )
    (symbol "MCU:U"
      (symbol "U_1_1"
        (pin power_in line (at 0 0 180) (length 2.54) (name "VCC") (number "1"))
      )
    )
  )
  (symbol
    (lib_id "MCU:U")
    (at 50 50 0)
    (unit 1)
    (uuid "66666666-6666-4666-8666-666666666661")
    (property "Reference" "U2" (at 50 50 0))
    (property "Value" "MCU" (at 50 50 0))
  )
  (symbol
    (lib_id "power:+3V3")
    (at 50 50 0)
    (unit 1)
    (uuid "66666666-6666-4666-8666-666666666662")
    (property "Reference" "#PWR02" (at 50 50 0))
    (property "Value" "+3V3" (at 50 50 0))
  )
)
"##;

    /// A root whose Power sheet decouples the global `+3V3` rail and whose Load
    /// sheet only uses it.
    fn power_and_load_hierarchy(tmp: &TempDir) -> PathBuf {
        let root = tmp.path().join("root.kicad_sch");
        let mut source = root_with_child("power.kicad_sch");
        let insert_at = source.rfind(')').expect("blank schematic has a root close");
        source.insert_str(
            insert_at,
            &format_hierarchical_sheet(HierarchicalSheetSpec {
                name: "Load",
                file: "load.kicad_sch",
                x: 120.0,
                y: 20.0,
                width: 80.0,
                height: 50.0,
                project_name: "root",
                parent_instance_path: "/11111111-1111-4111-8111-111111111111",
                page: "3",
            }),
        );
        std::fs::write(&root, source).unwrap();
        std::fs::write(
            tmp.path().join("power.kicad_sch"),
            super::net_resolution_tests::WIRED_SHEET,
        )
        .unwrap();
        std::fs::write(tmp.path().join("load.kicad_sch"), LOAD_SHEET).unwrap();
        root
    }

    fn rail_issues(findings: &Value) -> Vec<(String, String)> {
        findings
            .as_array()
            .unwrap()
            .iter()
            .filter(|finding| finding["category"] == "power")
            .map(|finding| {
                (
                    finding["severity"].as_str().unwrap().to_string(),
                    finding["issue"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// Global rails are one net across the design. Audited per sheet, the Load
    /// sheet's `+3V3` was "undecoupled" although the Power sheet decouples it,
    /// and its missing test point was reported once per sheet.
    #[tokio::test]
    async fn hierarchy_scope_judges_a_global_rail_on_the_whole_design() {
        let tmp = TempDir::new().unwrap();
        let root = power_and_load_hierarchy(&tmp);

        let audit = tool_json(
            handle_audit_power_rails(
                &json!({ "schematic": root.display().to_string(), "schematic_scope": "hierarchy" }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        let expected = vec![
            (
                "warning".to_string(),
                "Power rail 'VBUS' has no bulk capacitance (>= 10uF)".to_string(),
            ),
            (
                "info".to_string(),
                "Power rail '+3V3' has no test point".to_string(),
            ),
        ];
        assert_eq!(rail_issues(&audit["findings"]), expected, "{audit}");
        let pooled = audit["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| finding["rail"] == "+3V3")
            .unwrap();
        assert_eq!(pooled["sources"].as_array().unwrap().len(), 2, "{pooled}");

        // The review's default severity filter (warning) leaves the info out.
        let report = review(&root, None).await;
        assert_eq!(
            rail_issues(&report["design_review"]["findings"]),
            expected[..1],
            "{report}"
        );

        // The review lists its errors before its warnings.
        let severities: Vec<&str> = report["design_review"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| finding["severity"].as_str().unwrap())
            .collect();
        assert!(
            severities.contains(&"error") && severities.contains(&"warning"),
            "{report}"
        );
        assert!(
            severities.is_sorted_by_key(|severity| *severity != "error"),
            "{report}"
        );
    }
}

/// The audits used to resolve a pin's net by scanning the file for a label
/// within 0.5 mm of it. On a sheet drawn the normal way — a wire from the pin
/// to a label somewhere along it, rails named by power symbols — almost every
/// pin was netless, so `audit_decoupling` reported decoupled ICs as
/// undecoupled, `audit_power_rails` reported capped rails as uncapped and did
/// not see power-symbol rails at all, and `run_design_review` returned
/// NOT READY on a correct schematic. These sheets are that shape.
#[cfg(test)]
mod net_resolution_tests {
    use super::*;
    use std::io::Write;

    fn sheet(body: &str) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        file.write_all(body.as_bytes()).unwrap();
        file.flush().unwrap();
        file
    }

    fn audit_json(result: CallToolResult) -> Value {
        assert!(!result.is_error, "audit failed: {:?}", result.content);
        crate::test_support::result_json(&result)
    }

    /// U1's VCC pin, a wire to a `VBUS` label 20 mm away, C1 (100 nF) hanging
    /// off that wire under a junction dot, a test point at the wire's far end,
    /// and a `+3V3` rail named by a power symbol with C2 (10 µF) on it.
    ///
    /// Nothing here is near enough to a label for the old scan: C1's pin is
    /// 11.8 mm from the `VBUS` label, and `+3V3` has no label at all.
    pub(super) const WIRED_SHEET: &str = r##"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols
    (symbol "power:+3V3"
      (power)
      (symbol "+3V3_0_1"
        (pin power_in line (at 0 0 270) (length 0) (name "+3V3") (number "1"))
      )
    )
    (symbol "Device:C"
      (symbol "C_1_1"
        (pin passive line (at 0 3.81 270) (length 2.54) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 2.54) (name "~") (number "2"))
      )
    )
    (symbol "Connector:TestPoint"
      (symbol "TestPoint_1_1"
        (pin passive line (at 0 0 90) (length 0) (name "~") (number "1"))
      )
    )
    (symbol "MCU:U"
      (symbol "U_1_1"
        (pin power_in line (at 0 0 180) (length 2.54) (name "VCC") (number "1"))
      )
    )
  )
  (wire (pts (xy 100 100) (xy 130 100)) (uuid "aaaaaaaa-0000-4000-8000-000000000001"))
  (wire (pts (xy 110 106.19) (xy 110 100)) (uuid "aaaaaaaa-0000-4000-8000-000000000002"))
  (wire (pts (xy 140 120) (xy 140 130)) (uuid "aaaaaaaa-0000-4000-8000-000000000003"))
  (junction (at 110 100) (uuid "bbbbbbbb-0000-4000-8000-000000000001"))
  (label "VBUS" (at 120 100 0) (uuid "cccccccc-0000-4000-8000-000000000001"))
  (symbol
    (lib_id "MCU:U")
    (at 100 100 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000001")
    (property "Reference" "U1" (at 100 100 0))
    (property "Value" "MCU" (at 100 100 0))
    (property "Footprint" "Package_QFP:LQFP-48_7x7mm_P0.5mm" (at 100 100 0))
  )
  (symbol
    (lib_id "Device:C")
    (at 110 110 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000002")
    (property "Reference" "C1" (at 110 110 0))
    (property "Value" "100nF" (at 110 110 0))
    (property "Footprint" "Capacitor_SMD:C_0402_1005Metric" (at 110 110 0))
  )
  (symbol
    (lib_id "Connector:TestPoint")
    (at 130 100 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000003")
    (property "Reference" "TP1" (at 130 100 0))
    (property "Value" "TestPoint" (at 130 100 0))
    (property "Footprint" "TestPoint:TestPoint_Pad_D1.0mm" (at 130 100 0))
  )
  (symbol
    (lib_id "power:+3V3")
    (at 140 120 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000004")
    (property "Reference" "#PWR01" (at 140 120 0))
    (property "Value" "+3V3" (at 140 120 0))
  )
  (symbol
    (lib_id "Device:C")
    (at 140 133.81 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000005")
    (property "Reference" "C2" (at 140 133.81 0))
    (property "Value" "10uF" (at 140 133.81 0))
    (property "Footprint" "Capacitor_SMD:C_0805_2012Metric" (at 140 133.81 0))
  )
)
"##;

    /// A capacitor reaches a power pin through the wire they share, not by
    /// sitting on top of the label that names it.
    #[tokio::test]
    async fn a_capacitor_across_a_wire_decouples_the_pin_at_the_other_end() {
        let file = sheet(WIRED_SHEET);
        let body = audit_json(
            handle_audit_decoupling(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(body["total_power_pins"], 1, "{body}");
        assert_eq!(body["pass_count"], 1, "{body}");
        assert_eq!(body["findings"].as_array().unwrap().len(), 0, "{body}");
    }

    /// The pins audited are chosen by electrical type (#120). Of U1's nine,
    /// `IOVDD` (power_in, on nothing), `VREG_IN` (power_in) and `VCC`
    /// (unspecified, by name) are, the last two on C1's `+3V3`. The bidirectional
    /// `3V3_EN`, the `power_out` `3V3`, the flagged `VBUS`, the ground pins `GND`
    /// and `VSS`, `EP` on `GNDA`, and the `#PWR` symbols are not. Of U2's four,
    /// the passive `VDD` (by name) and the hidden `power_in` `+3V3`, on the rail
    /// its name joins, are; the flagged passive `VCC` and the hidden `GND` are not.
    /// `tests/fixtures/decoupling_pin_types_kicad10.README.md` says how it was made.
    #[tokio::test]
    async fn supply_pins_are_chosen_by_electrical_type() {
        let file = sheet(include_str!(
            "../../../copperpour-core/tests/fixtures/decoupling_pin_types_kicad10.kicad_sch"
        ));
        let body = audit_json(
            handle_audit_decoupling(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(body["total_power_pins"], 5, "{body}");
        assert_eq!(body["pass_count"], 4, "{body}");
        let findings = body["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{body}");
        assert_eq!(findings[0]["component"], "U1", "{body}");
        assert_eq!(findings[0]["severity"], "error", "{body}");
        assert!(
            findings[0]["issue"]
                .as_str()
                .unwrap()
                .starts_with("Power pin 'IOVDD' on U1"),
            "{body}"
        );
    }

    /// A pin with no electrical type is read by its name, as an `unspecified`
    /// one is. KiCad writes a type on every pin, so no sheet it saves has one;
    /// the parser leaves `electrical_type` empty only for such a pin.
    #[test]
    fn a_pin_with_no_type_is_read_by_its_name() {
        let pin = |name: &str| copperpour_sexp::schematic::LibPin {
            number: "1".into(),
            name: name.into(),
            electrical_type: String::new(),
            local_x: 0.0,
            local_y: 0.0,
            rotation: 0.0,
            length: 2.54,
            hidden: false,
        };
        assert!(is_supply_pin(&pin("VCC")));
        assert!(!is_supply_pin(&pin("SDA")));
    }

    /// Only an ordinary symbol's hidden `power_in` pin names a net. A power
    /// symbol's net is its Value's, which `extract_power_symbol_labels` gives,
    /// and a pin with no name names nothing. KiCad 10's power symbols name their
    /// pin `""`; one from an older library can name it after a rail its Value no
    /// longer says, so the parts are built here rather than saved.
    #[test]
    fn only_an_ordinary_symbols_named_hidden_power_pin_names_a_net() {
        use copperpour_sexp::schematic::{LibPin, SymbolInstance};
        let pin = |name: &str| LibPin {
            number: "1".into(),
            name: name.into(),
            electrical_type: "power_in".into(),
            local_x: 0.0,
            local_y: 0.0,
            rotation: 0.0,
            length: 0.0,
            hidden: true,
        };
        let placed = |reference: &str, name: &str| {
            let inst = SymbolInstance {
                reference: reference.into(),
                value: "+5V".into(),
                footprint: String::new(),
                lib_name: None,
                lib_id: "power:VCC".into(),
                x: 10.0,
                y: 20.0,
                rotation: 0.0,
                mirror_x: false,
                mirror_y: false,
                uuid: None,
                unit: 1,
                body_style: 1,
            };
            let transform = inst.pin_transform();
            vec![(inst, vec![(pin(name), transform)])]
        };

        let named = hidden_power_pin_labels(&placed("U1", "VCC"));
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].net, "VCC");
        assert_eq!((named[0].x, named[0].y), (10.0, 20.0));
        assert!(hidden_power_pin_labels(&placed("#PWR01", "VCC")).is_empty());
        assert!(hidden_power_pin_labels(&placed("U1", "")).is_empty());
    }

    /// A rail named by a power symbol is a rail, and the caps, bulk caps and
    /// test points on it are found through the same graph.
    #[tokio::test]
    async fn a_power_symbol_rail_is_audited_like_a_labelled_one() {
        let file = sheet(WIRED_SHEET);
        let body = audit_json(
            handle_audit_power_rails(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(body["power_nets"], json!(["+3V3", "VBUS"]), "{body}");

        let findings = body["findings"].as_array().unwrap();
        assert!(
            !findings
                .iter()
                .any(|finding| finding["severity"] == "error"),
            "both rails are decoupled: {body}"
        );
        // VBUS carries only a 100 nF part, and only +3V3 lacks a test point.
        let issues: Vec<&str> = findings
            .iter()
            .map(|finding| finding["issue"].as_str().unwrap())
            .collect();
        assert_eq!(
            issues,
            [
                "Power rail 'VBUS' has no bulk capacitance (>= 10uF)",
                "Power rail '+3V3' has no test point"
            ],
            "{body}"
        );
    }

    /// The real KiCad fixture. Provenance, KiCad's own netlist and the ERC
    /// precedence statements are in `two_name_nets.README.md`; the assertions
    /// below are that table, not this crate's opinion of it.
    const TWO_NAME_NETS: &str =
        include_str!("../../../copperpour-core/tests/fixtures/two_name_nets.kicad_sch");

    /// `U1.8` and the capacitors share the `+3V3` rail and no wire. KiCad nets
    /// them together (5 pins on `+3V3`), so the audit has to as well.
    #[tokio::test]
    async fn a_capacitor_on_another_stub_of_the_rail_decouples_the_pin() {
        let file = sheet(TWO_NAME_NETS);
        let body = audit_json(
            handle_audit_decoupling(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(body["total_power_pins"], 1, "{body}");
        assert_eq!(body["pass_count"], 1, "{body}");
        assert_eq!(body["findings"].as_array().unwrap().len(), 0, "{body}");
    }

    /// Three rails, one entry each, under the name KiCad prints — and nothing
    /// to report: `+3V3` and `SYS` carry bulk capacitance and a test point, and
    /// `RETURN` is ground under a global label's name.
    ///
    /// Every failure mode this fixture exists for lands here: a rail counted
    /// once per stub or once per alias, a rail whose capacitors resolved to a
    /// different name, and a ground net reported as an undecoupled rail because
    /// only its winning name was read.
    #[tokio::test]
    async fn each_rail_is_audited_once_under_kicads_name() {
        let file = sheet(TWO_NAME_NETS);
        let body = audit_json(
            handle_audit_power_rails(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(
            body["power_nets"],
            json!(["+3V3", "RETURN", "SYS"]),
            "{body}"
        );
        assert_eq!(
            body["findings"].as_array().unwrap(),
            &vec![] as &Vec<Value>,
            "{body}"
        );
    }

    /// `R1`/`R2` pull `SDA`/`SCL` up to a rail KiCad calls `SYS`, because the
    /// global label outranks the `+5V` symbol beside it, and they sit on
    /// segments joined to `U1`'s pins by name. Reading the winning name alone,
    /// or the wire alone, reports both pull-ups missing.
    #[tokio::test]
    async fn a_pull_up_behind_a_global_alias_is_found() {
        let findings = connection_findings(TWO_NAME_NETS).await;
        assert!(findings.is_empty(), "{findings:?}");
    }

    /// The `+3V3` rail of [`WIRED_SHEET`] with a `VCC` label on it as well —
    /// one net, two names, which is how a rail named by a power symbol and
    /// labelled for readability is drawn.
    ///
    /// Both names were listed as rails while every capacitor resolved to one of
    /// them, so the other was reported as an `error`-severity undecoupled rail,
    /// and which of the two it was moved between runs. Twenty runs, because the
    /// name came out of `HashMap` order.
    #[tokio::test]
    async fn a_rail_named_twice_is_audited_as_one_rail() {
        let sheet_text = WIRED_SHEET.replace(
            "  (junction (at 110 100)",
            "  (label \"VCC\" (at 140 125 0) (uuid \"cccccccc-0000-4000-8000-000000000002\"))\n  (junction (at 110 100)",
        );

        for attempt in 0..20 {
            let file = sheet(&sheet_text);
            let body = audit_json(
                handle_audit_power_rails(
                    &json!({ "schematic": file.path().to_str().unwrap() }),
                    &test_ctx(),
                )
                .await
                .unwrap(),
            );

            // `+3V3` is the power symbol's name and KiCad's own choice over the
            // label's; `VCC` is the same net and not a rail of its own.
            assert_eq!(
                body["power_nets"],
                json!(["+3V3", "VBUS"]),
                "attempt {attempt}: {body}"
            );
            let errors: Vec<&str> = body["findings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|finding| finding["severity"] == "error")
                .map(|finding| finding["issue"].as_str().unwrap())
                .collect();
            assert!(
                errors.is_empty(),
                "attempt {attempt}: C2 decouples that rail under either name: {errors:?}"
            );
        }
    }

    /// `run_design_review`'s coverage counts the rails power symbols name, and
    /// the review it fronts finds no fault on this sheet.
    #[tokio::test]
    async fn a_correctly_drawn_sheet_is_not_reported_as_not_ready() {
        let file = sheet(WIRED_SHEET);
        let body = audit_json(
            handle_run_design_review(
                &json!({ "schematic": file.path().to_str().unwrap(), "severity_filter": "info" }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        let review = &body["design_review"];

        assert_eq!(review["coverage"]["schematic"]["named_nets"], 2, "{review}");
        assert_eq!(review["errors"], 0, "{review}");
        assert!(
            !review["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| finding["category"] == "decoupling"),
            "{review}"
        );
    }

    /// U2's SDA and SCL pins, each on a wire whose label sits 8 mm along it.
    /// `pull_ups` is R1 and R2 tying those wires to a `+3V3` power symbol —
    /// two resistors whose own pins are 5 mm from any label.
    fn i2c_sheet(pull_ups: &str) -> String {
        format!(
            r##"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols
    (symbol "power:+3V3"
      (power)
      (symbol "+3V3_0_1"
        (pin power_in line (at 0 0 270) (length 0) (name "+3V3") (number "1"))
      )
    )
    (symbol "Device:R"
      (symbol "R_1_1"
        (pin passive line (at 0 2.54 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -2.54 90) (length 1.27) (name "~") (number "2"))
      )
    )
    (symbol "MCU:I2C"
      (symbol "I2C_1_1"
        (pin bidirectional line (at 0 0 180) (length 2.54) (name "SDA") (number "1"))
        (pin bidirectional line (at 0 -5.08 180) (length 2.54) (name "SCL") (number "2"))
      )
    )
  )
  (wire (pts (xy 100 100) (xy 115 100)) (uuid "aaaaaaaa-0000-4000-8000-000000000001"))
  (wire (pts (xy 100 105.08) (xy 125 105.08)) (uuid "aaaaaaaa-0000-4000-8000-000000000002"))
  (label "SDA" (at 108 100 0) (uuid "cccccccc-0000-4000-8000-000000000001"))
  (label "SCL" (at 108 105.08 0) (uuid "cccccccc-0000-4000-8000-000000000002"))
  (symbol
    (lib_id "MCU:I2C")
    (at 100 100 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000001")
    (property "Reference" "U2" (at 100 100 0))
    (property "Value" "SENSOR" (at 100 100 0))
    (property "Footprint" "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm" (at 100 100 0))
  )
{pull_ups})
"##
        )
    }

    const I2C_PULL_UPS: &str = r##"  (symbol
    (lib_id "Device:R")
    (at 115 97.46 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000002")
    (property "Reference" "R1" (at 115 97.46 0))
    (property "Value" "4.7k" (at 115 97.46 0))
    (property "Footprint" "Resistor_SMD:R_0402_1005Metric" (at 115 97.46 0))
  )
  (symbol
    (lib_id "Device:R")
    (at 125 102.54 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000003")
    (property "Reference" "R2" (at 125 102.54 0))
    (property "Value" "4.7k" (at 125 102.54 0))
    (property "Footprint" "Resistor_SMD:R_0402_1005Metric" (at 125 102.54 0))
  )
  (symbol
    (lib_id "power:+3V3")
    (at 115 94.92 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000004")
    (property "Reference" "#PWR02" (at 115 94.92 0))
    (property "Value" "+3V3" (at 115 94.92 0))
  )
  (symbol
    (lib_id "power:+3V3")
    (at 125 100 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000005")
    (property "Reference" "#PWR03" (at 125 100 0))
    (property "Value" "+3V3" (at 125 100 0))
  )
"##;

    async fn connection_findings(schematic: &str) -> Vec<Value> {
        let file = sheet(schematic);
        let body = audit_json(
            handle_audit_connections(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        body["findings"].as_array().unwrap().clone()
    }

    /// The missing pull-up this audit exists to report. A pin whose net the
    /// old scan could not resolve was skipped silently, so the fault went
    /// unreported — the same blindness as the false positives, pointing the
    /// other way.
    #[tokio::test]
    async fn a_missing_i2c_pull_up_is_reported_with_the_net_it_is_missing_from() {
        let findings = connection_findings(&i2c_sheet("")).await;
        let issues: Vec<&str> = findings
            .iter()
            .map(|finding| finding["issue"].as_str().unwrap())
            .collect();
        assert_eq!(
            issues,
            [
                "I2C SDA pin on U2 (net: SDA) has no pull-up resistor",
                "I2C SCL pin on U2 (net: SCL) has no pull-up resistor"
            ],
            "{findings:?}"
        );
    }

    /// And the same sheet with the pull-ups fitted is silent. Neither resistor
    /// pin sits on a label: one reaches its net down a wire, the other through
    /// the power symbol naming the rail.
    #[tokio::test]
    async fn a_pull_up_is_found_through_the_wire_and_the_power_symbol() {
        let findings = connection_findings(&i2c_sheet(I2C_PULL_UPS)).await;
        assert!(findings.is_empty(), "{findings:?}");
    }

    /// A dual amplifier whose power pin lives on a third unit: unit 1 at
    /// (100, 100) and unit 2 at (100, 120) carry only an output, unit 3 at
    /// (140, 100) carries `V+`, wired to a `VCC` label and C1 at the wire's end.
    ///
    /// Every pin sits at its unit's origin, so a walk that superimposes all
    /// three units reports a `V+` pin at (100, 100) and (100, 120) too — where
    /// no rail is drawn (#182).
    const MULTI_UNIT_POWER_SHEET: &str = r##"(kicad_sch
  (version 20250610)
  (generator "copperpour")
  (generator_version "10.0")
  (uuid "11111111-1111-4111-8111-111111111111")
  (paper "A4")
  (lib_symbols
    (symbol "Device:C"
      (symbol "C_1_1"
        (pin passive line (at 0 3.81 270) (length 0) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 0) (name "~") (number "2"))
      )
    )
    (symbol "Amplifier:DUAL"
      (symbol "DUAL_1_1"
        (pin output line (at 0 0 180) (length 0) (name "OUT") (number "1"))
      )
      (symbol "DUAL_2_1"
        (pin output line (at 0 0 180) (length 0) (name "OUT") (number "7"))
      )
      (symbol "DUAL_3_1"
        (pin power_in line (at 0 0 270) (length 0) (name "V+") (number "8"))
      )
    )
  )
  (wire (pts (xy 140 100) (xy 150 100)) (uuid "aaaaaaaa-0000-4000-8000-000000000001"))
  (label "VCC" (at 150 100 0) (uuid "cccccccc-0000-4000-8000-000000000001"))
  (symbol
    (lib_id "Amplifier:DUAL")
    (at 100 100 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000001")
    (property "Reference" "U1" (at 100 100 0))
    (property "Value" "DUAL" (at 100 100 0))
    (property "Footprint" "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm" (at 100 100 0))
  )
  (symbol
    (lib_id "Amplifier:DUAL")
    (at 100 120 0)
    (unit 2)
    (uuid "dddddddd-0000-4000-8000-000000000002")
    (property "Reference" "U1" (at 100 120 0))
    (property "Value" "DUAL" (at 100 120 0))
    (property "Footprint" "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm" (at 100 120 0))
  )
  (symbol
    (lib_id "Amplifier:DUAL")
    (at 140 100 0)
    (unit 3)
    (uuid "dddddddd-0000-4000-8000-000000000003")
    (property "Reference" "U1" (at 140 100 0))
    (property "Value" "DUAL" (at 140 100 0))
    (property "Footprint" "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm" (at 140 100 0))
  )
  (symbol
    (lib_id "Device:C")
    (at 150 103.81 0)
    (unit 1)
    (uuid "dddddddd-0000-4000-8000-000000000004")
    (property "Reference" "C1" (at 150 103.81 0))
    (property "Value" "100nF" (at 150 103.81 0))
    (property "Footprint" "Capacitor_SMD:C_0402_1005Metric" (at 150 103.81 0))
  )
)
"##;

    /// The power pin belongs to the unit that draws it: one pin, decoupled,
    /// and no phantom copy of it reported at the other two placements.
    #[tokio::test]
    async fn a_power_pin_is_audited_only_at_the_unit_that_draws_it() {
        let file = sheet(MULTI_UNIT_POWER_SHEET);
        let body = audit_json(
            handle_audit_decoupling(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );

        assert_eq!(body["total_power_pins"], 1, "{body}");
        assert_eq!(body["pass_count"], 1, "{body}");
        assert_eq!(body["findings"].as_array().unwrap().len(), 0, "{body}");
    }

    /// The same sheet through `run_design_review`: a multi-unit part no longer
    /// makes the review incomplete, because its units are now audited.
    #[tokio::test]
    async fn a_multi_unit_part_no_longer_holds_the_review_open() {
        let file = sheet(MULTI_UNIT_POWER_SHEET);
        let body = audit_json(
            handle_run_design_review(
                &json!({ "schematic": file.path().to_str().unwrap() }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        );
        let review = &body["design_review"];

        assert_eq!(review["status"], "complete", "{review}");
        assert_eq!(review["coverage"]["schematic"]["multi_unit_symbols"], 1);
        assert_eq!(review["errors"], 0, "{review}");
    }

    /// A real three-unit part from the KiCAD demos: each ECC83 placement walks
    /// its own pins and no others. The two triodes and the heater are placed
    /// apart, so a unit-agnostic walk would put pins 4/5/9 on a triode's
    /// coordinates and report nets from there.
    ///
    /// Asserted on the pins the audits walk rather than on their findings:
    /// this sheet labels none of the nets at those pins.
    #[test]
    fn each_placed_ecc83_unit_walks_only_its_own_pins() {
        let tree = copperpour_sexp::parser::parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch"
        ))
        .unwrap();

        let tube_units: Vec<(u32, Vec<String>)> = placed_pins_by_reference(&tree)
            .into_iter()
            .filter(|(inst, _)| inst.lib_id.ends_with(":ECC83"))
            .map(|(inst, pins)| {
                let mut numbers: Vec<String> =
                    pins.into_iter().map(|(pin, _)| pin.number).collect();
                numbers.sort();
                (inst.unit, numbers)
            })
            .collect();

        assert_eq!(
            tube_units,
            vec![
                (1, vec!["6".into(), "7".into(), "8".into()]),
                (2, vec!["1".into(), "2".into(), "3".into()]),
                (3, vec!["4".into(), "5".into(), "9".into()]),
            ]
        );
    }
}
