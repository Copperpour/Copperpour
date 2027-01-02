//! KiCad 11 net chain S-expression parsing for saved schematics and boards.
//!
//! Schematics store chains as top-level `(net_chain "<name>" ...)` blocks on
//! the project's first top-level sheet (format since 20260512). Boards store
//! them inside a top-level `(net_chains (net_chain ...) ...)` section (format
//! since 20260512). Both parsers preserve file order, deduplicate member nets while
//! keeping first-seen order, and return [`SexpError::InvalidValue`] for
//! malformed known clauses while skipping unknown clauses for forward
//! compatibility with KiCad's own readers.

use crate::board::{footprint_reference_str, footprints};
use crate::{SexpError, SexpNode};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// One terminal pin on a schematic net chain (`(from "U2" "6")` or `(to "U1" "6")`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchematicTerminal {
    pub reference: String,
    pub pin: String,
}

/// Optional display colour stored on a schematic net chain (`(color R G B A)`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetChainColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f64,
}

/// A `(net_chain ...)` entry parsed from a saved `.kicad_sch`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SchematicNetChain {
    pub name: String,
    pub from: Option<SchematicTerminal>,
    pub to: Option<SchematicTerminal>,
    pub net_class: Option<String>,
    pub color: Option<NetChainColor>,
    pub nets: Vec<String>,
}

/// A `(terminal_pad "<uuid>")` entry on a board net chain, optionally resolved
/// against placed footprints on the same board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardTerminalPad {
    pub uuid: String,
    pub reference: Option<String>,
    pub pad: Option<String>,
}

/// A `(net_chain ...)` entry parsed from a saved `.kicad_pcb`'s `(net_chains ...)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardNetChain {
    pub name: String,
    pub nets: Vec<String>,
    pub terminal_pads: Vec<BoardTerminalPad>,
}

/// Top-level `(version N)` scalar from a KiCad schematic or board tree.
pub fn document_format_version(tree: &SexpNode) -> Option<u64> {
    tree.find("version")
        .and_then(|node| node.get(1))
        .and_then(SexpNode::as_str)
        .and_then(|value| value.parse::<u64>().ok())
}

/// Parse all top-level `(net_chain ...)` blocks from a `.kicad_sch` tree.
pub fn parse_schematic_net_chains(tree: &SexpNode) -> Result<Vec<SchematicNetChain>, SexpError> {
    if tree.head() != Some("kicad_sch") {
        return Err(SexpError::InvalidValue(
            "expected a kicad_sch document".into(),
        ));
    }

    let mut chains = Vec::new();
    for node in tree.find_all("net_chain") {
        chains.push(parse_one_schematic_chain(node)?);
    }
    Ok(chains)
}

fn parse_one_schematic_chain(node: &SexpNode) -> Result<SchematicNetChain, SexpError> {
    let children = node
        .children()
        .ok_or_else(|| SexpError::InvalidValue("net_chain must be a list".into()))?;
    let name = children
        .get(1)
        .and_then(SexpNode::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SexpError::InvalidValue("net_chain is missing its name".into()))?
        .to_string();

    let mut from = None;
    let mut to = None;
    let mut net_class = None;
    let mut color = None;
    let mut nets = Vec::new();
    let mut seen_nets = HashSet::new();

    for clause in &children[2..] {
        let Some(items) = clause.children() else {
            return Err(SexpError::InvalidValue(format!(
                "malformed clause inside net_chain '{name}'"
            )));
        };
        let Some(SexpNode::Atom(tag)) = items.first() else {
            return Err(SexpError::InvalidValue(format!(
                "malformed clause inside net_chain '{name}'"
            )));
        };

        match tag.as_str() {
            "from" => from = Some(parse_schematic_terminal(items, &name, "from")?),
            "to" => to = Some(parse_schematic_terminal(items, &name, "to")?),
            "net_class" => {
                if items.len() != 2 {
                    return Err(SexpError::InvalidValue(format!(
                        "net_chain '{name}' net_class clause must have one argument"
                    )));
                }
                let value = items[1].as_str().ok_or_else(|| {
                    SexpError::InvalidValue(format!(
                        "net_chain '{name}' net_class must be a string or symbol"
                    ))
                })?;
                net_class = if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
            }
            "color" => color = Some(parse_color(items, &name)?),
            "nets" => {
                for entry in &items[1..] {
                    let net = entry.as_str().ok_or_else(|| {
                        SexpError::InvalidValue(format!(
                            "net_chain '{name}' nets entry must be a string or symbol"
                        ))
                    })?;
                    if seen_nets.insert(net.to_string()) {
                        nets.push(net.to_string());
                    }
                }
            }
            // Skip unknown subsections for forward compatibility, matching KiCad's
            // SCH_IO_KICAD_SEXPR_PARSER::parseSchNetChain.
            _ => {}
        }
    }

    Ok(SchematicNetChain {
        name,
        from,
        to,
        net_class,
        color,
        nets,
    })
}

fn parse_schematic_terminal(
    items: &[SexpNode],
    chain_name: &str,
    clause: &str,
) -> Result<SchematicTerminal, SexpError> {
    if items.len() != 3 {
        return Err(SexpError::InvalidValue(format!(
            "net_chain '{chain_name}' {clause} clause must have reference and pin"
        )));
    }
    let reference = items[1].as_str().ok_or_else(|| {
        SexpError::InvalidValue(format!(
            "net_chain '{chain_name}' {clause} reference must be a string or symbol"
        ))
    })?;
    let pin = items[2].as_str().ok_or_else(|| {
        SexpError::InvalidValue(format!(
            "net_chain '{chain_name}' {clause} pin must be a string or symbol"
        ))
    })?;
    Ok(SchematicTerminal {
        reference: reference.to_string(),
        pin: pin.to_string(),
    })
}

fn parse_color(items: &[SexpNode], chain_name: &str) -> Result<NetChainColor, SexpError> {
    if items.len() != 5 {
        return Err(SexpError::InvalidValue(format!(
            "net_chain '{chain_name}' color clause must have four components"
        )));
    }
    let parse_channel = |idx: usize, label: &str| -> Result<u8, SexpError> {
        items[idx]
            .as_str()
            .and_then(|s| s.parse::<u8>().ok())
            .ok_or_else(|| {
                SexpError::InvalidValue(format!(
                    "net_chain '{chain_name}' color {label} must be an integer in 0..=255"
                ))
            })
    };
    let r = parse_channel(1, "red")?;
    let g = parse_channel(2, "green")?;
    let b = parse_channel(3, "blue")?;
    let a = items[4]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
        .ok_or_else(|| {
            SexpError::InvalidValue(format!(
                "net_chain '{chain_name}' color alpha must be a finite number in 0..=1"
            ))
        })?;
    Ok(NetChainColor { r, g, b, a })
}

/// Parse all `(net_chain ...)` entries from `(net_chains ...)` sections in a `.kicad_pcb` tree.
pub fn parse_board_net_chains(tree: &SexpNode) -> Result<Vec<BoardNetChain>, SexpError> {
    if tree.head() != Some("kicad_pcb") {
        return Err(SexpError::InvalidValue(
            "expected a kicad_pcb document".into(),
        ));
    }

    let sections = tree.find_all("net_chains");
    if sections.is_empty() {
        return Ok(Vec::new());
    }

    let net_table = collect_top_level_net_table(tree);
    let pad_table = collect_pad_table(tree);

    let mut chains = Vec::new();
    for section in sections {
        let Some(entries) = section.children() else {
            return Err(SexpError::InvalidValue(
                "net_chains section must be a list".into(),
            ));
        };
        for entry in &entries[1..] {
            let Some(children) = entry.children() else {
                return Err(SexpError::InvalidValue(
                    "malformed entry inside net_chains".into(),
                ));
            };
            if entry.head() != Some("net_chain") {
                continue;
            }
            chains.push(parse_one_board_chain(children, &net_table, &pad_table)?);
        }
    }
    Ok(chains)
}

fn collect_top_level_net_table(tree: &SexpNode) -> HashMap<i64, String> {
    let mut table = HashMap::new();
    for node in tree.find_all("net") {
        let Some(children) = node.children() else {
            continue;
        };
        if let (Some(SexpNode::Atom(code)), Some(SexpNode::Str(name))) =
            (children.get(1), children.get(2))
            && let Ok(code) = code.parse::<i64>()
        {
            table.insert(code, name.clone());
        }
    }
    table
}

fn collect_pad_table(tree: &SexpNode) -> HashMap<&str, (Option<&str>, &str)> {
    let mut table = HashMap::new();
    for footprint in footprints(tree) {
        let reference = footprint_reference_str(footprint);
        for pad in footprint.find_all("pad") {
            let Some(pad_num) = pad.get(1).and_then(SexpNode::as_str) else {
                continue;
            };
            let Some(uuid) = pad.find_str("uuid") else {
                continue;
            };
            table.insert(uuid, (reference, pad_num));
        }
    }
    table
}

fn parse_one_board_chain(
    children: &[SexpNode],
    net_table: &HashMap<i64, String>,
    pad_table: &HashMap<&str, (Option<&str>, &str)>,
) -> Result<BoardNetChain, SexpError> {
    let mut name: Option<String> = None;
    let mut nets = Vec::new();
    let mut seen_nets = HashSet::new();
    let mut terminal_pads = Vec::new();

    for clause in &children[1..] {
        let Some(items) = clause.children() else {
            return Err(SexpError::InvalidValue(
                "malformed clause inside net_chain".into(),
            ));
        };
        match clause.head() {
            Some("name") => {
                if items.len() != 2 {
                    return Err(SexpError::InvalidValue(
                        "board net_chain name clause must have one argument".into(),
                    ));
                }
                let value = items[1].as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                    SexpError::InvalidValue(
                        "board net_chain name must be a non-empty string or symbol".into(),
                    )
                })?;
                name = Some(value.to_string());
            }
            Some("members") => {
                for member in &items[1..] {
                    let Some(member_items) = member.children() else {
                        return Err(SexpError::InvalidValue(
                            "malformed entry inside net_chain members".into(),
                        ));
                    };
                    let resolved = match member.head() {
                        Some("net") => resolve_member_net(member_items, net_table)?,
                        Some("member") => {
                            if member_items.len() != 2 {
                                return Err(SexpError::InvalidValue(
                                    "legacy net_chain member wrapper must hold one (net ...) node"
                                        .into(),
                                ));
                            }
                            let Some(inner) = member_items[1].children() else {
                                return Err(SexpError::InvalidValue(
                                    "legacy net_chain member wrapper must hold a (net ...) list"
                                        .into(),
                                ));
                            };
                            if member_items[1].head() != Some("net") {
                                return Err(SexpError::InvalidValue(
                                    "legacy net_chain member wrapper must hold a (net ...) node"
                                        .into(),
                                ));
                            }
                            resolve_member_net(inner, net_table)?
                        }
                        // Matches KiCad's skipCurrent() inside (members ...).
                        _ => continue,
                    };
                    if seen_nets.insert(resolved.clone()) {
                        nets.push(resolved);
                    }
                }
            }
            Some("terminal_pad") => {
                if items.len() != 2 {
                    return Err(SexpError::InvalidValue(
                        "board net_chain terminal_pad clause must have one UUID".into(),
                    ));
                }
                let uuid = items[1].as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                    SexpError::InvalidValue(
                        "board net_chain terminal_pad UUID must be a non-empty string".into(),
                    )
                })?;
                // KiCad stores at most two terminal pads per chain.
                if terminal_pads.len() < 2 {
                    let (reference, pad) = pad_table
                        .get(uuid)
                        .map(|(r, p)| (r.map(str::to_string), Some((*p).to_string())))
                        .unwrap_or((None, None));
                    terminal_pads.push(BoardTerminalPad {
                        uuid: uuid.to_string(),
                        reference,
                        pad,
                    });
                }
            }
            // Matches KiCad's default: skipCurrent() inside (net_chain ...).
            _ => {}
        }
    }

    let name =
        name.ok_or_else(|| SexpError::InvalidValue("net_chain is missing its name".into()))?;
    Ok(BoardNetChain {
        name,
        nets,
        terminal_pads,
    })
}

fn resolve_member_net(
    items: &[SexpNode],
    net_table: &HashMap<i64, String>,
) -> Result<String, SexpError> {
    if items.len() != 2 {
        return Err(SexpError::InvalidValue(
            "net_chain member net clause must have one argument".into(),
        ));
    }
    match &items[1] {
        SexpNode::Str(name) => Ok(name.clone()),
        SexpNode::Atom(atom) => {
            if let Ok(code) = atom.parse::<i64>() {
                net_table.get(&code).cloned().ok_or_else(|| {
                    SexpError::InvalidValue(format!("unresolved net_chain member net code {code}"))
                })
            } else {
                Ok(atom.clone())
            }
        }
        SexpNode::List(_) => Err(SexpError::InvalidValue(
            "net_chain member net must be a string or net code".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_sexp;

    const SCH_FIXTURE: &str =
        include_str!("../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_sch");
    const PCB_FIXTURE: &str =
        include_str!("../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_pcb");
    const U2_PAD6_UUID: &str = "c9bb5df4-3ab2-47a0-9b01-2d14add991d0";
    const U1_PAD6_UUID: &str = "5c2795a5-0060-4bb1-98ff-3da6cb6a114a";
    const U3_PAD6_UUID: &str = "b05d4508-223f-4944-80cd-6a2f9808c84d";

    #[test]
    fn parses_kicad11_schematic_fixture_matching_netlist_oracle() {
        let tree = parse_sexp(SCH_FIXTURE).unwrap();
        assert_eq!(document_format_version(&tree), Some(20260722));

        let chains = parse_schematic_net_chains(&tree).unwrap();
        // Oracle: kicad-cli 11.0.0-rc1 `sch export netlist --format kicadsexpr`.
        assert_eq!(
            chains,
            vec![
                SchematicNetChain {
                    name: "CHAIN_1".into(),
                    from: Some(SchematicTerminal {
                        reference: "U2".into(),
                        pin: "6".into(),
                    }),
                    to: Some(SchematicTerminal {
                        reference: "U1".into(),
                        pin: "6".into(),
                    }),
                    net_class: Some("CHAIN_NC_1".into()),
                    color: None,
                    nets: vec![
                        "Net-(R1-Pad1)".into(),
                        "Net-(R1-Pad2)".into(),
                        "Net-(R2-Pad2)".into(),
                    ],
                },
                SchematicNetChain {
                    name: "CHAIN_2".into(),
                    from: Some(SchematicTerminal {
                        reference: "U3".into(),
                        pin: "6".into(),
                    }),
                    to: Some(SchematicTerminal {
                        reference: "U4".into(),
                        pin: "6".into(),
                    }),
                    net_class: Some("CHAIN_NC_2".into()),
                    color: None,
                    nets: vec![
                        "Net-(R3-Pad1)".into(),
                        "Net-(R3-Pad2)".into(),
                        "Net-(R4-Pad2)".into(),
                    ],
                },
            ]
        );
    }

    #[test]
    fn parses_kicad11_board_fixture_matching_board_oracle() {
        let tree = parse_sexp(PCB_FIXTURE).unwrap();
        assert_eq!(document_format_version(&tree), Some(20261031));

        let chains = parse_board_net_chains(&tree).unwrap();
        assert_eq!(
            chains,
            vec![
                BoardNetChain {
                    name: "CHAIN_1".into(),
                    nets: vec![
                        "Net-(R1-Pad1)".into(),
                        "Net-(R1-Pad2)".into(),
                        "Net-(R2-Pad2)".into(),
                    ],
                    terminal_pads: vec![],
                },
                BoardNetChain {
                    name: "CHAIN_2".into(),
                    nets: vec![
                        "Net-(R3-Pad1)".into(),
                        "Net-(R3-Pad2)".into(),
                        "Net-(R4-Pad2)".into(),
                    ],
                    terminal_pads: vec![],
                },
            ]
        );
    }

    #[test]
    fn parses_schematic_color_dedups_nets_and_skips_unknown_clauses() {
        let modified = SCH_FIXTURE.replacen(
            "(net_class \"CHAIN_NC_1\")",
            "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 128 0 0.75)\n\t\t(future_tag \"x\")",
            1,
        );
        let modified = modified.replacen(
            "(nets \"Net-(R1-Pad1)\" \"Net-(R1-Pad2)\" \"Net-(R2-Pad2)\")",
            "(nets \"Net-(R1-Pad1)\" \"Net-(R1-Pad2)\" \"Net-(R1-Pad1)\" \"Net-(R2-Pad2)\")",
            1,
        );
        let tree = parse_sexp(&modified).unwrap();
        let chains = parse_schematic_net_chains(&tree).unwrap();
        assert_eq!(
            chains[0].color,
            Some(NetChainColor {
                r: 255,
                g: 128,
                b: 0,
                a: 0.75,
            })
        );
        assert_eq!(
            chains[0].nets,
            vec!["Net-(R1-Pad1)", "Net-(R1-Pad2)", "Net-(R2-Pad2)"]
        );
    }

    #[test]
    fn resolves_board_terminal_pads_caps_at_two_and_handles_unknown_uuid() {
        let modified = PCB_FIXTURE.replacen(
            "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t)",
            &format!(
                "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"{U2_PAD6_UUID}\")\n\t\t\t(terminal_pad \"{U1_PAD6_UUID}\")\n\t\t\t(terminal_pad \"{U3_PAD6_UUID}\")\n\t\t)"
            ),
            1,
        );
        let modified = modified.replacen(
            "\t\t\t\t(net \"Net-(R4-Pad2)\")\n\t\t\t)\n\t\t)",
            "\t\t\t\t(net \"Net-(R4-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"00000000-0000-0000-0000-000000000000\")\n\t\t)",
            1,
        );
        let tree = parse_sexp(&modified).unwrap();
        let chains = parse_board_net_chains(&tree).unwrap();
        assert_eq!(
            chains[0].terminal_pads,
            vec![
                BoardTerminalPad {
                    uuid: U2_PAD6_UUID.into(),
                    reference: Some("U2".into()),
                    pad: Some("6".into()),
                },
                BoardTerminalPad {
                    uuid: U1_PAD6_UUID.into(),
                    reference: Some("U1".into()),
                    pad: Some("6".into()),
                },
            ]
        );
        assert_eq!(
            chains[1].terminal_pads,
            vec![BoardTerminalPad {
                uuid: "00000000-0000-0000-0000-000000000000".into(),
                reference: None,
                pad: None,
            }]
        );
    }

    #[test]
    fn resolves_legacy_board_member_net_codes_and_refuses_unresolved_code() {
        let with_legacy = PCB_FIXTURE
            .replacen(
                "\t(net_chains",
                "\t(net 1 \"SIG_A\")\n\t(net 2 \"SIG_B\")\n\t(net_chains",
                1,
            )
            .replacen(
                "(net \"Net-(R1-Pad1)\")\n\t\t\t\t(net \"Net-(R1-Pad2)\")\n\t\t\t\t(net \"Net-(R2-Pad2)\")",
                "(member (net 1))\n\t\t\t\t(member (net 2))\n\t\t\t\t(member (net 1))",
                1,
            );
        let tree = parse_sexp(&with_legacy).unwrap();
        let chains = parse_board_net_chains(&tree).unwrap();
        assert_eq!(chains[0].nets, vec!["SIG_A", "SIG_B"]);

        let unresolved = PCB_FIXTURE.replacen(
            "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
            "\t\t\t(members\n\t\t\t\t(member (net 99))",
            1,
        );
        let err = parse_board_net_chains(&parse_sexp(&unresolved).unwrap()).unwrap_err();
        assert!(
            matches!(err, SexpError::InvalidValue(ref m) if m.contains("99")),
            "{err:?}"
        );
    }

    #[test]
    fn rejects_wrong_root_tag() {
        let pcb = parse_sexp(PCB_FIXTURE).unwrap();
        let sch = parse_sexp(SCH_FIXTURE).unwrap();
        assert!(matches!(
            parse_schematic_net_chains(&pcb),
            Err(SexpError::InvalidValue(m)) if m.contains("kicad_sch")
        ));
        assert!(matches!(
            parse_board_net_chains(&sch),
            Err(SexpError::InvalidValue(m)) if m.contains("kicad_pcb")
        ));
    }

    #[test]
    fn rejects_malformed_schematic_clauses() {
        let cases = [
            (
                "missing name",
                SCH_FIXTURE.replacen("(net_chain \"CHAIN_1\"", "(net_chain", 1),
            ),
            (
                "empty name",
                SCH_FIXTURE.replacen("(net_chain \"CHAIN_1\"", "(net_chain \"\"", 1),
            ),
            (
                "bare atom clause",
                SCH_FIXTURE.replacen("(net_class \"CHAIN_NC_1\")", "bare_atom", 1),
            ),
            (
                "malformed from",
                SCH_FIXTURE.replacen("(from \"U2\" \"6\")", "(from \"U2\")", 1),
            ),
            (
                "malformed to",
                SCH_FIXTURE.replacen("(to \"U1\" \"6\")", "(to \"U1\")", 1),
            ),
            (
                "malformed net_class",
                SCH_FIXTURE.replacen("(net_class \"CHAIN_NC_1\")", "(net_class \"A\" \"B\")", 1),
            ),
            (
                "color wrong arity",
                SCH_FIXTURE.replacen(
                    "(net_class \"CHAIN_NC_1\")",
                    "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 0 0)",
                    1,
                ),
            ),
            (
                "color channel out of range",
                SCH_FIXTURE.replacen(
                    "(net_class \"CHAIN_NC_1\")",
                    "(net_class \"CHAIN_NC_1\")\n\t\t(color 256 0 0 1.0)",
                    1,
                ),
            ),
            (
                "color alpha negative",
                SCH_FIXTURE.replacen(
                    "(net_class \"CHAIN_NC_1\")",
                    "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 0 0 -0.1)",
                    1,
                ),
            ),
            (
                "color alpha above 1",
                SCH_FIXTURE.replacen(
                    "(net_class \"CHAIN_NC_1\")",
                    "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 0 0 1.5)",
                    1,
                ),
            ),
            (
                "color alpha NaN",
                SCH_FIXTURE.replacen(
                    "(net_class \"CHAIN_NC_1\")",
                    "(net_class \"CHAIN_NC_1\")\n\t\t(color 255 0 0 NaN)",
                    1,
                ),
            ),
            (
                "nested list in nets",
                SCH_FIXTURE.replacen("(nets \"Net-(R1-Pad1)\"", "(nets (bad)", 1),
            ),
        ];

        for (label, source) in cases {
            let tree = parse_sexp(&source).unwrap();
            let err = parse_schematic_net_chains(&tree)
                .expect_err(&format!("expected failure for {label}"));
            assert!(
                matches!(err, SexpError::InvalidValue(_)),
                "{label}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_board_clauses() {
        let cases = [
            (
                "bare atom in net_chains",
                PCB_FIXTURE.replacen("\t(net_chains\n", "\t(net_chains\n\t\tbare_atom\n", 1),
            ),
            (
                "bare atom in net_chain",
                PCB_FIXTURE.replacen(
                    "(name \"CHAIN_1\")",
                    "(name \"CHAIN_1\")\n\t\t\tbare_atom",
                    1,
                ),
            ),
            (
                "missing name",
                PCB_FIXTURE.replacen("(name \"CHAIN_1\")", "", 1),
            ),
            (
                "empty name",
                PCB_FIXTURE.replacen("(name \"CHAIN_1\")", "(name \"\")", 1),
            ),
            (
                "name wrong arity",
                PCB_FIXTURE.replacen("(name \"CHAIN_1\")", "(name \"A\" \"B\")", 1),
            ),
            (
                "malformed members entry",
                PCB_FIXTURE.replacen(
                    "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                    "\t\t\t(members\n\t\t\t\tbare_atom",
                    1,
                ),
            ),
            (
                "malformed member wrapper",
                PCB_FIXTURE.replacen(
                    "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                    "\t\t\t(members\n\t\t\t\t(member (foo \"x\"))",
                    1,
                ),
            ),
            (
                "malformed member arity",
                PCB_FIXTURE.replacen(
                    "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                    "\t\t\t(members\n\t\t\t\t(member (net \"A\") (net \"B\"))",
                    1,
                ),
            ),
            (
                "malformed terminal_pad empty",
                PCB_FIXTURE.replacen(
                    "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t)",
                    "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"\")\n\t\t)",
                    1,
                ),
            ),
            (
                "malformed terminal_pad arity",
                PCB_FIXTURE.replacen(
                    "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t)",
                    "\t\t\t\t(net \"Net-(R2-Pad2)\")\n\t\t\t)\n\t\t\t(terminal_pad \"a\" \"b\")\n\t\t)",
                    1,
                ),
            ),
            (
                "extra arg on net",
                PCB_FIXTURE.replacen(
                    "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                    "\t\t\t(members\n\t\t\t\t(net 1 \"A\")",
                    1,
                ),
            ),
            (
                "nested list in net",
                PCB_FIXTURE.replacen(
                    "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                    "\t\t\t(members\n\t\t\t\t(net (bad))",
                    1,
                ),
            ),
        ];

        for (label, source) in cases {
            let tree = parse_sexp(&source).unwrap();
            let err =
                parse_board_net_chains(&tree).expect_err(&format!("expected failure for {label}"));
            assert!(
                matches!(err, SexpError::InvalidValue(_)),
                "{label}: {err:?}"
            );
        }
    }

    #[test]
    fn skips_unknown_board_clauses_in_net_chains_chain_and_members() {
        let modified = PCB_FIXTURE
            .replacen(
                "\t(net_chains\n",
                "\t(net_chains\n\t\t(future_section_tag \"x\")\n",
                1,
            )
            .replacen(
                "(name \"CHAIN_1\")",
                "(name \"CHAIN_1\")\n\t\t\t(future_chain_tag \"y\")",
                1,
            )
            .replacen(
                "\t\t\t(members\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                "\t\t\t(members\n\t\t\t\t(future_member_tag \"z\")\n\t\t\t\t(net \"Net-(R1-Pad1)\")",
                1,
            );
        let tree = parse_sexp(&modified).unwrap();
        let chains = parse_board_net_chains(&tree).unwrap();
        assert_eq!(
            chains,
            vec![
                BoardNetChain {
                    name: "CHAIN_1".into(),
                    nets: vec![
                        "Net-(R1-Pad1)".into(),
                        "Net-(R1-Pad2)".into(),
                        "Net-(R2-Pad2)".into(),
                    ],
                    terminal_pads: vec![],
                },
                BoardNetChain {
                    name: "CHAIN_2".into(),
                    nets: vec![
                        "Net-(R3-Pad1)".into(),
                        "Net-(R3-Pad2)".into(),
                        "Net-(R4-Pad2)".into(),
                    ],
                    terminal_pads: vec![],
                },
            ]
        );
    }

    #[test]
    fn chainless_kicad10_sheet_returns_empty_list() {
        let sub = include_str!(
            "../../copperpour-core/tests/fixtures/pin_net_names_sub_kicad10.kicad_sch"
        );
        let tree = parse_sexp(sub).unwrap();
        assert!(parse_schematic_net_chains(&tree).unwrap().is_empty());
    }
}
