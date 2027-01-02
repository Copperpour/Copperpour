//! Static registry mapping toolset names → ToolDef slices.
//!
//! Each toolset module exposes a `tools()` function returning its Vec<ToolDef>.
//! This registry wires them together by name.

use super::ToolsetMeta;
use crate::tools::ToolDef;
use copperpour_tool_api::router::{ToolCatalogue, ToolsetMeta as SharedMeta};
use copperpour_tool_api::tools::HostServices;
use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock};

/// Toolsets auto-loaded when the server starts.
///
/// Kept minimal so that baseline `tools/list` context stays small (20 tools
/// including meta-tools ≈ 2K tokens). The LLM expands its toolbelt on demand
/// via `load_toolset(...)`.
///
/// Starter choices:
/// - `project` — needed to open / create / save any project
/// - `config` — user preferences, design rules; call `load_user_config` at session start
pub static STARTER_KIT: &[&str] = &["project", "config"];

/// Supplies the shared router without changing the public metadata or tool types.
pub(crate) struct CoreCatalogue;

impl ToolCatalogue for CoreCatalogue {
    fn all_toolsets(&self) -> &[SharedMeta] {
        static METADATA: LazyLock<Vec<SharedMeta>> = LazyLock::new(|| {
            ALL_TOOLSETS
                .iter()
                .map(|meta| SharedMeta {
                    name: meta.name,
                    description: meta.description,
                    category: meta.category,
                })
                .collect()
        });
        &METADATA
    }

    fn starter_kit(&self) -> &[&'static str] {
        STARTER_KIT
    }

    fn tools_for(&self, name: &str) -> Option<Vec<ToolDef>> {
        tools_for(name)
    }

    fn services(&self) -> HostServices {
        HostServices {
            #[cfg(feature = "dblib")]
            databases: &crate::dblib::SqliteDbLibProvider,
            #[cfg(not(feature = "dblib"))]
            databases: &copperpour_tool_api::tools::dblib::NoopDbLibProvider,
            placement_catalog: |args, ctx| {
                Box::new(crate::sourcing::LcscCatalog::resolve(args, ctx))
            },
            #[cfg(feature = "issue-reporting")]
            reporting_hook: Some(crate::issue_reporting::reporting_hook),
            #[cfg(not(feature = "issue-reporting"))]
            reporting_hook: None,
        }
    }
}

pub static ALL_TOOLSETS: &[ToolsetMeta] = &[
    ToolsetMeta {
        name: "project",
        description: "Create, import from other EDA programs, open, save, rename, snapshot KiCAD projects, copy a design for an older KiCad, and launch the live schematic viewer",
        category: "project",
    },
    ToolsetMeta {
        name: "editor_navigation",
        description: "Check or launch the KiCad UI and open a board in the PCB editor; observe and semantically navigate exact KiCad editor, document, sheet, selection, and cross-probe context",
        category: "project",
    },
    ToolsetMeta {
        name: "sch_components",
        description: "Add, edit, move, rotate, mirror, and delete schematic symbols",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_wiring",
        description: "Wires, net labels, power symbols, junctions, no-connects, pin-to-pin connections",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_bus",
        description: "Buses, bus entries, and fanning a group of pins out onto a bus",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_analysis",
        description: "Net connectivity, pin queries, trace paths, orphan detection, layout summary, and wire and component connection checks",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_readability",
        description: "Check saved schematic sheets for overlaps, touching pins, long or indirect wire runs, and content outside the drawing frame or in the title block; compare layout scores, preview or apply wire-label exchanges, and preview or approve Reference and Value placements",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_batch",
        description: "Bulk add, edit, delete, and move schematic elements in one call; add, list, edit and delete free text items; add and list graphic shapes",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_tables",
        description: "Add, list and edit schematic tables, with symbol cross-references stored as KiCad stores them",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_export",
        description: "Export schematic to SVG/PDF/PNG/netlist, run ERC and set its checks' severities, and synchronize a live PCB",
        category: "schematic",
    },
    ToolsetMeta {
        name: "sch_hierarchy",
        description: "Sheet files and hierarchical sheets: create a schematic file and set its page size and title block, add/edit/move/delete/duplicate a sheet, hierarchy and page-numbering queries, stale symbol instance record repair, moving circuit objects between sheets, import/add/edit/delete sheet pins, net label renames and moves, pin/label sync validation",
        category: "schematic",
    },
    ToolsetMeta {
        name: "pcb_board",
        description: "Board outline, page, title block, layers and their names, stackup, mounting holes, SVG logo import",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_text",
        description: "Add, list and edit board text, footprint reference/value fields and custom fields, and place KiCad's board stackup table",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_rule_areas",
        description: "Create and manage KiCad rule areas (keep-out zones), and keep-outs round fastener holes",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_components",
        description: "Place, refresh, move, rotate, flip, align, duplicate and repair PCB footprints; inspect pads; inspect and edit a placed footprint's graphics",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_routing",
        description: "Traces, vias, pad nets, differential pairs, and copying a routing pattern",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_copper",
        description: "Copper edits on the board open in KiCad: create tracks, arcs and vias, add inner copper layers, batch-move existing vias, list the footprints, vias, tracks, arcs, zones, texts, text boxes and graphics in a region, move or turn board items and groups as one rigid block, and read or set native pad and via teardrops",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_zones",
        description: "Copper zones and pours: add, list, delete and refill them, and plan stitching for cut-off pour islands and along the board edge",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_rules",
        description: "Board design rules, custom rules, layer constraints, solder mask settings, predefined track and via sizes, netclasses and tuning profiles",
        category: "pcb",
    },
    ToolsetMeta {
        name: "autorouting",
        description: AUTOROUTING_DESCRIPTION,
        category: "pcb",
    },
    ToolsetMeta {
        name: "placement",
        description: "Placement quality and automation: score with named deductions, plan decoupling rows and BGA fanouts, first placement, force-directed refinement",
        category: "pcb",
    },
    ToolsetMeta {
        name: "pcb_export",
        description: "Drawing-sheet fit, Gerber, PDF, SVG, PNG, visual baselines, 3D model, BOM, netlist, pick-and-place, DXF/GenCAD/IPC-2581/ODB++",
        category: "pcb",
    },
    ToolsetMeta {
        name: "library",
        description: "Search, list, inspect and register symbol and footprint libraries, and search 3D models (symbols are authored in symbol_editing, footprints in footprint_editing)",
        category: "library",
    },
    ToolsetMeta {
        name: "symbol_editing",
        description: "Author library symbols: create, derive, copy, rename and delete them, and edit their properties, pins and graphics",
        category: "library",
    },
    ToolsetMeta {
        name: "footprint_editing",
        description: "Author library footprints: create, rename and delete them, and edit their pads, graphics, metadata, 3D models and rule areas",
        category: "library",
    },
    ToolsetMeta {
        name: "library_maintenance",
        description: "Maintain symbol and footprint libraries as a whole: upgrade a library's file format with kicad-cli, replacing files only when their content is kept, and remove symbol or footprint library table entries",
        category: "library",
    },
    ToolsetMeta {
        name: "model_3d",
        description: "Generate approximate STEP package bodies and pin rows, and inspect STEP model extents and footprint placement without external CAD tools",
        category: "library",
    },
    // A toolset whose tools are all compiled out isn't listed (#210).
    #[cfg(feature = "jlcpcb")]
    ToolsetMeta {
        name: "integration",
        description: "JLCPCB parts database, datasheet URLs",
        category: "integration",
    },
    ToolsetMeta {
        name: "verification",
        description: "DRC, its violations, exclusions and checks' severities, net lengths, reference planes, clearance checks (ERC is in sch_export; design rules are in pcb_rules)",
        category: "verification",
    },
    ToolsetMeta {
        name: "config",
        description: "User preferences, project rules, design rules, fab constraints — call load_user_config at session start",
        category: "config",
    },
    ToolsetMeta {
        name: "design_review",
        description: "AI-powered design audits: decoupling, connections, power rails, DFM, BOM health",
        category: "review",
    },
    ToolsetMeta {
        name: "templates",
        description: "Reference circuit library: USB-C, LDO, buck converter, STM32, I2C, LED — verified component values",
        category: "templates",
    },
    ToolsetMeta {
        name: "manufacturing",
        description: "Design-to-fab pipeline: export Gerber+BOM+positions package, validate for fab house, estimate cost, and inspect, compare, or render Gerber/Excellon files with KiCad 11",
        category: "manufacturing",
    },
];

/// What this build's `autorouting` toolset holds.
#[cfg(feature = "freerouting")]
const AUTOROUTING_DESCRIPTION: &str = "Specctra round trip for a live board: export a DSN, route it with a local Freerouting, plan and apply the SES; or import the tracks and vias of a board routed elsewhere";
#[cfg(not(feature = "freerouting"))]
const AUTOROUTING_DESCRIPTION: &str = "Specctra round trip for a live board: export a DSN, plan and apply a routed SES; or import the tracks and vias of a board routed elsewhere";

static TOOL_CATALOGUE: OnceLock<HashMap<&'static str, Vec<ToolDef>>> = OnceLock::new();

fn tool_catalogue() -> &'static HashMap<&'static str, Vec<ToolDef>> {
    TOOL_CATALOGUE.get_or_init(|| {
        ALL_TOOLSETS
            .iter()
            .map(|toolset| {
                let tools = build_tools_for(toolset.name)
                    .unwrap_or_else(|| panic!("no tool builder for '{}'", toolset.name));
                (toolset.name, tools)
            })
            .collect()
    })
}

/// Borrow all registered definitions in toolset registration order.
pub(super) fn toolsets_with_tools() -> impl Iterator<Item = (&'static str, &'static [ToolDef])> {
    let catalogue = tool_catalogue();
    ALL_TOOLSETS
        .iter()
        .map(move |toolset| (toolset.name, catalogue[toolset.name].as_slice()))
}

/// Return cached ToolDefs for a given toolset name, or None if unknown.
/// Clones share each definition's compiled input validator through `Arc`.
pub fn tools_for(name: &str) -> Option<Vec<ToolDef>> {
    tool_catalogue().get(name).cloned()
}

/// Number of tools a toolset registers; 0 for an unknown name.
pub fn tool_count(name: &str) -> usize {
    tool_catalogue().get(name).map_or(0, Vec::len)
}

fn build_tools_for(name: &str) -> Option<Vec<ToolDef>> {
    use crate::tools::*;
    match name {
        "project" => Some(project::tools()),
        "editor_navigation" => Some(editor_navigation::tools()),
        "sch_components" => Some(sch_components::tools()),
        "sch_wiring" => Some(sch_wiring::tools()),
        "sch_bus" => Some(sch_bus::tools()),
        "sch_analysis" => Some(sch_analysis::tools()),
        "sch_readability" => Some(sch_readability::tools()),
        "sch_batch" => Some(sch_batch::tools()),
        "sch_tables" => Some(sch_tables::tools()),
        "sch_export" => Some(sch_export::tools()),
        "sch_hierarchy" => Some(sch_hierarchy::tools()),
        "pcb_board" => Some(pcb_board::tools()),
        "pcb_text" => Some(pcb_text::tools()),
        "pcb_rule_areas" => Some(pcb_board_rule_area::tools()),
        "pcb_components" => Some(pcb_components::tools()),
        "pcb_routing" => Some(pcb_routing::tools()),
        "pcb_copper" => Some(pcb_copper::tools()),
        "pcb_zones" => Some(pcb_zones::tools()),
        "pcb_rules" => Some(pcb_rules::tools()),
        "autorouting" => Some(autorouting::tools()),
        "placement" => Some(placement::tools()),
        "pcb_export" => Some(pcb_export::tools()),
        "library" => Some(library::tools()),
        "symbol_editing" => Some(symbol_editing::tools()),
        "footprint_editing" => Some(footprint_editing::tools()),
        "library_maintenance" => Some(copperpour_tools_library::library_maintenance_tools()),
        "model_3d" => Some(model_3d::tools()),
        #[cfg(feature = "jlcpcb")]
        "integration" => Some(integration::tools()),
        "verification" => Some(verification::tools()),
        "config" => Some(config::tools()),
        "design_review" => Some(design_review::tools()),
        "templates" => Some(templates::tools()),
        "manufacturing" => Some(manufacturing::tools()),
        _ => None,
    }
}
