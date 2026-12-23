//! `save_pcb_design_block` and `apply_pcb_design_block` on boards KiCad 10.0.9
//! wrote (`fixtures/design_block/generate.py`): a routed filter in the group
//! "Filter", R1 and C1, and the footprints of a second one, R2 and C2. Every
//! case runs through served `tools/call`.

use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tools::{KICAD_ENV_LOCK, ServerConfig};
use copperpour_ipc::builders::mm_to_nm;
use copperpour_sexp::{SexpNode, parse_sexp};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../copperpour-core/tests/fixtures/design_block"
);

/// The fixture board in a folder of its own.
struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        // No test of this binary reads the user's KiCad profile once this one
        // that is not there takes its place.
        static NO_PROFILE: std::sync::Once = std::sync::Once::new();
        NO_PROFILE.call_once(|| {
            let _env = KICAD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let nowhere = tempfile::tempdir().unwrap().path().join("kicad");
            // SAFETY: serialized by `KICAD_ENV_LOCK`.
            unsafe { std::env::set_var("KICAD_CONFIG_HOME", nowhere) };
        });
        let dir = tempfile::tempdir().unwrap();
        let bench = Self { dir };
        bench.write(&fixture("board"));
        bench
    }

    /// With the filter saved as `Copperpour_Test:Filter`.
    async fn with_block() -> Self {
        let bench = Self::new();
        let body = bench
            .ok(
                "save",
                json!({ "library": "Copperpour_Test", "name": "Filter", "group": "Filter",
                        "create_library": true }),
            )
            .await;
        assert_eq!(body["block"], "Copperpour_Test:Filter", "{body:#}");
        bench
    }

    fn board(&self) -> PathBuf {
        self.dir.path().join("board.kicad_pcb")
    }

    fn layout(&self) -> PathBuf {
        let block = self
            .dir
            .path()
            .join("Copperpour_Test.kicad_blocks/Filter.kicad_block");
        block.join("Filter.kicad_pcb")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.board()).unwrap()
    }

    fn write(&self, text: &str) {
        std::fs::write(self.board(), text).unwrap();
    }

    /// Change the board, or the block's layout, as a save in KiCad would.
    fn edit(&self, path: PathBuf, from: &str, to: &str) {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "nothing to change: {from}");
        std::fs::write(path, text.replace(from, to)).unwrap();
    }

    /// With no KiCad to reach.
    async fn call(&self, tool: &str, arguments: Value) -> (bool, Value) {
        self.call_at("", tool, arguments).await
    }

    async fn call_at(&self, kicad: &str, tool: &str, mut arguments: Value) -> (bool, Value) {
        arguments["board"] = json!(self.board());
        let handler = crate::test_handler(ServerConfig {
            ipc_address: kicad.to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": format!("{tool}_pcb_design_block"), "arguments": arguments }
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        // Every refusal here is an expected one, that says what it is about.
        assert!(reporter.captured().is_empty(), "{text}");
        let body: Value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
        if result.is_error {
            assert!(
                !body["message"].as_str().unwrap_or_default().is_empty(),
                "{body:#}"
            );
        }
        (result.is_error, body)
    }

    async fn ok(&self, tool: &str, arguments: Value) -> Value {
        let (is_error, body) = self.call(tool, arguments).await;
        assert!(!is_error, "{body:#}");
        body
    }

    /// Dry-run, then apply that plan.
    async fn apply(&self, mut arguments: Value) -> Value {
        let before = self.text();
        let plan = self.ok("apply", arguments.clone()).await;
        assert_eq!(plan["status"], "ready", "{plan:#}");
        assert_eq!(self.text(), before, "a dry run writes nothing");
        arguments["dry_run"] = json!(false);
        arguments["expected_plan_revision"] = plan["plan_revision"].clone();
        let body = self.ok("apply", arguments).await;
        assert_eq!(body["status"], "applied", "{body:#}");
        body
    }

    /// The reasons a plan is blocked for, the same from a dry run and an
    /// apply, which leaves the board as it was.
    async fn blocked(&self, mut arguments: Value) -> Vec<String> {
        let before = self.text();
        let plan = self.ok("apply", arguments.clone()).await;
        assert_eq!(plan["status"], "blocked", "{plan:#}");
        assert_eq!(plan["plan_revision"], Value::Null);
        arguments["dry_run"] = json!(false);
        let (is_error, body) = self.call("apply", arguments).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
        assert_eq!(body["error"]["reasons"], plan["reasons"], "{body:#}");
        assert_eq!(self.text(), before, "a blocked plan writes nothing");
        serde_json::from_value(plan["reasons"].clone()).unwrap()
    }

    async fn invalid(&self, tool: &str, arguments: Value, field: &str) {
        let (is_error, body) = self.call(tool, arguments).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
        assert_eq!(body["error"]["field"], field, "{body:#}");
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{FIXTURES}/{name}.kicad_pcb")).unwrap()
}

/// The second filter's place, where `generate.py` turns the first one's copy.
fn second() -> Value {
    json!({ "block": "Copperpour_Test:Filter", "group_name": "Second", "x": 90, "y": 60, "rotation": 30,
            "anchor_reference": "R1",
            "footprint_map": { "R1": "R2", "C1": "C2" } })
}

/// A third filter of added footprints.
fn third() -> Value {
    json!({ "block": "Copperpour_Test:Filter", "group_name": "Third", "x": 90, "y": 90,
            "footprint_map": { "R1": "R3", "C1": "C3" },
            "net_map": { "/A/IN": "/C/IN", "/A/OUT": "/C/OUT", "GND": "GND" } })
}

fn strings(node: Option<&SexpNode>) -> Vec<String> {
    let children = node.and_then(SexpNode::children).unwrap_or_default();
    let values = children.iter().skip(1).filter_map(SexpNode::as_str);
    values.map(str::to_string).collect()
}

/// The board's one group with this name.
fn group(text: &str, name: &str) -> SexpNode {
    let root = parse_sexp(text).unwrap();
    let groups = root.find_all("group").into_iter();
    let named: Vec<_> = groups
        .filter(|group| group.get(1).and_then(SexpNode::as_str) == Some(name))
        .collect();
    assert_eq!(named.len(), 1, "groups named {name}");
    named[0].clone()
}

/// The top-level items for which `keep` is true of their uuid.
fn items(text: &str, keep: impl Fn(&String) -> bool) -> Vec<SexpNode> {
    let root = parse_sexp(text).unwrap();
    let children = root.children().unwrap().iter();
    children
        .filter(|node| node.head() != Some("group"))
        .filter(|node| {
            node.find_str("uuid")
                .is_some_and(|id| keep(&id.to_string()))
        })
        .cloned()
        .collect()
}

fn members(text: &str, name: &str) -> Vec<SexpNode> {
    let ids = strings(group(text, name).find("members"));
    let members = items(text, |id| ids.contains(id));
    assert_eq!(members.len(), ids.len(), "every member is on the board");
    members
}

/// Every point `node` names, in nm.
fn points(node: &SexpNode, into: &mut Vec<(String, i64, i64)>) {
    if let (Some(tag), Some((x, y))) = (node.head(), node.finite_pair())
        && ["at", "start", "mid", "end", "xy"].contains(&tag)
    {
        into.push((tag.to_string(), mm_to_nm(x), mm_to_nm(y)));
    }
    for child in node.children().unwrap_or_default() {
        if child.head() != Some("filled_polygon") {
            points(child, into);
        }
    }
}

/// What an item is and where: kind, layers, net, text angle and points.
fn drawn(node: &SexpNode) -> String {
    let mut at = Vec::new();
    points(node, &mut at);
    let layers = [strings(node.find("layer")), strings(node.find("layers"))].concat();
    let angle = node.find("at").and_then(|at| at.get_f64(3));
    let net = node.find_str("net").unwrap_or_default();
    format!("{:?} {layers:?} {net} {angle:?} {at:?}", node.head())
}

/// Every item but footprints, drawn.
fn drawing(nodes: &[SexpNode]) -> BTreeSet<String> {
    let nodes = nodes.iter().filter(|node| node.head() != Some("footprint"));
    nodes.map(drawn).collect()
}

fn footprint<'a>(nodes: &'a [SexpNode], reference: &str) -> &'a SexpNode {
    let named = |node: &&SexpNode| node.property_value("Reference") == Some(reference);
    nodes.iter().find(named).unwrap()
}

fn pad_nets(footprint: &SexpNode) -> Vec<&str> {
    let pads = footprint.find_all("pad").into_iter();
    pads.map(|pad| pad.find_str("net").unwrap_or_default())
        .collect()
}

/// The issue's acceptance check.
#[tokio::test]
async fn a_block_placed_twice_and_applied_again_keeps_every_link_and_net() {
    let bench = Bench::with_block().await;
    let plan = bench.apply(second()).await;
    let nets = json!([
        { "block_net": "/A/OUT", "net": "/B/OUT", "source": "pads" },
        { "block_net": "GND", "net": "GND", "source": "pads" },
    ]);
    assert_eq!(plan["nets"], nets, "{plan:#}");
    assert_eq!(plan["joined_nets"], json!({}));
    // R2 stays on the track that feeds it.
    assert_eq!(plan["connections"]["lost"]["count"], 0, "{plan:#}");
    let text = bench.text();
    let filter = members(&text, "Second");
    // pcbnew's own turn and move of the filter's drawing.
    let carried = items(&fixture("carried"), |_| true);
    assert_eq!(drawing(&filter), drawing(&carried));
    assert_eq!(pad_nets(footprint(&filter, "R2")), ["/B/IN", "/B/OUT"]);
    assert_eq!(pad_nets(footprint(&filter, "C2")), ["/B/OUT", "GND"]);

    bench.apply(third()).await;
    let twice = bench.text();
    let filter = members(&twice, "Third");
    assert_eq!(pad_nets(footprint(&filter, "R3")), ["/C/IN", "/C/OUT"]);
    assert_eq!(pad_nets(footprint(&filter, "C3")), ["/C/OUT", "GND"]);
    for reference in ["R3", "C3"] {
        let symbol = footprint(&filter, reference).find("path");
        assert_eq!(symbol, None, "an added copy stands for no symbol");
    }

    // The blind via and its track move in the block.
    bench.edit(bench.layout(), "(at 52 49)", "(at 52 48)");
    bench.edit(bench.layout(), "(end 52 46)", "(end 52 44)");
    let before = group(&twice, "Second");
    let plan = bench.apply(json!({ "group": "Second" })).await;
    assert_eq!(plan["block"], "Copperpour_Test:Filter", "{plan:#}");
    let again = bench.text();
    let after = group(&again, "Second");
    assert_eq!(after.find_str("lib_id"), Some("Copperpour_Test:Filter"));
    assert_eq!(after.find_str("uuid"), before.find_str("uuid"));
    let filter = members(&again, "Second");
    assert_eq!(filter.len(), members(&twice, "Second").len());
    for reference in ["R2", "C2"] {
        let was = members(&twice, "Second");
        assert_eq!(footprint(&filter, reference), footprint(&was, reference));
    }
    let via = filter
        .iter()
        .find(|item| strings(item.find("layers")) == ["F.Cu", "In1.Cu"]);
    let via = via.expect("the blind via keeps its span");
    // (52, 48) turned by 30 degrees about (50, 50) and moved to (90, 60).
    let (x, y) = via.find("at").unwrap().finite_pair().unwrap();
    assert!(
        (x - 90.732_051).abs() < 2e-6 && (y - 57.267_949).abs() < 2e-6,
        "{x} {y}"
    );
    assert_eq!(via.find_str("net"), Some("/B/OUT"));
    // Everything outside the group is as it was.
    let ids = |text: &str| strings(group(text, "Second").find("members"));
    let (old, new) = (ids(&twice), ids(&again));
    assert_eq!(
        items(&twice, |id| !old.contains(id)),
        items(&again, |id| !new.contains(id))
    );
    assert_eq!(group(&twice, "Third"), group(&again, "Third"));
}

#[tokio::test]
async fn a_net_with_no_answer_leaves_the_board_untouched() {
    let bench = Bench::with_block().await;
    let mut arguments = third();
    arguments["net_map"] = json!({ "/A/IN": "/C/IN" });
    // GND is on the board, which is no reason to join it.
    assert_eq!(
        bench.blocked(arguments.clone()).await,
        [
            "name the board's net for the block's /A/OUT in net_map",
            "name the board's net for the block's GND in net_map"
        ]
    );
    arguments["net_map"] = json!({ "/A/IN": "/C", "/A/OUT": "/C", "GND": "", "/Y": "/Y" });
    assert_eq!(
        bench.blocked(arguments.clone()).await,
        ["the block adds nothing on a net /Y to map"]
    );
    // Two nets on one, and one on none, are the caller's to choose.
    arguments["net_map"].as_object_mut().unwrap().remove("/Y");
    let plan = bench.apply(arguments).await;
    assert_eq!(plan["joined_nets"], json!({ "/C": ["/A/IN", "/A/OUT"] }));
    let filter = members(&bench.text(), "Third");
    assert_eq!(pad_nets(footprint(&filter, "C3")), ["/C", ""]);
    assert!(!bench.text().contains("(net \"\")"));
    // Nets that become none are not joined, and KiCad's net of an unconnected
    // pad becomes none unasked.
    let bench = Bench::with_block().await;
    bench.edit(bench.layout(), "\"GND\"", "\"unconnected-(C1-Pad2)\"");
    let mut arguments = third();
    arguments["net_map"] = json!({ "/A/IN": "/C", "/A/OUT": "" });
    let plan = bench.apply(arguments).await;
    assert_eq!(plan["joined_nets"], json!({}));
    let filter = members(&bench.text(), "Third");
    assert_eq!(pad_nets(footprint(&filter, "C3")), ["", ""]);
}

#[tokio::test]
async fn pads_that_disagree_block_the_plan() {
    let bench = Bench::with_block().await;
    let text = bench.text();
    let mut arguments = second();
    // C2 off R2's net.
    let c2 = text.find("(at 120 80)").unwrap();
    let mut apart = text.clone();
    let net = c2 + text[c2..].find("/B/OUT").unwrap();
    apart.replace_range(net..net + 6, "/B/OFF");
    bench.write(&apart);
    let reasons = bench.blocked(arguments.clone()).await;
    assert_eq!(reasons, ["/A/OUT becomes /B/OFF and /B/OUT"]);
    // C2's ground on no net.
    let mut open = text.clone();
    let net = c2 + text[c2..].find("(net \"GND\")").unwrap();
    open.replace_range(net..net + "(net \"GND\")".len(), "");
    bench.write(&open);
    let reasons = bench.blocked(arguments.clone()).await;
    assert_eq!(reasons, ["the matched pads of GND are on no net"]);
    // Which the caller may have meant.
    arguments["net_map"] = json!({ "GND": "" });
    let plan = bench.ok("apply", arguments.clone()).await;
    assert_eq!(plan["status"], "ready", "{plan:#}");
    // A map against the pads.
    bench.write(&text);
    let reasons = bench.blocked(arguments.clone()).await;
    assert_eq!(reasons, ["GND becomes no net and GND"]);
    arguments["net_map"] = json!({ "GND": "/X" });
    let reasons = bench.blocked(arguments).await;
    assert_eq!(reasons, ["GND becomes /X and GND"]);
}

#[tokio::test]
async fn the_group_a_block_was_saved_from_takes_its_link() {
    let bench = Bench::with_block().await;
    let before = bench.text();
    let plan = bench
        .apply(json!({ "group": "Filter", "block": "Copperpour_Test:Filter" }))
        .await;
    // Matched by the symbols they stand for.
    assert_eq!(plan["footprints"][0]["action"], "placed", "{plan:#}");
    assert_eq!(plan["group"]["previous_block"], Value::Null);
    assert_eq!(plan["zones_need_refill"], true);
    // The input track still ends on R1.
    let none = json!({ "count": 0, "items": [] });
    let connections = json!({ "gained": none, "lost": none });
    assert_eq!(plan["connections"], connections, "{plan:#}");
    let text = bench.text();
    assert_eq!(
        group(&text, "Filter").find_str("lib_id"),
        Some("Copperpour_Test:Filter")
    );
    assert_eq!(
        drawing(&members(&text, "Filter")),
        drawing(&members(&before, "Filter"))
    );
    assert!(!text.contains("filled_polygon") && !text.contains("(fill yes"));
}

#[tokio::test]
async fn copies_are_matched_by_what_they_are_and_told_apart_by_the_map() {
    let bench = Bench::with_block().await;
    bench.apply(third()).await;
    // R3 and C3 stand for no symbol; a value each tells them apart.
    bench.ok("apply", json!({ "group": "Third" })).await;
    bench.edit(bench.board(), "\"100n\"", "\"1k\"");
    bench.edit(bench.layout(), "\"100n\"", "\"1k\"");
    let reasons = bench.blocked(json!({ "group": "Third" })).await;
    assert_eq!(reasons.len(), 4, "{reasons:#?}");
    assert!(reasons[0].starts_with("no one footprint of the group matches"));
    // One named leaves one for the other.
    let map = json!({ "R1": "R3" });
    let plan = bench
        .apply(json!({ "group": "Third", "footprint_map": map }))
        .await;
    assert_eq!(plan["nets"][0]["source"], "pads", "{plan:#}");
    let filter = members(&bench.text(), "Third");
    assert_eq!(pad_nets(footprint(&filter, "C3")), ["/C/OUT", "GND"]);
}

#[tokio::test]
async fn a_footprint_that_joins_a_group_takes_its_place_in_it() {
    let bench = Bench::with_block().await;
    // A group of R2 alone, and C2 elsewhere.
    let group = "\n(group \"Second\" (uuid \"99999999-0000-4000-8000-000000000001\") \
                 (members \"05d671e8-a088-40ae-9263-c509c97910fd\"))\n";
    bench.write(&bench.text().replacen('\n', group, 1));
    bench
        .apply(
            json!({ "group": "Second", "block": "Copperpour_Test:Filter",
                       "footprint_map": { "C1": "C2" } }),
        )
        .await;
    // R2, of the group before, stays and sets where the block goes.
    let filter = members(&bench.text(), "Second");
    assert_eq!(
        drawing(&filter),
        drawing(&items(&fixture("carried"), |_| true))
    );
    let c2 = footprint(&filter, "C2").find("at").unwrap().finite_pair();
    assert_ne!(c2, Some((120.0, 80.0)));
}

#[tokio::test]
async fn a_block_without_one_footprint_of_each_reference_is_refused() {
    let bench = Bench::with_block().await;
    let layout = std::fs::read_to_string(bench.layout()).unwrap();
    std::fs::write(bench.layout(), layout.replace("\"C1\"", "\"R1\"")).unwrap();
    let mut arguments = third();
    arguments["footprint_map"] = json!({ "R1": "R3" });
    let reasons = bench.blocked(arguments).await;
    assert!(reasons.contains(&"the block has two footprints R1".to_string()));
    let mut bare = layout;
    while let Some(start) = bare.find("(footprint \"") {
        let (start, end) = copperpour_sexp::writer::find_balanced_block(&bare, start).unwrap();
        bare.replace_range(start..end, "");
    }
    std::fs::write(bench.layout(), bare).unwrap();
    let arguments = json!({ "block": "Copperpour_Test:Filter", "x": 90, "y": 90,
                            "net_map": { "/A/OUT": "/C/OUT", "GND": "GND" } });
    let reasons = bench.blocked(arguments).await;
    assert_eq!(reasons, ["the block has no footprint to place it by"]);
}

#[tokio::test]
async fn a_group_with_no_footprint_to_anchor_by_is_refused() {
    let bench = Bench::with_block().await;
    let group = "\n(group \"Tracks\" (uuid \"99999999-0000-4000-8000-000000000001\") \
                 (members \"3ba53f38-89e8-4819-a072-1988b2df7255\"))\n";
    bench.write(&bench.text().replacen('\n', group, 1));
    let mut arguments = json!({ "group": "Tracks", "block": "Copperpour_Test:Filter",
                                "footprint_map": { "R1": "R2", "C1": "C2" } });
    let reasons = bench.blocked(arguments.clone()).await;
    assert_eq!(
        reasons,
        [
            "no footprint of the block matches one in the group to anchor it by; place the block in \
          a new group"
        ]
    );
    arguments["anchor_reference"] = json!("C1");
    let reasons = bench.blocked(arguments).await;
    assert_eq!(
        reasons,
        ["the block's C1 matches no footprint in the group to anchor it by"]
    );
}

#[tokio::test]
async fn a_block_that_reaches_past_the_board_limit_is_refused() {
    let bench = Bench::with_block().await;
    // C1 stands 4 mm right of R1, and a drawn line ends 4 mm right of C1.
    for (anchor, reason) in [
        ("R1", "the block's C1: 2151 mm is beyond the ±"),
        ("C1", "2151 mm is beyond the ±"),
    ] {
        let mut arguments = third();
        arguments["anchor_reference"] = json!(anchor);
        arguments["x"] = json!(2147);
        let reasons = bench.blocked(arguments).await;
        assert!(reasons[0].starts_with(reason), "{reasons:#?}");
    }
}

#[tokio::test]
async fn a_net_named_like_an_item_keeps_its_name() {
    let bench = Bench::with_block().await;
    let mut arguments = third();
    let layout = items(&std::fs::read_to_string(bench.layout()).unwrap(), |_| true);
    let track = layout.iter().find(|item| item.head() == Some("segment"));
    let name = track.unwrap().find_str("uuid").unwrap();
    // On the block and on the board.
    let quoted = format!("\"{name}\"");
    bench.edit(bench.layout(), "\"/A/OUT\"", &quoted);
    arguments["net_map"] = json!({ "/A/IN": "/C/IN", name: name, "GND": "GND" });
    bench.apply(arguments).await;
    let filter = members(&bench.text(), "Third");
    assert_eq!(pad_nets(footprint(&filter, "R3")), ["/C/IN", name]);
    let nets = filter.iter().filter_map(|item| item.find_str("net"));
    assert_eq!(nets.filter(|net| *net == name).count(), 4);
}

#[tokio::test]
async fn pads_that_share_a_number_keep_their_own_nets() {
    let bench = Bench::with_block().await;
    for path in [bench.board(), bench.layout()] {
        bench.edit(path, "(pad \"1\"", "(pad \"2\"");
    }
    let text = bench.text();
    let plan = bench.apply(second()).await;
    assert_eq!(plan["nets"][0]["net"], "/B/OUT", "{plan:#}");
    assert_eq!(plan["nets"][1]["net"], "GND", "{plan:#}");
    // Which is which is not known once their places differ.
    bench.write(&text);
    bench.edit(bench.layout(), "(at -1 0)", "(at 2 0)");
    let reasons = bench.blocked(second()).await;
    let reason = "R2 has pads that share a number on several nets, and not where the block's R1 \
                  has them";
    assert_eq!(reasons, [reason]);
    // On one net it does not matter.
    bench.edit(bench.board(), "\"/B/IN\"", "\"/B/OUT\"");
    bench.apply(second()).await;
}

#[tokio::test]
async fn a_filled_rectangle_turns_by_right_angles() {
    let bench = Bench::with_block().await;
    bench.edit(bench.layout(), "(gr_line", "(gr_rect\n(fill yes)");
    let mut arguments = third();
    arguments["rotation"] = json!(90);
    bench.apply(arguments).await;
    let filter = members(&bench.text(), "Third");
    let shape = filter.iter().find(|item| item.head() == Some("gr_rect"));
    assert_eq!(shape.unwrap().find_str("fill"), Some("yes"));
}

#[tokio::test]
async fn a_pad_on_every_layer_needs_no_layer_of_that_name() {
    let bench = Bench::with_block().await;
    let layers = "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")";
    bench.edit(bench.layout(), layers, "(layers \"*.Cu\" \"*.Mask\")");
    bench.apply(third()).await;
}

#[tokio::test]
async fn a_footprint_new_to_the_block_joins_the_group() {
    let bench = Bench::with_block().await;
    bench.apply(second()).await;
    // R9 in the block, of a kind the group has none of.
    let layout = std::fs::read_to_string(bench.layout()).unwrap();
    let start = layout.find("(footprint \"").unwrap();
    let (start, end) = copperpour_sexp::writer::find_balanced_block(&layout, start).unwrap();
    let mut extra = layout[start..end].replace("Two_Pads", "Other");
    for (from, to) in [
        ("\"C1\"", "\"R9\""),
        ("\"R1\"", "\"R9\""),
        ("000b\"", "000c\""),
    ] {
        extra = extra.replace(from, to);
    }
    let ids = parse_sexp(&extra).unwrap();
    extra = extra.replace(
        ids.find_str("uuid").unwrap(),
        "99999999-0000-4000-8000-000000000000",
    );
    extra = extra.replace("000a\"", "000c\"");
    std::fs::write(
        bench.layout(),
        layout.replacen('\n', &format!("\n{extra}\n"), 1),
    )
    .unwrap();
    let reasons = bench.blocked(json!({ "group": "Second" })).await;
    assert_eq!(
        reasons,
        [
            "no one footprint of the group matches the block's R9; name it in footprint_map, or a \
          new reference to add it"
        ]
    );
    let map = json!({ "R9": "R9" });
    let plan = bench
        .apply(json!({ "group": "Second", "footprint_map": map }))
        .await;
    assert_eq!(plan["added"]["footprint"], 1, "{plan:#}");
    // Gone from the block again, the group's R9 is not deleted unasked.
    std::fs::write(bench.layout(), layout).unwrap();
    let reasons = bench.blocked(json!({ "group": "Second" })).await;
    assert_eq!(
        reasons,
        ["R9 in the group matches no footprint of the block"]
    );
}

#[tokio::test]
async fn a_footprint_that_cannot_take_the_blocks_place_blocks_the_plan() {
    let bench = Bench::with_block().await;
    let text = bench.text();
    let r2 = text.find("(at 90 60 30)").unwrap();
    let start = text[..r2].rfind("(footprint").unwrap();
    let (start, end) = copperpour_sexp::writer::find_balanced_block(&text, start).unwrap();
    let r2 = |from: &str, to: &str| {
        let changed = text[start..end].replacen(from, to, 1);
        format!("{}{changed}{}", &text[..start], &text[end..])
    };
    for (board, reason) in [
        (
            r2("Test:Two_Pads", "Test:Other"),
            "the block's R1 has footprint Test:Two_Pads and R2 has Test:Other",
        ),
        (
            r2("(pad \"2\"", "(pad \"3\""),
            "the block's R1 has pads 1 2 and R2 has 1 3",
        ),
        (
            r2("(layer \"F.Cu\")", "(layer \"B.Cu\")"),
            "the block's R1 has side F.Cu and R2 has B.Cu",
        ),
        (
            text.replace("\"C2\"", "\"R2\""),
            "the board has several footprints R2",
        ),
    ] {
        bench.write(&board);
        let reasons = bench.blocked(second()).await;
        assert!(reasons.contains(&reason.to_string()), "{reasons:#?}");
    }
    bench.write(&text);
    for (map, reason) in [
        (
            json!({ "R1": "J1", "C1": "J1" }),
            "two footprints become J1",
        ),
        (
            json!({ "R1": "R9", "C1": "R9" }),
            "two footprints become R9",
        ),
        (
            json!({ "R7": "R2" }),
            "the block has no footprint R7 to map",
        ),
        (
            json!({ "C1": "C2" }),
            "R1 is on the board already; give the block's R1 a reference in footprint_map",
        ),
        (json!({ "R1": "R1", "C1": "C2" }), "R1 is in another group"),
    ] {
        let mut arguments = second();
        arguments["footprint_map"] = map;
        let reasons = bench.blocked(arguments).await;
        assert!(reasons.contains(&reason.to_string()), "{reasons:#?}");
    }
    // One reason for one mistake.
    let mut arguments = second();
    arguments["footprint_map"] = json!({ "R1": "R1", "C1": "C2" });
    let reasons = bench.blocked(arguments).await;
    assert_eq!(reasons, ["R1 is in another group"]);
}

const INNER: &str = "the block uses inner copper, or a blind, buried or micro via, of a 4-layer \
                     board and this one has 3 copper layers";

#[tokio::test]
async fn a_board_the_block_does_not_fit_is_refused() {
    let bench = Bench::with_block().await;
    let text = bench.text();
    let layout = std::fs::read_to_string(bench.layout()).unwrap();
    let inner = "\t\t(6 \"In2.Cu\" signal)\n";
    for (board, block, expected) in [
        (text.replace(inner, ""), layout.clone(), INNER),
        (
            text.replace("\t\t(4 \"In1.Cu\" signal)\n", ""),
            layout.clone(),
            "the board has no layer In1.Cu, which the block uses",
        ),
        (
            text.replace("(version 20260206)", "(version 20260207)"),
            layout.clone(),
            "the block has board file version 20260206 and this board 20260207; save both in one \
             KiCad version",
        ),
        (
            text.clone(),
            layout.replace("(gr_text ", "(gr_text_box "),
            "in the block, 088438bf-24cc-4021-a12e-e1da3031f5ba is a gr_text_box",
        ),
        (
            text.clone(),
            layout.replace("(start 48 54)", "(start 48)"),
            "an item has an unreadable (start 48)",
        ),
        (
            text.replace("(start 44 70)", "(start 44)"),
            layout.clone(),
            "segment 783293b7-0732-4f5b-8e9b-87d85ee8dcc7 has no readable (start x y)",
        ),
        (
            text.clone(),
            layout.replace("(gr_line", "(gr_rect"),
            "a rectangle cannot turn by 30 degrees; draw it as a polygon",
        ),
        (
            text.clone(),
            layout.replacen('\n', "\n(group \"G\" (uuid \"g\") (members))\n", 1),
            "the block holds a group; ungroup its items and save it again",
        ),
    ] {
        bench.write(&board);
        std::fs::write(bench.layout(), block).unwrap();
        let reasons = bench.blocked(second()).await;
        assert!(
            reasons.contains(&expected.to_string()),
            "{expected}: {reasons:#?}"
        );
    }
    // Copper on the outer layers alone fits any board.
    let id = fixture_id();
    let outer = layout
        .replace("via blind", "via")
        .replace("\"In1.Cu\")\n\t\t(net", "\"B.Cu\")\n\t\t(net");
    assert!(!outer[outer.find(&id).unwrap()..].contains("In1.Cu"));
    bench.write(&text.replace(inner, ""));
    // But not with a via that stands for a neighbouring layer, or a track
    // inside.
    let micro = outer.replacen("(via", "(via micro", 1);
    let (back, inside) = ("(layer \"B.Cu\")\n\t\t(net", "(layer \"In1.Cu\")\n\t\t(net");
    let inside = outer.replacen(back, inside, 1);
    for block in [micro, inside] {
        assert_ne!(block, outer);
        std::fs::write(bench.layout(), block).unwrap();
        assert_eq!(bench.blocked(second()).await, [INNER]);
    }
    std::fs::write(bench.layout(), outer).unwrap();
    bench.apply(second()).await;
}

fn fixture_id() -> String {
    // The filter's silkscreen text, before its routing in the file.
    "088438bf-24cc-4021-a12e-e1da3031f5ba".to_string()
}

#[tokio::test]
async fn the_plan_names_the_connections_that_change() {
    let bench = Bench::with_block().await;
    // Off R2's track, and across the track on /X.
    let mut arguments = second();
    for (key, value) in [("x", 50), ("y", 70), ("rotation", 0)] {
        arguments[key] = json!(value);
    }
    let plan = bench.ok("apply", arguments).await;
    let track = |id: &str| format!("segment {id}");
    let feed = track("3ba53f38-89e8-4819-a072-1988b2df7255");
    assert_eq!(
        plan["connections"]["lost"],
        json!({ "count": 1, "items": [{ "item": feed, "net": "/B/IN" }] })
    );
    let crossed = track("783293b7-0732-4f5b-8e9b-87d85ee8dcc7");
    assert_eq!(
        plan["net_conflicts"]["items"],
        json!([
            { "item": crossed, "net": "/X", "group_net": "/B/IN" },
            { "item": crossed, "net": "/X", "group_net": "/B/OUT" },
        ])
    );
}

/// What the plan says the track on /X runs across, with that track at `y` on
/// `layer`, the filter on y = 70, and the board edited.
async fn crossed(y: f64, layer: &str, edits: &[(&str, &str)]) -> Vec<String> {
    let bench = Bench::with_block().await;
    let track = "(start 44 70)\n\t\t(end 60 70)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")";
    let moved = format!("(start 44 {y}) (end 60 {y}) (width 0.2) (layer \"{layer}\")");
    bench.edit(bench.board(), track, &moved);
    for (from, to) in edits {
        bench.edit(bench.board(), from, to);
    }
    let mut arguments = second();
    for (key, value) in [("x", 50), ("y", 70), ("rotation", 0)] {
        arguments[key] = json!(value);
    }
    let plan = bench.ok("apply", arguments).await;
    let items = plan["net_conflicts"]["items"].as_array().unwrap().iter();
    items
        .map(|item| item["group_net"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn copper_meets_where_it_is_on_one_layer_and_as_wide_as_its_pad() {
    let none: [&str; 0] = [];
    // Under the filter, and under its through via at (56, 72).
    assert_eq!(crossed(70.0, "B.Cu", &[]).await, none);
    assert_eq!(crossed(72.0, "B.Cu", &[]).await, ["GND"]);
    // Past R2's pads, 0.8 mm high; 0.6 mm high; and with no copper.
    assert_eq!(crossed(70.45, "F.Cu", &[]).await, ["/B/IN", "/B/OUT"]);
    let flat = ("(size 0.6 0.8)", "(size 0.8 0.6)");
    assert!(
        !crossed(70.45, "F.Cu", &[flat])
            .await
            .contains(&"/B/IN".to_string())
    );
    let hole = ("(pad \"1\" smd", "(pad \"1\" np_thru_hole");
    assert!(
        !crossed(70.45, "F.Cu", &[hole])
            .await
            .contains(&"/B/IN".to_string())
    );
    // Only at the corner of pad 1, (49.3, 70.4), and not once that is round;
    // then on the side of a large pad, and inside its corner.
    for (x, y, size, shape, meets) in [
        (49.35, 70.45, "0.6 0.8", "rect", true),
        (
            49.35,
            70.45,
            "0.6 0.8",
            "roundrect (roundrect_rratio 0.05)",
            true,
        ),
        (
            49.35,
            70.45,
            "0.6 0.8",
            "roundrect (roundrect_rratio 0.5)",
            false,
        ),
        (49.35, 70.45, "0.6 0.8", "oval", false),
        (51.05, 71.6, "4 4", "rect", true),
        (50.6, 71.6, "4 4", "rect", true),
    ] {
        let line = format!("(start 44 {y}) (end 60 {y})");
        let point = format!("(start {x} {y}) (end {x} {y}1)");
        let (size, shape) = (format!("(size {size})"), format!("(pad \"1\" smd {shape}"));
        let edits = [
            (line.as_str(), point.as_str()),
            ("(size 0.6 0.8)", &size),
            ("(pad \"1\" smd rect", &shape),
        ];
        let nets = crossed(y, "F.Cu", &edits).await;
        assert_eq!(nets.contains(&"/B/IN".to_string()), meets, "{edits:?}");
    }
}

#[tokio::test]
async fn the_anchor_stays_where_it_is() {
    let bench = Bench::with_block().await;
    let text = bench.text();
    // C1 moves in the block, 1 mm to the right.
    bench.edit(bench.layout(), "(at 54 51 -90)", "(at 55 51 -90)");
    for (anchor, still, moved, to) in [
        (None, "C1", "R1", (49.0, 50.0)),
        (Some("R1"), "R1", "C1", (55.0, 51.0)),
    ] {
        bench.write(&text);
        let mut arguments = json!({ "group": "Filter", "block": "Copperpour_Test:Filter" });
        if let Some(anchor) = anchor {
            arguments["anchor_reference"] = json!(anchor);
        }
        bench.apply(arguments).await;
        let (was, is) = (members(&text, "Filter"), members(&bench.text(), "Filter"));
        assert_eq!(footprint(&is, still), footprint(&was, still));
        let at = footprint(&is, moved).find("at").unwrap().finite_pair();
        assert_eq!(at, Some(to));
    }
    // Turned on the spot.
    bench.write(&text);
    bench.edit(bench.layout(), "(at 55 51 -90)", "(at 54 51 180)");
    bench
        .apply(json!({ "group": "Filter", "block": "Copperpour_Test:Filter", "anchor_reference": "R1" }))
        .await;
    let c1 = members(&bench.text(), "Filter");
    let angle = footprint(&c1, "C1").find("at").unwrap().get_f64(3);
    assert_eq!(angle, Some(180.0));
    let arguments =
        json!({ "group": "Filter", "block": "Copperpour_Test:Filter", "anchor_reference": "U1" });
    let reasons = bench.blocked(arguments).await;
    assert_eq!(reasons, ["the block has no U1 to anchor it by"]);
}

#[tokio::test]
async fn only_the_plan_of_the_dry_run_is_applied() {
    let bench = Bench::with_block().await;
    let plan = bench.ok("apply", second()).await;
    let mut arguments = second();
    arguments["dry_run"] = json!(false);
    let field = "expected_plan_revision";
    bench.invalid("apply", arguments.clone(), field).await;
    arguments[field] = plan["plan_revision"].clone();
    bench.edit(bench.layout(), "(at 52 49)", "(at 52 48)");
    let before = bench.text();
    let (is_error, body) = bench.call("apply", arguments).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "stale_target", "{body:#}");
    assert_eq!(bench.text(), before);
}

#[tokio::test]
async fn copies_share_no_uuid_or_zone_name() {
    let bench = Bench::with_block().await;
    bench.write(&bench.text().replace('\n', "\r\n"));
    // A footprint of the block has a group and a KiCad 11 constraint of its own.
    let pads = |part: &SexpNode| -> Vec<String> {
        let pads = part.find_all("pad").into_iter();
        pads.map(|pad| pad.find_str("uuid").unwrap().into())
            .collect()
    };
    let layout = std::fs::read_to_string(bench.layout()).unwrap();
    let drawn = items(&layout, |_| true);
    let part = drawn.iter().find(|item| item.head() == Some("footprint"));
    let [a, b] = &pads(part.unwrap())[..] else {
        panic!("two pads")
    };
    let own = format!(
        "(group \"pads\" (uuid \"0c7c6d0e-6a34-4f0c-8a53-5d8f5d1c9a10\") (members \"{a}\" \"{b}\"))
        (constraint (type coincident) (uuid \"0c7c6d0e-6a34-4f0c-8a53-5d8f5d1c9a11\")
        (members (member \"{a}\" start) (member \"{b}\" end)))
        (pad \"1\""
    );
    std::fs::write(bench.layout(), layout.replacen("(pad \"1\"", &own, 1)).unwrap();
    bench.apply(second()).await;
    bench.apply(third()).await;
    let text = bench.text();
    let filter = members(&text, "Third");
    let part = filter.iter().find(|part| part.find("group").is_some());
    let part = part.unwrap();
    let named = |tag| part.find(tag).unwrap().find("members");
    assert_eq!(strings(named("group")), pads(part));
    let constrained = named("constraint").unwrap().find_all("member");
    let constrained = constrained.iter().flat_map(|member| strings(Some(member)));
    let pads = pads(part);
    assert_eq!(
        constrained.collect::<Vec<_>>(),
        [pads[0].as_str(), "start", &pads[1], "end"]
    );
    assert!(!text.replace("\r\n", "").contains('\n'), "one line ending");
    let ids: Vec<&str> = text
        .split("(uuid \"")
        .skip(1)
        .map(|rest| &rest[..36])
        .collect();
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
    // A copy applied again takes its own name back.
    bench.apply(json!({ "group": "Second" })).await;
    for text in [text.clone(), bench.text()] {
        for name in ["filter_gnd", "filter_gnd_1", "filter_gnd_2"] {
            assert_eq!(text.matches(&format!("(name \"{name}\")")).count(), 1);
        }
    }
}

#[tokio::test]
async fn a_saved_block_holds_the_selection_and_keeps_its_schematic() {
    let bench = Bench::new();
    let before = bench.text();
    let mut arguments =
        json!({ "library": "Copperpour_Test", "name": "Filter", "group": "Filter" });
    bench.invalid("save", arguments.clone(), "library").await;
    arguments["create_library"] = json!(true);
    let body = bench.ok("save", arguments.clone()).await;
    assert_eq!(body["replaced"], false);
    assert_eq!(body["library_created"], true);
    assert_eq!(bench.text(), before, "the board is only read");
    let table = bench.dir.path().join("design-block-lib-table");
    let table = parse_sexp(&std::fs::read_to_string(table).unwrap()).unwrap();
    assert_eq!(table.head(), Some("design_block_lib_table"));
    let uri = table.find("lib").unwrap().find_str("uri");
    assert_eq!(uri, Some("${KIPRJMOD}/Copperpour_Test.kicad_blocks"));
    let layout = std::fs::read_to_string(bench.layout()).unwrap();
    assert_eq!(items(&layout, |_| true), members(&before, "Filter"));
    let (saved, board) = (parse_sexp(&layout).unwrap(), parse_sexp(&before).unwrap());
    for settings in ["version", "general", "layers", "setup"] {
        assert_eq!(saved.find(settings), board.find(settings));
    }

    // Without its row, the library's own layout is still in the way, and the
    // row is not written for a refusal.
    let table = bench.dir.path().join("design-block-lib-table");
    let row = std::fs::read_to_string(&table).unwrap();
    std::fs::remove_file(&table).unwrap();
    let (_, body) = bench.call("save", arguments.clone()).await;
    assert_eq!(body["error"]["kind"], "conflict", "{body:#}");
    assert!(!table.exists());
    std::fs::write(&table, row).unwrap();

    let schematic = bench.layout().with_extension("kicad_sch");
    std::fs::write(&schematic, "(kicad_sch)").unwrap();
    let (is_error, body) = bench.call("save", arguments.clone()).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "conflict", "{body:#}");
    assert_eq!(std::fs::read_to_string(bench.layout()).unwrap(), layout);
    // R1 alone, by its uuid.
    arguments.as_object_mut().unwrap().remove("group");
    arguments["items"] = json!(["daf52739-5183-444e-94d0-bd92b242547d"]);
    arguments["overwrite"] = json!(true);
    arguments["create_library"] = json!(false);
    let body = bench.ok("save", arguments).await;
    assert_eq!(body["replaced"], true);
    assert_eq!(body["library_created"], false);
    assert_eq!(body["footprints"], json!(["R1"]));
    assert_eq!(std::fs::read_to_string(schematic).unwrap(), "(kicad_sch)");
}

#[tokio::test]
async fn a_selection_a_block_cannot_hold_is_refused() {
    let bench = Bench::new();
    let text = "088438bf-24cc-4021-a12e-e1da3031f5ba";
    for (items, reason) in [
        (
            json!([text]),
            "the selection has no footprint to place the block by",
        ),
        (json!(["nothing"]), "no board item has the uuid nothing"),
        (
            json!(["d0b83de0-6908-4aae-8845-53e3a15ec6e2"]),
            "d0b83de0-6908-4aae-8845-53e3a15ec6e2 is a group inside the selection",
        ),
    ] {
        let arguments = json!({ "library": "Copperpour_Test", "name": "Filter", "items": items,
                                "create_library": true });
        let (is_error, body) = bench.call("save", arguments).await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["reasons"], json!([reason]), "{body:#}");
        assert!(!bench.layout().exists());
    }
    let save = |library: &str, name: &str, group: &str| json!({ "library": library, "name": name, "group": group, "create_library": true });
    bench
        .invalid(
            "save",
            save("../Copperpour_Test", "Filter", "Filter"),
            "library",
        )
        .await;
    bench
        .invalid(
            "save",
            save("Copperpour_Test", "Filter 1.2", "Filter"),
            "name",
        )
        .await;
    bench
        .invalid("save", save("Copperpour_Test", "Filter", "None"), "group")
        .await;
    for name in [" ", "a\nb"] {
        bench
            .invalid("save", save("Copperpour_Test", name, "Filter"), "name")
            .await;
    }
    let mut both = save("Copperpour_Test", "Filter", "Filter");
    both["items"] = json!([text]);
    bench.invalid("save", both, "items").await;
}

#[tokio::test]
async fn an_unusable_target_is_refused() {
    let bench = Bench::with_block().await;
    let block = "Copperpour_Test:Filter";
    for (arguments, field) in [
        (json!({ "block": block }), "x"),
        (json!({ "block": block, "x": 1 }), "y"),
        (json!({ "block": block, "x": 1e30, "y": 1 }), "x"),
        (json!({ "block": block, "x": 1, "y": -1e30 }), "y"),
        (json!({ "group": "Filter" }), "block"),
        (json!({ "group": "Filter", "block": "Filter" }), "block"),
        (
            json!({ "group": "Filter", "block": "Copperpour_None:Filter" }),
            "block",
        ),
        (
            json!({ "group": "Filter", "block": "Copperpour_Test:../Filter" }),
            "block",
        ),
        (
            json!({ "group": "Filter", "block": block, "rotation": 90 }),
            "rotation",
        ),
    ] {
        bench.invalid("apply", arguments, field).await;
    }
    let (_, body) = bench
        .call(
            "apply",
            json!({ "block": "Copperpour_Test:None", "x": 1, "y": 1 }),
        )
        .await;
    assert_eq!(body["error"]["kind"], "file_not_found", "{body:#}");
    // A row whose folder is gone, and one that is switched off.
    let folder = bench.dir.path().join("Copperpour_Test.kicad_blocks");
    let away = bench.dir.path().join("away");
    std::fs::rename(&folder, &away).unwrap();
    bench.invalid("apply", second(), "block").await;
    let mut save = json!({ "library": "Copperpour_Test", "name": "Filter", "group": "Filter",
                           "create_library": true });
    bench.invalid("save", save.clone(), "library").await;
    let table = bench.dir.path().join("design-block-lib-table");
    let row = std::fs::read_to_string(&table).unwrap();
    std::fs::write(&table, row.replace("(lib ", "(lib (disabled) ")).unwrap();
    bench.invalid("apply", second(), "block").await;
    bench.invalid("save", save.clone(), "library").await;
    assert!(!folder.exists(), "a refused library leaves no folder");
    save["create_library"] = json!(false);
    bench.invalid("save", save, "library").await;
    std::fs::write(&table, row).unwrap();
    std::fs::rename(&away, &folder).unwrap();
    // Two groups of one name, told apart by uuid.
    let mut arguments = second();
    arguments["group_name"] = json!("Filter");
    bench.apply(arguments).await;
    let target = json!({ "group": "Filter", "block": block });
    let (_, body) = bench.call("apply", target).await;
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body:#}");
    let first = "d0b83de0-6908-4aae-8845-53e3a15ec6e2";
    bench
        .ok("apply", json!({ "group": first, "block": block }))
        .await;
    // A board from before KiCad 10 has no place for the link.
    bench.edit(bench.board(), "(version 20260206)", "(version 20241229)");
    let (_, body) = bench.call("apply", second()).await;
    assert_eq!(body["error"]["kind"], "malformed_file", "{body:#}");
}

#[tokio::test]
async fn a_board_open_in_kicad_is_not_written() {
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_boards;
    let bench = Bench::with_block().await;
    let board = bench.board();
    let server = spawn_kicad_holding_boards(&[board.as_path()], |_| None);
    let (is_error, body) = bench.call_at(server.address(), "apply", second()).await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "conflict", "{body:#}");
}
