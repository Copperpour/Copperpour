//! Strict, provenance-bound Specctra SES import planning.
//!
//! This module performs no KiCad mutation. It fully validates the reverse
//! manifest, the Freerouting session, placement invariance, net/layer names,
//! via geometry, and every route primitive before returning an apply plan.

use crate::hex::sha256_hex;
use crate::specctra::{UNUSED_VIA, kicad_text, point_text};
use anyhow::{Context, Result, bail};
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
use copperpour_sexp::geometry::point_segment_distance;
use copperpour_sexp::{SexpNode, parse_sexp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const UM_PER_MM: f64 = 1_000.0;

/// Why the Specctra round trip refuses a project's custom rules, on export and
/// on import. Freerouting routes only to what the DSN carries, whichever
/// exporter wrote it.
pub const CUSTOM_RULES_NOT_CARRIED: &str = "custom DRC rules are not carried to the \
     router, so Copperpour cannot vouch for routes against them";

/// A refusal of what [`parse_import_plan`] was given, as opposed to a failure
/// to read the live board: the input at fault, and why. The tools find it by
/// type, never by its text (#1621).
#[derive(Debug)]
pub struct SesImportRefusal {
    pub input: SesImportInput,
    pub reason: String,
}

/// The input a [`SesImportRefusal`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SesImportInput {
    /// The reverse manifest is malformed, or is not one this import can use.
    Manifest,
    /// The session is malformed, or does not fit its manifest.
    Session,
    /// The manifest no longer matches the live board or its project.
    Board,
}

impl std::fmt::Display for SesImportRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for SesImportRefusal {}

/// `bail!` for a refusal of one input.
macro_rules! refuse {
    ($input:ident, $($message:tt)+) => {
        return Err(SesImportRefusal {
            input: SesImportInput::$input,
            reason: format!($($message)+),
        }
        .into())
    };
}

/// Makes a failure of a step that reads only `input` a refusal of it, unless
/// the failure already names its own input.
fn refusal_of(input: SesImportInput) -> impl FnOnce(anyhow::Error) -> anyhow::Error {
    move |error| {
        if error.is::<SesImportRefusal>() {
            return error;
        }
        SesImportRefusal {
            input,
            reason: format!("{error:#}"),
        }
        .into()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SesImportPlan {
    pub board_path: String,
    pub source_sha256: String,
    pub session_id: String,
    pub locked_track_count: usize,
    pub locked_via_count: usize,
    /// Copper zones per layer and net, as the manifest and the live board
    /// both record them. The import never touches a zone, so their fills
    /// predate the imported routing.
    pub zones: Vec<crate::specctra::ManifestZoneCount>,
    pub tracks: Vec<SesTrack>,
    /// Segments left out of `tracks` because the DSN writes both their ends as
    /// one point, so the export would refuse them once locked. Freerouting
    /// 2.6.0 writes such corners. No other point moves: what met at either end
    /// still overlaps, and meets at one point in the next DSN (#2115).
    pub dropped_tracks: Vec<SesTrack>,
    pub arcs: Vec<SesArc>,
    pub vias: Vec<SesVia>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SesTrack {
    pub net_name: String,
    pub layer: String,
    pub width_mm: f64,
    pub x1_mm: f64,
    pub y1_mm: f64,
    pub x2_mm: f64,
    pub y2_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SesArc {
    pub net_name: String,
    pub layer: String,
    pub width_mm: f64,
    pub start_x_mm: f64,
    pub start_y_mm: f64,
    pub mid_x_mm: f64,
    pub mid_y_mm: f64,
    pub end_x_mm: f64,
    pub end_y_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SesVia {
    pub net_name: String,
    pub padstack_name: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub drill_mm: f64,
    pub size_mm: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    board_path: String,
    source_sha256: String,
    coordinate_unit: String,
    resolution: u32,
    supported_profile: SupportedProfile,
    layers: Vec<ManifestLayer>,
    components: Vec<ManifestComponent>,
    nets: Vec<ManifestNet>,
    padstacks: Vec<ManifestPadstack>,
    /// Required with copper zones, from schema 3 (#430).
    #[serde(default)]
    zones: Vec<crate::specctra::ManifestZoneCount>,
    /// Required with rule areas, from schema 5 (#81).
    #[serde(default)]
    rule_areas: Vec<crate::specctra::ManifestRuleArea>,
    /// The project's custom rules the export accepted because routing cannot
    /// break them, and the rules file's hash; from schema 7.
    #[serde(default)]
    router_invariant_rules: Option<RecordedRules>,
    /// The project's other custom rules, which `route_specctra_dsn` hands to
    /// Freerouting, and the rules file's hash; from schema 10.
    #[serde(default)]
    custom_rules_for_router: Option<RecordedRules>,
    /// `kicad` when an adopted native DSN named a repeated pad number's pins;
    /// from schema 8 (#386).
    #[serde(default)]
    dsn_pin_names: crate::specctra::DsnPinNames,
    /// Nets the export left out of routing; a session may not route one.
    /// From schema 11 (#1654); absent, not empty, before it.
    #[serde(default)]
    unrouted_nets: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedRules {
    rules_sha256: String,
    rules: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SupportedProfile {
    copper_layers: u32,
    component_side: String,
    pad_shapes: Vec<String>,
    existing_routing: bool,
    #[serde(default)]
    locked_track_count: usize,
    #[serde(default)]
    locked_via_count: usize,
    copper_zones: bool,
    #[serde(default)]
    rule_areas: bool,
    custom_rules: bool,
    outline: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestLayer {
    kicad_name: String,
    dsn_name: String,
    index: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestComponent {
    reference: String,
    kiid: String,
    image_name: String,
    x_um: i64,
    y_um: i64,
    rotation_degrees: f64,
    side: String,
    pads: Vec<ManifestPin>,
    /// Pads on no copper layer, recorded but not routed; from schema 4 (#458).
    #[serde(default)]
    non_copper_pads: Vec<ManifestNonCopperPad>,
    /// Non-plated holes, exported as image keep-outs; from schema 6.
    #[serde(default)]
    holes: Vec<ManifestHole>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestNonCopperPad {
    pad_number: String,
    pad_uuid: String,
    layers: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestHole {
    pad_number: String,
    pad_uuid: String,
    x_nm: i64,
    y_nm: i64,
    drill_um: i64,
    /// A slot's length; absent for a round hole. From schema 9.
    #[serde(default)]
    drill_length_um: Option<i64>,
    /// A slot's direction in degrees from 0 up to 180. From schema 9.
    #[serde(default)]
    drill_direction_degrees: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestPin {
    pad_number: String,
    /// Required from schema 2, absent in schema 1 (#338).
    #[serde(default)]
    pad_uuid: Option<String>,
    dsn_pin: String,
    net: Option<String>,
    padstack_name: String,
    /// A through-hole pad's drill, from schema 9; routing does not use it.
    #[serde(default, rename = "drill_um")]
    _drill_um: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestNet {
    name: String,
    pins: Vec<String>,
    class_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestPadstack {
    name: String,
    purpose: String,
    shape: String,
    layers: Vec<String>,
    size_x_um: i64,
    size_y_um: i64,
    #[serde(default, rename = "corner_radius_um")]
    _corner_radius_um: Option<serde::de::IgnoredAny>,
    /// The copper's offset from the pad, from schema 9; routing does not use it.
    #[serde(default, rename = "offset_x_nm")]
    _offset_x_nm: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "offset_y_nm")]
    _offset_y_nm: Option<serde::de::IgnoredAny>,
    drill_um: Option<i64>,
    /// A via's diameter and drill to the nanometre, from schema 13 (#1935).
    #[serde(default)]
    size_nm: Option<i64>,
    #[serde(default)]
    drill_nm: Option<i64>,
}

impl ManifestPadstack {
    /// The via's diameter in millimetres, to the nanometre when the manifest has it.
    fn via_size_mm(&self) -> f64 {
        self.size_nm
            .map_or(self.size_x_um as f64 / UM_PER_MM, nm_to_mm)
    }

    /// The via's drill in millimetres, likewise; none for an unused via.
    fn via_drill_mm(&self) -> Option<f64> {
        self.drill_nm
            .map(nm_to_mm)
            .or_else(|| self.drill_um.map(|um| um as f64 / UM_PER_MM))
    }
}

pub fn parse_import_plan(
    board_path: &Path,
    board_source: &str,
    manifest_source: &str,
    ses_source: &str,
) -> Result<SesImportPlan> {
    let manifest: Manifest = serde_json::from_str(manifest_source)
        .context("parse Specctra reverse manifest")
        .map_err(refusal_of(SesImportInput::Manifest))?;
    validate_manifest(board_path, board_source, &manifest)?;
    let expected_base = board_path
        .file_stem()
        .and_then(|value| value.to_str())
        .context("board path has no UTF-8 file stem")?;
    plan_session(expected_base, manifest, ses_source).map_err(refusal_of(SesImportInput::Session))
}

/// The plan `ses_source` gives, read against its validated manifest: every
/// failure is a refusal of the session unless it names the manifest.
fn plan_session(
    expected_base: &str,
    manifest: Manifest,
    ses_source: &str,
) -> Result<SesImportPlan> {
    let root = parse_sexp(ses_source).context("parse Specctra SES")?;
    require_head(&root, "session")?;
    require_direct_shape(&root, 1, &["base_design", "placement", "was_is", "routes"])?;
    let session_id = atom(&root, 1, "session id")?.to_string();

    let base_design = one_child(&root, "base_design")?;
    require_direct_shape(base_design, 1, &[])?;
    let actual_base = atom(base_design, 1, "base_design name")?;
    // Freerouting's native MCP stores the uploaded DSN under its generated job
    // id and writes that id as both the session name and base_design. The exact
    // target board remains bound by the manifest path and snapshot hash below;
    // accept only that self-consistent transport alias, never an unrelated
    // design name.
    if actual_base != expected_base && actual_base != session_id {
        bail!(
            "SES base_design '{actual_base}' matches neither board '{expected_base}' nor session '{session_id}'"
        );
    }

    let was_is = one_child(&root, "was_is")?;
    require_direct_shape(was_is, 0, &[])?;
    validate_placement(one_child(&root, "placement")?, &manifest)?;

    let routes = one_child(&root, "routes")?;
    require_direct_shape(
        routes,
        0,
        &["resolution", "parser", "library_out", "network_out"],
    )?;
    let route_resolution = parse_resolution(one_child(routes, "resolution")?)?;
    if let Some(parser) = optional_child(routes, "parser")? {
        validate_parser(parser)?;
    }
    validate_library(
        one_child(routes, "library_out")?,
        route_resolution,
        &manifest,
    )?;
    let (tracks, dropped_tracks, arcs, vias) = parse_network(
        one_child(routes, "network_out")?,
        route_resolution,
        &manifest,
    )?;
    if tracks.is_empty() && arcs.is_empty() && vias.is_empty() {
        bail!("SES contains no route primitives");
    }
    validate_routes_against_rule_areas(&tracks, &arcs, &vias, &manifest.rule_areas)?;

    Ok(SesImportPlan {
        board_path: manifest.board_path,
        source_sha256: manifest.source_sha256,
        session_id,
        locked_track_count: manifest.supported_profile.locked_track_count,
        locked_via_count: manifest.supported_profile.locked_via_count,
        zones: manifest.zones,
        tracks,
        dropped_tracks,
        arcs,
        vias,
    })
}

fn validate_manifest(board_path: &Path, board_source: &str, manifest: &Manifest) -> Result<()> {
    // Schema 1 predates pad UUIDs; it never had a repeated pad number, so its
    // pins are still checked, by number (#338).
    if !(1..=crate::specctra::MANIFEST_SCHEMA_VERSION).contains(&manifest.schema_version) {
        refuse!(
            Manifest,
            "unsupported Specctra manifest schema {}",
            manifest.schema_version
        );
    }
    if manifest.dsn_pin_names == crate::specctra::DsnPinNames::Kicad && manifest.schema_version < 8
    {
        refuse!(
            Manifest,
            "manifest records KiCad's DSN pin names under schema {}, before 8",
            manifest.schema_version
        );
    }
    if manifest.coordinate_unit != "um" || manifest.resolution != 10 {
        refuse!(
            Manifest,
            "unsupported manifest coordinate system: {} resolution {}",
            manifest.coordinate_unit,
            manifest.resolution
        );
    }
    if manifest.supported_profile.custom_rules {
        refuse!(
            Manifest,
            "{CUSTOM_RULES_NOT_CARRIED}: the manifest records custom rules"
        );
    }
    // Rules the export accepted hold only for the file it read: the
    // project's rules file must still have its hash.
    let rules_path = board_path.with_extension("kicad_dru");
    let rules_changed = |recorded: &RecordedRules| {
        std::fs::read(&rules_path)
            .map(|bytes| sha256_hex(&bytes))
            .ok()
            .as_deref()
            != Some(recorded.rules_sha256.as_str())
    };
    if let Some(recorded) = &manifest.router_invariant_rules {
        if manifest.schema_version < 7 {
            refuse!(
                Manifest,
                "manifest records custom rules under schema {}, before 7",
                manifest.schema_version
            );
        }
        if rules_changed(recorded) {
            refuse!(
                Board,
                "{CUSTOM_RULES_NOT_CARRIED}: the custom rules file {} changed or is gone since \
                 the export, which accepted only rules [{}]",
                rules_path.display(),
                recorded.rules.join(", ")
            );
        }
    }
    if let Some(recorded) = &manifest.custom_rules_for_router {
        if manifest.schema_version < 10 {
            refuse!(
                Manifest,
                "manifest records custom rules for the router under schema {}, before 10",
                manifest.schema_version
            );
        }
        if rules_changed(recorded) {
            refuse!(
                Board,
                "the custom rules file {} changed or is gone since the export, which bound its \
                 rules [{}] for the router",
                rules_path.display(),
                recorded.rules.join(", ")
            );
        }
    }
    if copperpour_sexp::layers::CopperStack::new(manifest.supported_profile.copper_layers).is_err()
        || !matches!(
            manifest.supported_profile.component_side.as_str(),
            "front" | "back" | "both"
        )
        || manifest.supported_profile.outline.is_empty()
        || manifest.supported_profile.pad_shapes.is_empty()
    {
        refuse!(
            Manifest,
            "manifest does not describe the supported first routing profile"
        );
    }
    let (locked_track_count, locked_via_count) = locked_routing_counts(board_source)?;
    let has_locked_routing = locked_track_count > 0 || locked_via_count > 0;
    if manifest.supported_profile.existing_routing != has_locked_routing
        || manifest.supported_profile.locked_track_count != locked_track_count
        || manifest.supported_profile.locked_via_count != locked_via_count
    {
        refuse!(
            Board,
            "manifest locked-routing inventory does not match the live board snapshot"
        );
    }
    // Schemas 1 and 2 had no zones; from 3 the inventory is the live board's.
    if manifest.supported_profile.copper_zones == manifest.zones.is_empty()
        || (manifest.schema_version < 3 && !manifest.zones.is_empty())
    {
        refuse!(
            Manifest,
            "manifest copper-zone flag does not match its zone inventory"
        );
    }
    // The export reads the zones and rule areas the same way, and the board
    // parsed above, so what these readers refuse the board has gained since.
    if crate::specctra::board_zone_inventory(board_source)
        .map_err(refusal_of(SesImportInput::Board))?
        != manifest.zones
    {
        refuse!(
            Board,
            "manifest copper-zone inventory does not match the live board snapshot"
        );
    }
    // Schemas 1 to 4 had no rule areas; from 5 the inventory is the live board's.
    if manifest.supported_profile.rule_areas == manifest.rule_areas.is_empty()
        || (manifest.schema_version < 5 && !manifest.rule_areas.is_empty())
    {
        refuse!(
            Manifest,
            "manifest rule-area flag does not match its rule-area inventory"
        );
    }
    if crate::specctra::board_rule_area_inventory(board_source)
        .map_err(refusal_of(SesImportInput::Board))?
        != manifest.rule_areas
    {
        refuse!(
            Board,
            "manifest rule-area inventory does not match the live board snapshot"
        );
    }
    let requested = canonical_existing(board_path)?;
    let recorded = canonical_existing(Path::new(&manifest.board_path))
        .map_err(refusal_of(SesImportInput::Board))?;
    if requested != recorded {
        refuse!(
            Board,
            "manifest board '{}' does not match requested board '{}'",
            recorded.display(),
            requested.display()
        );
    }
    let actual_hash = sha256_hex(board_source.as_bytes());
    if actual_hash != manifest.source_sha256 {
        refuse!(
            Board,
            "live board revision does not match routing manifest (expected {}, got {})",
            manifest.source_sha256,
            actual_hash
        );
    }
    validate_manifest_relations(manifest).map_err(refusal_of(SesImportInput::Manifest))?;
    // The board is now the revision the export read, so where its pads and the
    // manifest differ, the manifest is at fault.
    validate_pins_against_board(board_source, manifest)
}

/// Each manifest pin is one pad of the live board: the same UUID (from
/// schema 2), number and net, under the DSN name the export gives it. A
/// stale, missing, ambiguous or edited mapping is refused here, before any
/// routing is planned (#338).
///
/// Names KiCad's native DSN gave a repeated pad number's pins follow its
/// in-memory pad order, which the board file does not record; adoption
/// matched them to the pads by position (#386). Each such pin is then checked
/// by its pad's UUID, number and net, and each number's pins by their names
/// together: the same `<number>`, `<number>@1`, … the board gives that
/// number. Routing never uses a pin's name.
fn validate_pins_against_board(board_source: &str, manifest: &Manifest) -> Result<()> {
    let board = crate::specctra::board_pin_identities(board_source)
        .context("read the live board's pads")?;
    let with_uuids = manifest.schema_version >= 2;
    let kicad_names = manifest.dsn_pin_names == crate::specctra::DsnPinNames::Kicad;
    let key = |pin: &crate::specctra::PinIdentity| {
        (
            (!kicad_names).then(|| pin.dsn_pin.clone()),
            pin.pad_number.clone(),
            with_uuids.then(|| pin.pad_uuid.clone()),
            pin.net.clone(),
        )
    };
    if board.len() != manifest.components.len() {
        refuse!(
            Manifest,
            "routing manifest pins do not match the live board's footprints"
        );
    }
    for component in &manifest.components {
        let Some(live) = board.get(&component.kiid) else {
            refuse!(
                Manifest,
                "routing manifest component {} is not on the live board",
                component.reference
            );
        };
        // The side is an import-owned check: the SES placement is compared
        // with the manifest, and the manifest with the board, in every mode.
        if component.side != live.side {
            refuse!(
                Manifest,
                "routing manifest places {} on the {} side, the live board on the {} side",
                component.reference,
                component.side,
                live.side
            );
        }
        let mut expected = live.pins.iter().map(key).collect::<Vec<_>>();
        let mut recorded = component
            .pads
            .iter()
            .map(|pin| {
                (
                    (!kicad_names).then(|| pin.dsn_pin.clone()),
                    pin.pad_number.clone(),
                    pin.pad_uuid.clone(),
                    pin.net.clone(),
                )
            })
            .collect::<Vec<_>>();
        expected.sort();
        recorded.sort();
        let names_match = !kicad_names
            || numbered_names(live.pins.iter().map(|pin| (&pin.pad_number, &pin.dsn_pin)))
                == numbered_names(
                    component
                        .pads
                        .iter()
                        .map(|pin| (&pin.pad_number, &pin.dsn_pin)),
                );
        if expected != recorded || !names_match {
            refuse!(
                Manifest,
                "routing manifest pins of {} do not match its pads on the live board",
                component.reference
            );
        }
        // Pads on no copper layer are not routed, but the board they were
        // exported from must still have them, unchanged (#458).
        let mut recorded = component
            .non_copper_pads
            .iter()
            .map(|pad| crate::specctra::NonCopperPadIdentity {
                pad_number: pad.pad_number.clone(),
                pad_uuid: pad.pad_uuid.clone(),
                layers: pad.layers.clone(),
            })
            .collect::<Vec<_>>();
        recorded.sort();
        if live.non_copper_pads != recorded {
            refuse!(
                Manifest,
                "routing manifest pads on no copper layer of {} do not match the live board",
                component.reference
            );
        }
        // Non-plated holes were keep-outs to the router: the board must
        // still have each one, where and as large as it was exported.
        let mut recorded = component
            .holes
            .iter()
            .map(|hole| crate::specctra::HoleIdentity {
                pad_number: hole.pad_number.clone(),
                pad_uuid: hole.pad_uuid.clone(),
                x_nm: hole.x_nm,
                y_nm: hole.y_nm,
                drill_um: hole.drill_um,
                drill_length_um: hole.drill_length_um,
                drill_direction_mdeg: hole
                    .drill_direction_degrees
                    .map(|degrees| (degrees * 1_000.0).round() as i64),
            })
            .collect::<Vec<_>>();
        recorded.sort();
        if live.holes != recorded {
            refuse!(
                Manifest,
                "routing manifest non-plated holes of {} do not match the live board",
                component.reference
            );
        }
    }
    Ok(())
}

/// `(pad number, DSN pin)` pairs, sorted: which names each number's pins have.
fn numbered_names<'a>(
    pins: impl Iterator<Item = (&'a String, &'a String)>,
) -> Vec<(&'a String, &'a String)> {
    let mut names = pins.collect::<Vec<_>>();
    names.sort();
    names
}

fn locked_routing_counts(board_source: &str) -> Result<(usize, usize)> {
    let tree =
        parse_sexp(board_source).context("parse KiCad board for locked-routing inventory")?;
    // The export refuses each of these, so the board has changed since.
    if !tree.find_all("arc").is_empty() {
        refuse!(Board, "live board contains an unsupported routed arc");
    }
    let tracks = tree.find_all("segment");
    if tracks
        .iter()
        .any(|track| track.find_str("locked") != Some("yes"))
    {
        refuse!(
            Board,
            "live board contains an existing track segment that is not locked"
        );
    }
    let vias = tree.find_all("via");
    if vias.iter().any(|via| via.find_str("locked") != Some("yes")) {
        refuse!(
            Board,
            "live board contains an existing via that is not locked"
        );
    }
    Ok((tracks.len(), vias.len()))
}

fn validate_manifest_relations(manifest: &Manifest) -> Result<()> {
    let mut layer_names = BTreeSet::new();
    let mut layer_indices = BTreeSet::new();
    for layer in &manifest.layers {
        if layer.kicad_name.is_empty()
            || layer.dsn_name.is_empty()
            || !layer_names.insert(layer.dsn_name.as_str())
            || !layer_indices.insert(layer.index)
        {
            bail!("manifest contains an invalid or duplicate layer mapping");
        }
    }
    // One mapping per copper layer, indexed top to bottom as the export
    // writes them; a SES path on any other layer is refused when it is read.
    let mut by_index = manifest.layers.iter().collect::<Vec<_>>();
    by_index.sort_by_key(|layer| layer.index);
    let stack = crate::specctra::stack_layer_names(manifest.supported_profile.copper_layers);
    if by_index.len() != stack.len()
        || by_index
            .iter()
            .zip(&stack)
            .enumerate()
            .any(|(index, (layer, name))| layer.index != index || &layer.kicad_name != name)
    {
        bail!(
            "manifest layer mappings do not match its {} copper layers",
            manifest.supported_profile.copper_layers
        );
    }

    let net_names = manifest
        .nets
        .iter()
        .map(|net| net.name.as_str())
        .collect::<BTreeSet<_>>();
    if net_names.len() != manifest.nets.len() || net_names.contains("") {
        bail!("manifest contains an empty or duplicate net name");
    }
    // Before schema 11 every net was routed, and the list is absent. From
    // 11, each unrouted net is one of the manifest's, named once, and at least
    // one net is left to route, as the export requires (#1654). The list is
    // exactly the nets in an unrouted class: one that leaves a net of such a
    // class out would let the session route it.
    let listed = manifest.unrouted_nets.as_deref().unwrap_or_default();
    let unrouted = listed.iter().map(String::as_str).collect::<BTreeSet<_>>();
    let in_unrouted_classes = manifest
        .nets
        .iter()
        .filter(|net| crate::specctra::names_unrouted_class(&net.class_name))
        .map(|net| net.name.as_str())
        .collect::<BTreeSet<_>>();
    if (manifest.schema_version < 11 && manifest.unrouted_nets.is_some())
        || unrouted.len() != listed.len()
        || !unrouted.is_subset(&net_names)
        || (!unrouted.is_empty() && unrouted.len() == net_names.len())
        || unrouted != in_unrouted_classes
    {
        bail!("manifest unrouted-net list is invalid");
    }
    let padstack_names = manifest
        .padstacks
        .iter()
        .map(|padstack| padstack.name.as_str())
        .collect::<BTreeSet<_>>();
    if padstack_names.len() != manifest.padstacks.len() || padstack_names.contains("") {
        bail!("manifest contains an empty or duplicate padstack name");
    }
    if manifest.schema_version < 12
        && let Some(via) = manifest.padstacks.iter().find(|p| p.purpose == UNUSED_VIA)
    {
        bail!(
            "manifest records unused via '{}' under schema {}, before 12",
            via.name,
            manifest.schema_version
        );
    }
    let with_uuids = manifest.schema_version >= 2;
    let mut references = BTreeSet::new();
    let mut dsn_pins = BTreeSet::new();
    let mut pad_uuids = BTreeSet::new();
    for component in &manifest.components {
        if component.reference.is_empty()
            || component.kiid.is_empty()
            || component.image_name.is_empty()
            || !matches!(component.side.as_str(), "front" | "back")
            || !references.insert(component.reference.as_str())
        {
            bail!("manifest contains invalid component placement metadata");
        }
        for pin in &component.pads {
            let plain = format!("{}-{}", component.reference, pin.pad_number);
            // From schema 2 a repeated number is `<number>@<k>` (#338).
            let named = pin.dsn_pin == plain
                || (with_uuids
                    && pin
                        .dsn_pin
                        .strip_prefix(&plain)
                        .and_then(|suffix| suffix.strip_prefix('@'))
                        .is_some_and(|k| {
                            !k.is_empty()
                                && !k.starts_with('0')
                                && k.bytes().all(|b| b.is_ascii_digit())
                        }));
            let uuid_ok = match &pin.pad_uuid {
                Some(uuid) => with_uuids && !uuid.is_empty() && pad_uuids.insert(uuid.as_str()),
                None => !with_uuids,
            };
            if pin.pad_number.is_empty()
                || !named
                || !uuid_ok
                || !dsn_pins.insert(pin.dsn_pin.as_str())
                || !padstack_names.contains(pin.padstack_name.as_str())
                || pin
                    .net
                    .as_deref()
                    .is_some_and(|net| !net_names.contains(net))
            {
                bail!(
                    "manifest contains invalid pin mapping for {}",
                    component.reference
                );
            }
        }
        // A pad on no copper layer has a UUID of its own and only technical
        // layers; schemas before 4 never recorded one (#458).
        for pad in &component.non_copper_pads {
            if manifest.schema_version < 4
                || pad.pad_uuid.is_empty()
                || !pad_uuids.insert(pad.pad_uuid.as_str())
                || pad.layers.is_empty()
                || pad.layers.iter().any(|layer| layer.ends_with(".Cu"))
            {
                bail!(
                    "manifest contains an invalid pad on no copper layer for {}",
                    component.reference
                );
            }
        }
        // A non-plated hole has a UUID of its own and a drill; schemas
        // before 6 never recorded one.
        for hole in &component.holes {
            if manifest.schema_version < 6
                || hole.pad_uuid.is_empty()
                || !pad_uuids.insert(hole.pad_uuid.as_str())
                || hole.drill_um <= 0
            {
                bail!(
                    "manifest contains an invalid non-plated hole for {}",
                    component.reference
                );
            }
        }
    }
    // A padstack's copper offset, a through-hole pad's drill and a hole's slot are
    // schema 9's keys; earlier schemas never recorded them.
    if manifest.schema_version < 9 {
        if manifest
            .padstacks
            .iter()
            .any(|padstack| padstack._offset_x_nm.is_some() || padstack._offset_y_nm.is_some())
        {
            bail!(
                "manifest records padstack offsets under schema {}, before 9",
                manifest.schema_version
            );
        }
        if manifest
            .components
            .iter()
            .any(|component| component.pads.iter().any(|pin| pin._drill_um.is_some()))
        {
            bail!(
                "manifest records pad drills under schema {}, before 9",
                manifest.schema_version
            );
        }
        if manifest.components.iter().any(|component| {
            component.holes.iter().any(|hole| {
                hole.drill_length_um.is_some() || hole.drill_direction_degrees.is_some()
            })
        }) {
            bail!(
                "manifest records slots under schema {}, before 9",
                manifest.schema_version
            );
        }
    }
    // The profile's side is the components' sides, as the export derives it.
    let front = manifest.components.iter().any(|c| c.side == "front");
    let back = manifest.components.iter().any(|c| c.side == "back");
    let derived = match (front, back) {
        (true, true) => "both",
        (false, true) => "back",
        _ => "front",
    };
    if manifest.supported_profile.component_side != derived {
        bail!(
            "manifest profile side '{}' does not match its components ({derived})",
            manifest.supported_profile.component_side
        );
    }
    for net in &manifest.nets {
        if net.class_name.is_empty() || net.pins.is_empty() {
            bail!("manifest net '{}' is incomplete", net.name);
        }
    }
    // A via's size to the nanometre is schema 13's (#1935). It is what the import places.
    for padstack in &manifest.padstacks {
        let name = &padstack.name;
        if manifest.schema_version < 13
            && (padstack.size_nm.is_some() || padstack.drill_nm.is_some())
        {
            bail!(
                "manifest records size_nm or drill_nm of padstack '{name}' under schema {}, \
                 before 13",
                manifest.schema_version
            );
        }
        if let Some(size_nm) = padstack.size_nm.filter(|size_nm| *size_nm <= 0) {
            bail!("manifest padstack '{name}' has an invalid size_nm {size_nm}");
        }
        let size_nm = padstack
            .size_nm
            .unwrap_or(padstack.size_x_um.saturating_mul(1_000));
        if let Some(drill_nm) = padstack
            .drill_nm
            .filter(|drill_nm| !(1..size_nm).contains(drill_nm))
        {
            bail!("manifest padstack '{name}' has an invalid drill_nm {drill_nm}");
        }
    }
    Ok(())
}

fn validate_placement(node: &SexpNode, manifest: &Manifest) -> Result<()> {
    require_direct_shape(node, 0, &["resolution", "component"])?;
    let resolution = parse_resolution(one_child(node, "resolution")?)?;
    let expected = manifest
        .components
        .iter()
        .map(|component| (component.reference.as_str(), component))
        .collect::<BTreeMap<_, _>>();
    let mut observed = BTreeSet::new();
    for component_node in node.find_all("component") {
        require_direct_shape(component_node, 1, &["place"])?;
        let image_name = atom(component_node, 1, "placement component image")?;
        for place in component_node.find_all("place") {
            require_direct_shape(place, 5, &[])?;
            let reference = atom(place, 1, "place reference")?;
            let component = expected.get(reference).with_context(|| {
                format!("SES placement contains unknown component '{reference}'")
            })?;
            if image_name != component.image_name {
                bail!(
                    "SES image for '{reference}' changed from '{}' to '{image_name}'",
                    component.image_name
                );
            }
            if !observed.insert(reference.to_string()) {
                bail!("SES placement repeats component '{reference}'");
            }
            let x_um = scaled_i64(number(place, 2, "place x")?, resolution, "place x")?;
            let y_um = scaled_i64(number(place, 3, "place y")?, resolution, "place y")?;
            let side = atom(place, 4, "place side")?;
            let rotation = number(place, 5, "place rotation")?;
            if x_um != component.x_um
                || y_um != component.y_um
                || side != component.side
                || !same_angle(rotation, component.rotation_degrees)
            {
                bail!("SES changes placement of component '{reference}'");
            }
        }
    }
    if observed.len() != expected.len() {
        let missing = expected
            .keys()
            .filter(|reference| !observed.contains(**reference))
            .copied()
            .collect::<Vec<_>>();
        bail!("SES placement omits component(s): {}", missing.join(", "));
    }
    Ok(())
}

/// Freerouting before 2.6.0 rounds a session's placement angles to three decimals: half of
/// the last one, and float noise.
const ANGLE_TOLERANCE_DEGREES: f64 = 0.000_500_001;

/// Whether two placement angles name the same direction. KiCad writes a
/// footprint's angle in (-180, 180] and Freerouting returns it in [0, 360):
/// KiCad's -90 comes back as 270.
fn same_angle(a: f64, b: f64) -> bool {
    crate::specctra::same_direction(a, b, ANGLE_TOLERANCE_DEGREES)
}

fn validate_parser(node: &SexpNode) -> Result<()> {
    require_direct_shape(
        node,
        0,
        &[
            "string_quote",
            "space_in_quoted_tokens",
            "host_cad",
            "host_version",
        ],
    )?;
    for child in node.children().unwrap_or(&[]).iter().skip(1) {
        require_direct_shape(child, 1, &[])?;
    }
    Ok(())
}

fn validate_library(node: &SexpNode, resolution: f64, manifest: &Manifest) -> Result<()> {
    require_direct_shape(node, 0, &["padstack"])?;
    let vias = manifest
        .padstacks
        .iter()
        .filter(|padstack| matches!(padstack.purpose.as_str(), "via" | UNUSED_VIA))
        .map(|padstack| (padstack.name.as_str(), padstack))
        .collect::<BTreeMap<_, _>>();
    let mut observed = BTreeSet::new();
    for padstack in node.find_all("padstack") {
        require_direct_shape(padstack, 1, &["shape", "attach"])?;
        let name = atom(padstack, 1, "library_out padstack name")?;
        let expected = vias
            .get(name)
            .with_context(|| format!("SES library contains unknown via padstack '{name}'"))?;
        if expected.shape != "circle"
            || expected.size_x_um != expected.size_y_um
            || (expected.purpose == "via" && expected.drill_um.is_none())
        {
            refuse!(
                Manifest,
                "manifest via padstack '{name}' is not a supported round through via"
            );
        }
        if !observed.insert(name.to_string()) {
            bail!("SES library repeats padstack '{name}'");
        }
        let mut shape_layers = BTreeSet::new();
        for shape in padstack.find_all("shape") {
            require_direct_shape(shape, 0, &["circle"])?;
            let circle = one_child(shape, "circle")?;
            require_direct_shape(circle, 4, &[])?;
            let layer = atom(circle, 1, "via circle layer")?;
            if !expected.layers.iter().any(|candidate| candidate == layer) {
                bail!("SES via padstack '{name}' has unexpected layer '{layer}'");
            }
            if !shape_layers.insert(layer) {
                bail!("SES via padstack '{name}' repeats layer '{layer}'");
            }
            let diameter = number(circle, 2, "via diameter")?;
            let diameter_matches = match expected.size_nm {
                Some(size_nm) => is_session_diameter(diameter, size_nm, resolution),
                None => scaled_i64(diameter, resolution, "via diameter")? == expected.size_x_um,
            };
            let x_offset = scaled_i64(
                number(circle, 3, "via x offset")?,
                resolution,
                "via x offset",
            )?;
            let y_offset = scaled_i64(
                number(circle, 4, "via y offset")?,
                resolution,
                "via y offset",
            )?;
            if !diameter_matches || x_offset != 0 || y_offset != 0 {
                bail!("SES via padstack '{name}' geometry differs from the manifest");
            }
        }
        if shape_layers.len() != expected.layers.len() {
            bail!("SES via padstack '{name}' does not cover every expected copper layer");
        }
        if let Some(attach) = optional_child(padstack, "attach")? {
            require_direct_shape(attach, 1, &[])?;
            if atom(attach, 1, "attach value")? != "off" {
                bail!("SES via padstack '{name}' has unsupported attach mode");
            }
        }
    }
    Ok(())
}

/// Whether a session's via diameter, in steps of its resolution, is the one Freerouting
/// writes for a via of `size_nm`. It rounds the *radius* the DSN has to a whole step, half
/// a step up, so a 0.8005 mm via comes back as 8006 tenths of a micrometre. KiCad 11's DSN
/// has the exact size, and the Rust writer's and KiCad 10's have six figures of it.
fn is_session_diameter(steps: f64, size_nm: i64, resolution: f64) -> bool {
    // Float noise, which must not decide a tie.
    const NOISE_STEPS: f64 = 1e-6;
    let size_um = nm_to_mm(size_nm) * UM_PER_MM;
    [size_um, kicad_text(size_um)].into_iter().any(|printed| {
        let radius = (printed * resolution / 2.0 + NOISE_STEPS).round();
        steps == 2.0 * radius
    })
}

/// Tracks, dropped tracks, arcs and vias.
type SesNetwork = (Vec<SesTrack>, Vec<SesTrack>, Vec<SesArc>, Vec<SesVia>);

fn parse_network(node: &SexpNode, resolution: f64, manifest: &Manifest) -> Result<SesNetwork> {
    require_direct_shape(node, 0, &["net"])?;
    let nets = manifest
        .nets
        .iter()
        .map(|net| net.name.as_str())
        .collect::<BTreeSet<_>>();
    let layers = manifest
        .layers
        .iter()
        .map(|layer| (layer.dsn_name.as_str(), layer.kicad_name.as_str()))
        .collect::<BTreeMap<_, _>>();
    let vias_by_name = manifest
        .padstacks
        .iter()
        .filter(|padstack| matches!(padstack.purpose.as_str(), "via" | UNUSED_VIA))
        .map(|padstack| (padstack.name.as_str(), padstack))
        .collect::<BTreeMap<_, _>>();
    let mut tracks = Vec::new();
    let mut dropped_tracks = Vec::new();
    let mut arcs = Vec::new();
    let mut vias = Vec::new();
    let mut seen_tracks = BTreeSet::new();
    let mut seen_arcs = BTreeSet::new();
    let mut seen_vias = BTreeSet::new();

    for net_node in node.find_all("net") {
        require_direct_shape(net_node, 1, &["wire", "via"])?;
        let net_name = atom(net_node, 1, "network_out net name")?;
        if !nets.contains(net_name) {
            bail!("SES route refers to unknown net '{net_name}'");
        }
        // A net the export left out of routing gets no copper from the router
        // (#1654); an entry for it without wires or vias adds nothing.
        if manifest
            .unrouted_nets
            .iter()
            .flatten()
            .any(|net| net == net_name)
            && !(net_node.find_all("wire").is_empty() && net_node.find_all("via").is_empty())
        {
            bail!("SES routes net '{net_name}', which the export left out of routing");
        }
        for wire in net_node.find_all("wire") {
            if let Some(outline) = wire.find("polygon") {
                require_board_zone(wire, outline, net_name, &layers, &manifest.zones)?;
                continue;
            }
            require_direct_shape(wire, 0, &["path", "qarc", "type"])?;
            require_protect_type(wire, "wire", net_name)?;
            let path = optional_child(wire, "path")?;
            let qarc = optional_child(wire, "qarc")?;
            match (path, qarc) {
                (Some(path), None) => {
                    let data = atom_values(path)?;
                    if data.len() < 6 || (data.len() - 2) % 2 != 0 {
                        bail!(
                            "SES path for net '{net_name}' does not contain complete point pairs"
                        );
                    }
                    let layer = layers
                        .get(data[0])
                        .with_context(|| format!("SES path uses unknown layer '{}'", data[0]))?;
                    let width_um = scaled_positive(
                        number_text(data[1], "path width")?,
                        resolution,
                        "path width",
                    )?;
                    let width_mm = width_um / UM_PER_MM;
                    let points = data[2..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| {
                            let x_um =
                                scaled(number_text(pair[0], "path x")?, resolution, "path x")?;
                            let y_um =
                                scaled(number_text(pair[1], "path y")?, resolution, "path y")?;
                            Ok((x_um / UM_PER_MM, -y_um / UM_PER_MM))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    for pair in points.windows(2) {
                        let (x1_mm, y1_mm) = pair[0];
                        let (x2_mm, y2_mm) = pair[1];
                        let track = SesTrack {
                            net_name: net_name.to_string(),
                            layer: (*layer).to_string(),
                            width_mm,
                            x1_mm,
                            y1_mm,
                            x2_mm,
                            y2_mm,
                        };
                        if dsn_point(x1_mm, y1_mm) == dsn_point(x2_mm, y2_mm) {
                            dropped_tracks.push(track);
                            continue;
                        }
                        let mut endpoints = [
                            (ordered_f64(x1_mm), ordered_f64(y1_mm)),
                            (ordered_f64(x2_mm), ordered_f64(y2_mm)),
                        ];
                        endpoints.sort();
                        let key = (
                            net_name.to_string(),
                            (*layer).to_string(),
                            ordered_f64(width_mm),
                            endpoints,
                        );
                        if !seen_tracks.insert(key) {
                            bail!("SES repeats a route segment on net '{net_name}'");
                        }
                        tracks.push(track);
                    }
                }
                (None, Some(qarc)) => {
                    let data = atom_values(qarc)?;
                    if data.len() != 8 {
                        bail!(
                            "SES qarc for net '{net_name}' must contain layer, width, start, end, and center"
                        );
                    }
                    let layer = layers
                        .get(data[0])
                        .with_context(|| format!("SES qarc uses unknown layer '{}'", data[0]))?;
                    let width_mm = scaled_positive(
                        number_text(data[1], "qarc width")?,
                        resolution,
                        "qarc width",
                    )? / UM_PER_MM;
                    let point = |x: &str, y: &str, label: &str| -> Result<(f64, f64)> {
                        Ok((
                            scaled(number_text(x, &format!("{label} x"))?, resolution, label)?
                                / UM_PER_MM,
                            -scaled(number_text(y, &format!("{label} y"))?, resolution, label)?
                                / UM_PER_MM,
                        ))
                    };
                    let start = point(data[2], data[3], "qarc start")?;
                    let end = point(data[4], data[5], "qarc end")?;
                    let center = point(data[6], data[7], "qarc center")?;
                    let start_vector = (start.0 - center.0, start.1 - center.1);
                    let end_vector = (end.0 - center.0, end.1 - center.1);
                    let start_radius = start_vector.0.hypot(start_vector.1);
                    let end_radius = end_vector.0.hypot(end_vector.1);
                    let scale = start_radius.max(end_radius).max(1.0);
                    if start_radius <= f64::EPSILON
                        || (start_radius - end_radius).abs() > 1e-6 * scale
                        || (start_vector.0 * end_vector.0 + start_vector.1 * end_vector.1).abs()
                            > 1e-6 * start_radius * end_radius
                    {
                        bail!("SES qarc for net '{net_name}' is not a finite quarter-circle");
                    }
                    let bisector = (start_vector.0 + end_vector.0, start_vector.1 + end_vector.1);
                    let bisector_length = bisector.0.hypot(bisector.1);
                    if bisector_length <= f64::EPSILON {
                        bail!("SES qarc for net '{net_name}' has no unique midpoint");
                    }
                    let mid = (
                        center.0 + start_radius * bisector.0 / bisector_length,
                        center.1 + start_radius * bisector.1 / bisector_length,
                    );
                    let key = (
                        net_name.to_string(),
                        (*layer).to_string(),
                        ordered_f64(width_mm),
                        (ordered_f64(start.0), ordered_f64(start.1)),
                        (ordered_f64(end.0), ordered_f64(end.1)),
                        (ordered_f64(center.0), ordered_f64(center.1)),
                    );
                    if !seen_arcs.insert(key) {
                        bail!("SES repeats an arc on net '{net_name}'");
                    }
                    arcs.push(SesArc {
                        net_name: net_name.to_string(),
                        layer: (*layer).to_string(),
                        width_mm,
                        start_x_mm: start.0,
                        start_y_mm: start.1,
                        mid_x_mm: mid.0,
                        mid_y_mm: mid.1,
                        end_x_mm: end.0,
                        end_y_mm: end.1,
                    });
                }
                _ => bail!("SES wire for net '{net_name}' must contain exactly one path or qarc"),
            }
        }
        for via_node in net_node.find_all("via") {
            require_direct_shape(via_node, 3, &["net", "type"])?;
            let padstack_name = atom(via_node, 1, "via padstack")?;
            let padstack = vias_by_name
                .get(padstack_name)
                .with_context(|| format!("SES via uses unknown padstack '{padstack_name}'"))?;
            if padstack.purpose == UNUSED_VIA {
                bail!(
                    "SES via on net '{net_name}' uses padstack '{padstack_name}', which no net's class uses"
                );
            }
            // KiCad's SES writer repeats `(net ...)` on a via; Freerouting's
            // native MCP output omits it because the via is already nested in
            // `network_out/net`. Inherit only that validated enclosing net.
            // When the redundant child is present, it must agree.
            if let Some(nested_net) = optional_child(via_node, "net")? {
                require_direct_shape(nested_net, 1, &[])?;
                if atom(nested_net, 1, "via net")? != net_name {
                    bail!("SES via net does not match enclosing net '{net_name}'");
                }
            }
            require_protect_type(via_node, "via", net_name)?;
            let x_um = scaled(number(via_node, 2, "via x")?, resolution, "via x")?;
            let y_um = scaled(number(via_node, 3, "via y")?, resolution, "via y")?;
            let x_mm = x_um / UM_PER_MM;
            let y_mm = -y_um / UM_PER_MM;
            let key = (net_name.to_string(), ordered_f64(x_mm), ordered_f64(y_mm));
            if !seen_vias.insert(key) {
                bail!("SES repeats a via on net '{net_name}'");
            }
            vias.push(SesVia {
                net_name: net_name.to_string(),
                padstack_name: padstack_name.to_string(),
                x_mm,
                y_mm,
                drill_mm: padstack
                    .via_drill_mm()
                    .context("manifest via has no drill")
                    .map_err(refusal_of(SesImportInput::Manifest))?,
                size_mm: padstack.via_size_mm(),
            });
        }
    }
    Ok((tracks, dropped_tracks, arcs, vias))
}

/// The point the DSN export writes for a track end once KiCad has stored it in
/// nanometres.
fn dsn_point(x_mm: f64, y_mm: f64) -> (f64, f64) {
    point_text((mm_to_nm(x_mm), mm_to_nm(y_mm)))
}

pub(crate) fn parse_resolution(node: &SexpNode) -> Result<f64> {
    require_direct_shape(node, 2, &[])?;
    if atom(node, 1, "resolution unit")? != "um" {
        bail!("only SES resolution unit 'um' is supported");
    }
    let resolution = number(node, 2, "resolution")?;
    if !resolution.is_finite() || resolution <= 0.0 || resolution.fract() != 0.0 {
        bail!("SES resolution must be a positive integer");
    }
    Ok(resolution)
}

fn require_head(node: &SexpNode, expected: &str) -> Result<()> {
    if node.head() != Some(expected) {
        bail!("expected ({expected} ...), got {:?}", node.head());
    }
    Ok(())
}

/// Freerouting writes `(type protect)` on a wire or via it holds fixed, such
/// as an exit stub it has not yet released or a BGA escape; KiCad's SES
/// import keeps either as ordinary copper, and so does this one.
fn require_protect_type(node: &SexpNode, item: &str, net_name: &str) -> Result<()> {
    if let Some(kind) = optional_child(node, "type")? {
        require_direct_shape(kind, 1, &[])?;
        let kind = atom(kind, 1, &format!("{item} type"))?;
        if kind != "protect" {
            bail!("SES {item} for net '{net_name}' has unsupported type '{kind}'");
        }
    }
    Ok(())
}

/// KiCad 11 gives the router a copper zone as a wire with a polygon, and Freerouting
/// repeats it in the session. It is no new copper, so it must be a zone the board has.
fn require_board_zone(
    wire: &SexpNode,
    outline: &SexpNode,
    net_name: &str,
    layers: &BTreeMap<&str, &str>,
    zones: &[crate::specctra::ManifestZoneCount],
) -> Result<()> {
    require_direct_shape(wire, 0, &["polygon", "window"])?;
    let dsn_layer = atom(outline, 1, "zone layer")?;
    let layer = layers
        .get(dsn_layer)
        .with_context(|| format!("SES zone uses unknown layer '{dsn_layer}'"))?;
    if !zones
        .iter()
        .any(|zone| zone.net == net_name && zone.layer == *layer)
    {
        bail!(
            "SES has a copper area on net '{net_name}' on layer '{layer}', where the board has no zone"
        );
    }
    Ok(())
}

fn require_direct_shape(node: &SexpNode, atom_count: usize, allowed_lists: &[&str]) -> Result<()> {
    let children = node.children().context("expected SES list")?;
    let mut seen_list = false;
    for (index, child) in children.iter().skip(1).enumerate() {
        match child {
            SexpNode::Atom(_) | SexpNode::Str(_) if !seen_list && index < atom_count => {}
            SexpNode::List(_) => {
                seen_list = true;
                let tag = child.head().context("SES contains an empty list")?;
                if !allowed_lists.contains(&tag) {
                    bail!(
                        "unsupported SES field '{tag}' inside '{}'",
                        node.head().unwrap_or("<root>")
                    );
                }
            }
            _ => bail!(
                "unexpected SES value inside '{}'",
                node.head().unwrap_or("<root>")
            ),
        }
    }
    let actual_atoms = children
        .iter()
        .skip(1)
        .take_while(|child| child.as_str().is_some())
        .count();
    if actual_atoms != atom_count {
        bail!(
            "SES '{}' expects {atom_count} direct value(s), got {actual_atoms}",
            node.head().unwrap_or("<root>")
        );
    }
    Ok(())
}

fn one_child<'a>(node: &'a SexpNode, tag: &str) -> Result<&'a SexpNode> {
    let children = node.find_all(tag);
    if children.len() != 1 {
        bail!(
            "SES '{}' must contain exactly one '{tag}', got {}",
            node.head().unwrap_or("<root>"),
            children.len()
        );
    }
    Ok(children[0])
}

fn optional_child<'a>(node: &'a SexpNode, tag: &str) -> Result<Option<&'a SexpNode>> {
    let children = node.find_all(tag);
    if children.len() > 1 {
        bail!("SES '{}' repeats '{tag}'", node.head().unwrap_or("<root>"));
    }
    Ok(children.first().copied())
}

fn atom<'a>(node: &'a SexpNode, index: usize, label: &str) -> Result<&'a str> {
    node.get(index)
        .and_then(SexpNode::as_str)
        .with_context(|| format!("SES {label} is missing"))
}

fn number(node: &SexpNode, index: usize, label: &str) -> Result<f64> {
    number_text(atom(node, index, label)?, label)
}

fn number_text(value: &str, label: &str) -> Result<f64> {
    let number = value
        .parse::<f64>()
        .with_context(|| format!("SES {label} is not a number"))?;
    if !number.is_finite() {
        bail!("SES {label} is not finite");
    }
    Ok(number)
}

fn atom_values(node: &SexpNode) -> Result<Vec<&str>> {
    let children = node.children().context("expected SES list")?;
    children
        .iter()
        .skip(1)
        .map(|child| child.as_str().context("unexpected nested SES route field"))
        .collect()
}

fn scaled(value: f64, resolution: f64, label: &str) -> Result<f64> {
    let scaled = value / resolution;
    if !scaled.is_finite() || scaled.abs() > 1_000_000_000.0 {
        bail!("SES {label} is outside the supported coordinate range");
    }
    Ok(scaled)
}

fn scaled_positive(value: f64, resolution: f64, label: &str) -> Result<f64> {
    let value = scaled(value, resolution, label)?;
    if value <= 0.0 {
        bail!("SES {label} must be positive");
    }
    Ok(value)
}

fn scaled_i64(value: f64, resolution: f64, label: &str) -> Result<i64> {
    let value = scaled(value, resolution, label)?;
    if value.fract().abs() > 1e-9 {
        bail!("SES {label} does not resolve to a whole micrometre");
    }
    Ok(value as i64)
}

fn ordered_f64(value: f64) -> u64 {
    let bits = value.to_bits();
    if bits >> 63 == 0 {
        bits | (1 << 63)
    } else {
        !bits
    }
}

fn canonical_existing(path: &Path) -> Result<std::path::PathBuf> {
    std::fs::canonicalize(path).with_context(|| format!("canonicalize {}", path.display()))
}

const KEEPOUT_CLEARANCE_TOLERANCE_MM: f64 = 1e-7;

fn validate_routes_against_rule_areas(
    tracks: &[SesTrack],
    arcs: &[SesArc],
    vias: &[SesVia],
    rule_areas: &[crate::specctra::ManifestRuleArea],
) -> Result<()> {
    if rule_areas.is_empty() {
        return Ok(());
    }
    let areas = rule_areas
        .iter()
        .map(|area| {
            let poly = area
                .outline_um
                .iter()
                .map(|point| {
                    (
                        point.x_um as f64 / UM_PER_MM,
                        -(point.y_um as f64) / UM_PER_MM,
                    )
                })
                .collect::<Vec<_>>();
            (area, poly)
        })
        .collect::<Vec<_>>();

    for track in tracks {
        let radius = track.width_mm / 2.0;
        let p1 = (track.x1_mm, track.y1_mm);
        let p2 = (track.x2_mm, track.y2_mm);
        for (area, poly) in &areas {
            if area.kind.keeps_out_tracks()
                && area.layers.iter().any(|layer| layer == &track.layer)
                && segment_overlaps_keepout(p1, p2, radius, poly)
            {
                bail!(
                    "SES track on net '{}' ({}) violates a rule-area keep-out",
                    track.net_name,
                    track.layer
                );
            }
        }
    }

    for arc in arcs {
        let radius = arc.width_mm / 2.0;
        for (area, poly) in &areas {
            if area.kind.keeps_out_tracks()
                && area.layers.iter().any(|layer| layer == &arc.layer)
                && arc_overlaps_keepout(arc, radius, poly)
            {
                bail!(
                    "SES arc on net '{}' ({}) violates a rule-area keep-out",
                    arc.net_name,
                    arc.layer
                );
            }
        }
    }

    for via in vias {
        let radius = via.size_mm / 2.0;
        let center = (via.x_mm, via.y_mm);
        for (area, poly) in &areas {
            if area.kind.keeps_out_vias() && disk_overlaps_keepout(center, radius, poly) {
                bail!(
                    "SES via on net '{}' at ({:.3}, {:.3}) mm violates a rule-area keep-out",
                    via.net_name,
                    via.x_mm,
                    via.y_mm
                );
            }
        }
    }

    Ok(())
}

fn polygon_edges(poly: &[(f64, f64)]) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
    poly.iter().enumerate().map(|(index, &start)| {
        let end = poly[(index + 1) % poly.len()];
        (start, end)
    })
}

pub(crate) fn point_in_or_on_polygon(p: (f64, f64), poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    for (a, b) in polygon_edges(poly) {
        if point_segment_distance(p, a, b) <= 1e-9 {
            return true;
        }
        if (a.1 > p.1) != (b.1 > p.1) {
            let x_intersect = a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
            if p.0 < x_intersect {
                inside = !inside;
            }
        }
    }
    inside
}

fn disk_overlaps_keepout(center: (f64, f64), radius: f64, poly: &[(f64, f64)]) -> bool {
    if point_in_or_on_polygon(center, poly) {
        return true;
    }
    let threshold = radius - KEEPOUT_CLEARANCE_TOLERANCE_MM;
    polygon_edges(poly).any(|(a, b)| point_segment_distance(center, a, b) < threshold)
}

fn segment_overlaps_keepout(
    p1: (f64, f64),
    p2: (f64, f64),
    radius: f64,
    poly: &[(f64, f64)],
) -> bool {
    if point_in_or_on_polygon(p1, poly) || point_in_or_on_polygon(p2, poly) {
        return true;
    }
    let threshold = radius - KEEPOUT_CLEARANCE_TOLERANCE_MM;
    polygon_edges(poly).any(|(a, b)| segment_segment_distance(p1, p2, a, b) < threshold)
}

fn arc_overlaps_keepout(arc: &SesArc, copper_radius: f64, poly: &[(f64, f64)]) -> bool {
    let start = (arc.start_x_mm, arc.start_y_mm);
    let mid = (arc.mid_x_mm, arc.mid_y_mm);
    let end = (arc.end_x_mm, arc.end_y_mm);
    if point_in_or_on_polygon(start, poly)
        || point_in_or_on_polygon(mid, poly)
        || point_in_or_on_polygon(end, poly)
    {
        return true;
    }
    let threshold = copper_radius - KEEPOUT_CLEARANCE_TOLERANCE_MM;
    let Some((center, arc_radius)) = qarc_center_and_radius(start, mid, end) else {
        return polygon_edges(poly).any(|(a, b)| {
            segment_segment_distance(start, mid, a, b) < threshold
                || segment_segment_distance(mid, end, a, b) < threshold
        });
    };
    polygon_edges(poly)
        .any(|edge| arc_edge_distance(start, mid, end, center, arc_radius, edge) < threshold)
}

fn qarc_center_and_radius(
    a: (f64, f64),
    b: (f64, f64),
    c: (f64, f64),
) -> Option<((f64, f64), f64)> {
    let bx = b.0 - a.0;
    let by = b.1 - a.1;
    let cx = c.0 - a.0;
    let cy = c.1 - a.1;
    let denom = 2.0 * (bx * cy - by * cx);
    if denom.abs() <= 1e-18 {
        return None;
    }
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ox = (cy * b2 - by * c2) / denom;
    let oy = (bx * c2 - cx * b2) / denom;
    let radius = ox.hypot(oy);
    radius.is_finite().then_some(((a.0 + ox, a.1 + oy), radius))
}

fn arc_edge_distance(
    start: (f64, f64),
    mid: (f64, f64),
    end: (f64, f64),
    center: (f64, f64),
    radius: f64,
    edge: ((f64, f64), (f64, f64)),
) -> f64 {
    let cross = |u: (f64, f64), v: (f64, f64)| u.0 * v.1 - u.1 * v.0;
    let unit = |v: (f64, f64)| -> Option<(f64, f64)> {
        let len = v.0.hypot(v.1);
        (len > 1e-12).then(|| (v.0 / len, v.1 / len))
    };
    let (Some(u_start), Some(u_mid), Some(u_end)) = (
        unit((start.0 - center.0, start.1 - center.1)),
        unit((mid.0 - center.0, mid.1 - center.1)),
        unit((end.0 - center.0, end.1 - center.1)),
    ) else {
        return f64::MAX;
    };
    let sweep = cross(u_start, u_mid).signum();
    let dir_on_arc = |v: (f64, f64)| -> bool {
        let Some(u) = unit(v) else { return false };
        sweep * cross(u_start, u) >= -1e-11 && sweep * cross(u, u_end) >= -1e-11
    };

    let c_rel = (edge.0.0 - center.0, edge.0.1 - center.1);
    let d_rel = (edge.1.0 - center.0, edge.1.1 - center.1);
    let v = (d_rel.0 - c_rel.0, d_rel.1 - c_rel.1);
    let a = v.0 * v.0 + v.1 * v.1;
    if a > 0.0 {
        let b = 2.0 * (c_rel.0 * v.0 + c_rel.1 * v.1);
        let c = c_rel.0 * c_rel.0 + c_rel.1 * c_rel.1 - radius * radius;
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let sqrt_disc = disc.sqrt();
            for t in [(-b - sqrt_disc) / (2.0 * a), (-b + sqrt_disc) / (2.0 * a)] {
                if (-1e-11..=1.0 + 1e-11).contains(&t) {
                    let t = t.clamp(0.0, 1.0);
                    let p = (c_rel.0 + t * v.0, c_rel.1 + t * v.1);
                    if dir_on_arc(p) {
                        return 0.0;
                    }
                }
            }
        }
    }

    let mut min_dist = point_segment_distance(start, edge.0, edge.1)
        .min(point_segment_distance(end, edge.0, edge.1));
    if a > 0.0 {
        let t_perp = (-(c_rel.0 * v.0 + c_rel.1 * v.1) / a).clamp(0.0, 1.0);
        let p_perp = (c_rel.0 + t_perp * v.0, c_rel.1 + t_perp * v.1);
        if dir_on_arc(p_perp) {
            min_dist = min_dist.min((p_perp.0.hypot(p_perp.1) - radius).abs());
        }
    }
    for rel in [c_rel, d_rel] {
        if dir_on_arc(rel) {
            min_dist = min_dist.min((rel.0.hypot(rel.1) - radius).abs());
        }
    }
    min_dist
}

fn segment_segment_distance(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> f64 {
    let orient = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    if (o1 > 0.0) != (o2 > 0.0)
        && (o3 > 0.0) != (o4 > 0.0)
        && o1 != 0.0
        && o2 != 0.0
        && o3 != 0.0
        && o4 != 0.0
    {
        return 0.0;
    }
    point_segment_distance(a, c, d)
        .min(point_segment_distance(b, c, d))
        .min(point_segment_distance(c, a, b))
        .min(point_segment_distance(d, a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::specctra::export_dsn;
    use copperpour_ipc::{IpcEffectiveRoutingRules, IpcRoutingRules};

    fn rules() -> IpcEffectiveRoutingRules {
        ["GND", "VCC"]
            .into_iter()
            .map(|net| {
                (
                    net.to_string(),
                    IpcRoutingRules {
                        class_name: "Default".to_string(),
                        constituents: vec!["Default".to_string()],
                        track_width_mm: Some(0.25),
                        clearance_mm: Some(0.2),
                        via_diameter_mm: Some(0.6),
                        via_drill_mm: Some(0.3),
                    },
                )
            })
            .collect()
    }

    fn sample_ses() -> &'static str {
        r#"(session board
  (base_design board)
  (placement
    (resolution um 10)
    (component copperpour_image_R1 (place R1 1000000 -500000 front 0))
    (component copperpour_image_R2 (place R2 1100000 -500000 front 0))
  )
  (was_is)
  (routes
    (resolution um 10)
    (parser (host_cad KiCad) (host_version 10.0.5))
    (library_out
      (padstack copperpour_via_0001
        (shape (circle F.Cu 6000 0 0))
        (shape (circle B.Cu 6000 0 0))
        (attach off)
      )
    )
    (network_out
      (net GND
        (wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000 -510000))
        (via copperpour_via_0001 1050000 -510000 (net GND) (type protect))
      )
    )
  )
)"#
    }

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let source =
            include_str!("../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb")
                .to_string();
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, &source).unwrap();
        let export = export_dsn(&board, &source, &rules()).unwrap();
        (dir, board, source, export.manifest)
    }

    /// `fixture`, exported with the nets in `except` left out of routing
    /// (#1654).
    fn unrouted_fixture(
        except: &[&str],
    ) -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let (dir, board, source, _) = fixture();
        let mut snapshot = crate::specctra::prepare_export(&board, &source, &rules()).unwrap();
        let except = except.iter().map(|net| net.to_string()).collect();
        snapshot.select_routed_nets(None, Some(&except)).unwrap();
        let manifest = snapshot.export_rust().unwrap().manifest;
        (dir, board, source, manifest)
    }

    /// Removes each padstack's `size_nm` and `drill_nm`, which schemas before 13 lack.
    fn without_nanometre_sizes(manifest: &mut serde_json::Value) {
        for padstack in manifest["padstacks"].as_array_mut().unwrap() {
            let padstack = padstack.as_object_mut().unwrap();
            padstack.remove("size_nm");
            padstack.remove("drill_nm");
        }
    }

    /// A schema 12 manifest imports by its whole-micrometre sizes and may not have the
    /// nanometre ones, which must be a possible via's (#1935).
    #[test]
    fn the_manifest_nanometre_via_sizes_are_checked() {
        let (_dir, board, source, manifest) = fixture();
        let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        let plan = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut manifest = manifest.clone();
            edit(&mut manifest);
            parse_import_plan(&board, &source, &manifest.to_string(), sample_ses())
        };
        let set = |field: &'static str, value: i64| {
            move |manifest: &mut serde_json::Value| {
                let padstacks = manifest["padstacks"].as_array_mut().unwrap();
                let via = padstacks.iter_mut().find(|p| p["purpose"] == "via");
                via.unwrap()[field] = value.into();
            }
        };
        let expected = plan(&|_| {}).unwrap().vias;
        assert!(!expected.is_empty());
        let mut old = manifest.clone();
        old["schema_version"] = 12.into();
        without_nanometre_sizes(&mut old);
        let old = old.to_string();
        let plan_old = |session: &str| parse_import_plan(&board, &source, &old, session);
        assert_eq!(plan_old(sample_ses()).unwrap().vias, expected);
        let session = sample_ses().replace("Cu 6000 0 0", "Cu 6010 0 0");
        let error = plan_old(&session).unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "SES via padstack 'copperpour_via_0001' geometry differs from the manifest"
        );

        for field in ["size_nm", "drill_nm"] {
            let error = plan(&|m| {
                let value = if field == "size_nm" { 600_000 } else { 300_000 };
                m["schema_version"] = 12.into();
                without_nanometre_sizes(m);
                set(field, value)(m);
            })
            .unwrap_err();
            assert_eq!(
                format!("{error:#}"),
                "manifest records size_nm or drill_nm of padstack 'copperpour_via_0001' under \
                 schema 12, before 13",
                "{field}"
            );
        }
        for (field, value) in [
            ("size_nm", 0),
            ("size_nm", -600_000),
            ("drill_nm", 0),
            ("drill_nm", -300_000),
            ("drill_nm", 600_000),
        ] {
            let error = plan(&set(field, value)).unwrap_err();
            assert_eq!(
                format!("{error:#}"),
                format!("manifest padstack 'copperpour_via_0001' has an invalid {field} {value}")
            );
            assert_eq!(
                error.downcast_ref::<SesImportRefusal>().map(|r| r.input),
                Some(SesImportInput::Manifest)
            );
        }
    }

    /// The diameters Freerouting 2.6.0 wrote at resolution 10 for KiCad 10.0.9's DSNs of
    /// these vias. KiCad prints 1000.496 um as 1000.5.
    #[test]
    fn a_session_via_diameter_is_twice_the_rounded_radius() {
        for (size_nm, written) in [
            (600_400, 6004.0),
            (700_100, 7002.0),
            (700_300, 7004.0),
            (800_100, 8002.0),
            (800_300, 8004.0),
            (800_400, 8004.0),
            (800_430, 8004.0),
            (800_470, 8004.0),
            (800_500, 8006.0),
            (800_700, 8008.0),
            (800_900, 8010.0),
            (1_000_456, 10004.0),
            (1_000_496, 10006.0),
            (1_000_512, 10006.0),
            (1_100_300, 11004.0),
            (1_200_350, 12004.0),
        ] {
            assert!(is_session_diameter(written, size_nm, 10.0), "{size_nm}");
            for off in [-2.0, -1.0, 1.0] {
                // 1000.496 um with every digit, as KiCad 11 prints it, is written as 10004.
                if (size_nm, off) != (1_000_496, -2.0) {
                    let steps = written + off;
                    assert!(
                        !is_session_diameter(steps, size_nm, 10.0),
                        "{size_nm} {steps}"
                    );
                }
            }
        }
        assert!(is_session_diameter(10004.0, 1_000_496, 10.0));
    }

    /// A session that routes only nets the export routed plans; one that
    /// gives copper to a net the export left out is refused, plan and apply
    /// alike, as both read it here (#1654). An entry for that net with no
    /// wire or via adds nothing and plans.
    #[test]
    fn a_session_routing_a_net_left_out_of_routing_is_refused() {
        let (_dir, board, source, manifest) = unrouted_fixture(&["VCC"]);
        let plan = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
        assert_eq!(plan.vias.len(), 1);

        let (_dir, board, source, manifest) = unrouted_fixture(&["GND"]);
        let error = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap_err();
        assert!(
            format!("{error:#}")
                .contains("SES routes net 'GND', which the export left out of routing"),
            "{error:#}"
        );
        assert_eq!(
            error
                .downcast_ref::<SesImportRefusal>()
                .map(|refusal| refusal.input),
            Some(SesImportInput::Session),
            "{error:#}"
        );

        // A GND entry with a via alone, or a wire alone, is refused too.
        let (_dir, board, source, manifest) = unrouted_fixture(&["GND"]);
        for (label, gnd) in [
            (
                "via",
                "      (net GND\n        \
                 (via copperpour_via_0001 1050000 -510000 (net GND) (type protect))\n      )\n",
            ),
            (
                "wire",
                "      (net GND\n        \
                 (wire (path F.Cu 2500 1095000 -500000 1050000 -500000))\n      )\n",
            ),
        ] {
            let ses = sample_ses()
                .replace("GND", "VCC")
                .replace("    (network_out\n", &format!("    (network_out\n{gnd}"));
            let error = parse_import_plan(&board, &source, &manifest, &ses).unwrap_err();
            assert!(
                format!("{error:#}")
                    .contains("SES routes net 'GND', which the export left out of routing"),
                "{label}: {error:#}"
            );
        }

        let vcc_and_empty_gnd = sample_ses()
            .replace("GND", "VCC")
            .replace("    (network_out\n", "    (network_out\n      (net GND)\n");
        assert_ne!(vcc_and_empty_gnd, sample_ses().replace("GND", "VCC"));
        let plan = parse_import_plan(&board, &source, &manifest, &vcc_and_empty_gnd).unwrap();
        assert!(plan.tracks.iter().all(|track| track.net_name == "VCC"));
        assert_eq!(plan.tracks.len(), 2);
    }

    /// Before schema 11 every net was routed, so a schema 10 manifest with no
    /// unrouted list still imports. A list in a manifest older than schema 11
    /// (even an empty one) is refused, as is one that names a net the
    /// manifest lacks, repeats one, leaves no net to route, or is not exactly
    /// the nets the manifest puts in unrouted classes: a list taken away,
    /// emptied or swapped would let the session route a left-out net (#1654).
    #[test]
    fn the_manifest_unrouted_net_list_is_checked() {
        let (_dir, board, source, manifest) = fixture();
        let schema_10 = {
            let mut value: serde_json::Value = serde_json::from_str(&manifest).unwrap();
            assert!(value.get("unrouted_nets").is_none());
            value["schema_version"] = 10.into();
            without_nanometre_sizes(&mut value);
            value.to_string()
        };
        assert_eq!(
            parse_import_plan(&board, &source, &schema_10, sample_ses())
                .unwrap()
                .tracks
                .len(),
            2
        );
        let mut schema_10_listing: serde_json::Value = serde_json::from_str(&schema_10).unwrap();
        schema_10_listing["unrouted_nets"] = serde_json::json!([]);
        let error = parse_import_plan(
            &board,
            &source,
            &schema_10_listing.to_string(),
            sample_ses(),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("manifest unrouted-net list is invalid"),
            "{error:#}"
        );

        let (_dir, board, source, manifest) = unrouted_fixture(&["VCC"]);
        let parsed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert_eq!(parsed["unrouted_nets"], serde_json::json!(["VCC"]));
        for (label, edit) in [
            ("older", serde_json::json!({ "schema_version": 10 })),
            ("unknown", serde_json::json!({ "unrouted_nets": ["NOPE"] })),
            (
                "repeated",
                serde_json::json!({ "unrouted_nets": ["VCC", "VCC"] }),
            ),
            (
                "every net",
                serde_json::json!({ "unrouted_nets": ["GND", "VCC"] }),
            ),
            ("taken away", serde_json::json!({ "unrouted_nets": null })),
            ("emptied", serde_json::json!({ "unrouted_nets": [] })),
            ("swapped", serde_json::json!({ "unrouted_nets": ["GND"] })),
        ] {
            let mut edited = parsed.clone();
            for (key, value) in edit.as_object().unwrap() {
                if value.is_null() {
                    edited.as_object_mut().unwrap().remove(key);
                } else {
                    edited[key] = value.clone();
                }
            }
            let error =
                parse_import_plan(&board, &source, &edited.to_string(), sample_ses()).unwrap_err();
            assert!(
                format!("{error:#}").contains("manifest unrouted-net list is invalid"),
                "{label}: {error:#}"
            );
        }
    }

    /// A native export's manifest has KiCad's net class names, and one that
    /// only starts like an unrouted class leaves no net out (#1939).
    #[test]
    fn a_net_class_with_the_unrouted_prefix_imports() {
        let (_dir, board, source, manifest) = fixture();
        let named = manifest.replace("copperpour_class_0001", "copperpour_unrouted_signals");
        assert_ne!(named, manifest);
        let plan = parse_import_plan(&board, &source, &named, sample_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
    }

    /// A pad-only rules file, as `export_specctra_dsn` accepts it.
    const PAD_ONLY_RULES: &str = "(version 1)\n(rule \"silk\" (condition \"A.Type == 'Pad'\") \
                                  (constraint silk_clearance (min 0.15mm)))\n";

    /// `fixture` with `PAD_ONLY_RULES` beside the board and the manifest
    /// recording them as the export does.
    fn pad_only_rules_fixture() -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let (dir, board, source, manifest) = fixture();
        std::fs::write(board.with_extension("kicad_dru"), PAD_ONLY_RULES).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        manifest["router_invariant_rules"] = serde_json::json!({
            "rules_sha256": sha256_hex(PAD_ONLY_RULES.as_bytes()),
            "rules": ["silk"],
        });
        (dir, board, source, manifest.to_string())
    }

    /// A manifest that records pad-only custom rules plans while the
    /// project's rules file is the one the export hashed.
    #[test]
    fn recorded_pad_only_rules_plan_while_the_rules_file_is_unchanged() {
        let (_dir, board, source, manifest) = pad_only_rules_fixture();
        let plan = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
    }

    /// Once the rules file changes, even by a byte, or is gone, the import
    /// refuses and names the rules the export accepted.
    #[test]
    fn recorded_pad_only_rules_refuse_a_changed_or_missing_rules_file() {
        let (_dir, board, source, manifest) = pad_only_rules_fixture();
        let rules_path = board.with_extension("kicad_dru");
        let expected = "changed or is gone since the export, which accepted only rules [silk]";
        std::fs::write(&rules_path, format!("{PAD_ONLY_RULES}\n")).unwrap();
        let error = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert!(
            format!("{error:#}").contains(CUSTOM_RULES_NOT_CARRIED),
            "{error:#}"
        );
        std::fs::remove_file(&rules_path).unwrap();
        let error = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }

    /// Schemas before 7 never recorded custom rules: a manifest that claims
    /// them under an older schema is refused, even with the file unchanged.
    #[test]
    fn recorded_pad_only_rules_need_schema_7() {
        let (_dir, board, source, manifest) = pad_only_rules_fixture();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        manifest["schema_version"] = 6.into();
        let error =
            parse_import_plan(&board, &source, &manifest.to_string(), sample_ses()).unwrap_err();
        assert!(
            format!("{error:#}").contains("records custom rules under schema 6, before 7"),
            "{error:#}"
        );
    }

    /// A rules file a route can break, which `export_specctra_dsn` records
    /// for `route_specctra_dsn` to hand to Freerouting.
    const ROUTER_RULES: &str = "(version 1)\n(rule \"wide\" (constraint clearance (min 0.3mm)))\n";

    /// `fixture` with `ROUTER_RULES` beside the board and the manifest
    /// recording them as the export does.
    fn router_rules_fixture() -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let (dir, board, source, manifest) = fixture();
        std::fs::write(board.with_extension("kicad_dru"), ROUTER_RULES).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        manifest["custom_rules_for_router"] = serde_json::json!({
            "rules_sha256": sha256_hex(ROUTER_RULES.as_bytes()),
            "rules": ["wide"],
        });
        (dir, board, source, manifest.to_string())
    }

    /// Rules recorded for the router plan while the project's rules file is
    /// the one the export hashed; once it changes, even by a byte, or is
    /// gone, the import refuses and names them.
    #[test]
    fn recorded_router_rules_refuse_a_changed_or_missing_rules_file() {
        let (_dir, board, source, manifest) = router_rules_fixture();
        let plan = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
        let rules_path = board.with_extension("kicad_dru");
        let expected =
            "changed or is gone since the export, which bound its rules [wide] for the router";
        std::fs::write(&rules_path, format!("{ROUTER_RULES}\n")).unwrap();
        let error = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        std::fs::remove_file(&rules_path).unwrap();
        let error = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }

    /// Schemas before 10 never recorded rules for the router: a manifest that
    /// claims them under an older schema is refused, even with the file
    /// unchanged.
    #[test]
    fn recorded_router_rules_need_schema_10() {
        let (_dir, board, source, manifest) = router_rules_fixture();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        manifest["schema_version"] = 9.into();
        let error =
            parse_import_plan(&board, &source, &manifest.to_string(), sample_ses()).unwrap_err();
        assert!(
            format!("{error:#}")
                .contains("records custom rules for the router under schema 9, before 10"),
            "{error:#}"
        );
    }

    /// KiCad's stock JST SH `1MP` connector, whose two `MP` pads are on GND
    /// (#338).
    const DUPLICATE_MP: &str =
        include_str!("../../copperpour-core/tests/fixtures/specctra_duplicate_mp.kicad_pcb");

    fn duplicate_fixture() -> (tempfile::TempDir, std::path::PathBuf, serde_json::Value) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, DUPLICATE_MP).unwrap();
        let export = export_dsn(&board, DUPLICATE_MP, &rules()).unwrap();
        (dir, board, serde_json::from_str(&export.manifest).unwrap())
    }

    fn check(board: &std::path::Path, manifest: &serde_json::Value) -> String {
        let manifest: Manifest = serde_json::from_value(manifest.clone()).unwrap();
        match validate_manifest(board, DUPLICATE_MP, &manifest) {
            Ok(()) => "ok".to_string(),
            Err(error) => format!("{error:#}"),
        }
    }

    /// J1's manifest pin named `dsn_pin`.
    fn j1_pin<'a>(manifest: &'a mut serde_json::Value, dsn_pin: &str) -> &'a mut serde_json::Value {
        manifest["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|component| component["reference"] == "J1")
            .unwrap()["pads"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|pin| pin["dsn_pin"] == dsn_pin)
            .unwrap()
    }

    /// The KiCad-saved hole board: the two resistors plus a stock MX switch
    /// on the front (SW1, 90 degrees), one on the back (SW2, 30 degrees) and
    /// a back-side M3 mounting hole (H1, no pad). Board and project are
    /// written where the manifest names them; returns the export's manifest.
    fn holes_fixture() -> (tempfile::TempDir, std::path::PathBuf, String, String) {
        let source = include_str!("../../copperpour-core/tests/fixtures/specctra_holes.kicad_pcb")
            .to_string();
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, &source).unwrap();
        std::fs::write(
            board.with_extension("kicad_pro"),
            include_str!("../../copperpour-core/tests/fixtures/specctra_holes.kicad_pro"),
        )
        .unwrap();
        let export = export_dsn(&board, &source, &rules()).unwrap();
        (dir, board, source, export.manifest)
    }

    /// `sample_ses` with the hole board's components placed as exported.
    fn holes_ses() -> String {
        let r2 = "    (component copperpour_image_R2 (place R2 1100000 -500000 front 0))\n";
        let ses = sample_ses().replacen(
            r2,
            &format!(
                "{r2}    (component copperpour_image_SW1 (place SW1 910000 -600000 front 90))\n    \
                 (component copperpour_image_SW2 (place SW2 1190000 -600000 back 330))\n    \
                 (component copperpour_image_H1 (place H1 1220000 -380000 back 0))\n"
            ),
            1,
        );
        assert!(ses != sample_ses(), "R2's placement not found");
        ses
    }

    /// The manifest entry of one component, for editing.
    fn component_mut<'a>(
        manifest: &'a mut serde_json::Value,
        reference: &str,
    ) -> &'a mut serde_json::Value {
        manifest["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|component| component["reference"] == reference)
            .unwrap()
    }

    /// A session for a board with non-plated holes, including a footprint
    /// of holes alone, plans as before: the holes are keep-outs, not pins.
    #[test]
    fn a_session_for_a_board_with_non_plated_holes_is_accepted() {
        let (_dir, board, source, manifest) = holes_fixture();
        let mut parsed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        assert_eq!(
            component_mut(&mut parsed, "H1")["pads"],
            serde_json::json!([])
        );
        assert_eq!(
            component_mut(&mut parsed, "H1")["holes"][0]["drill_um"],
            3200
        );
        assert_eq!(
            component_mut(&mut parsed, "SW2")["holes"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let plan = parse_import_plan(&board, &source, &manifest, &holes_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
        assert_eq!(plan.vias.len(), 1);
    }

    /// A labelled edit of a manifest and the refusal it should cause.
    type ManifestCase = (&'static str, fn(&mut serde_json::Value), &'static str);

    /// The board must still have each recorded hole, where and as large as
    /// it was exported; a manifest that records holes needs schema 6, a pad's drill or a
    /// padstack's offset needs schema 9, and a hole needs a UUID of its own.
    #[test]
    fn a_manifest_whose_holes_differ_from_the_live_board_is_refused() {
        let (_dir, board, source, manifest) = holes_fixture();
        let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        let check = |edited: &serde_json::Value| {
            let edited: Manifest = serde_json::from_value(edited.clone()).unwrap();
            match validate_manifest(&board, &source, &edited) {
                Ok(()) => "ok".to_string(),
                Err(error) => format!("{error:#}"),
            }
        };
        assert_eq!(check(&manifest), "ok");
        let mismatch = "routing manifest non-plated holes of SW2 do not match the live board";
        let invalid = "manifest contains an invalid non-plated hole for SW2";
        let cases: [ManifestCase; 8] = [
            (
                "padstack offset under schema 8",
                |m| {
                    m["schema_version"] = 8.into();
                    m["padstacks"][0]["offset_x_nm"] = 100_000.into();
                },
                "manifest records padstack offsets under schema 8, before 9",
            ),
            (
                "pad drill under schema 8",
                |m| m["schema_version"] = 8.into(),
                "manifest records pad drills under schema 8, before 9",
            ),
            (
                "drill",
                |m| component_mut(m, "SW2")["holes"][0]["drill_um"] = 1600.into(),
                mismatch,
            ),
            (
                "moved",
                |m| {
                    let hole = &mut component_mut(m, "SW2")["holes"][0];
                    let y = hole["y_nm"].as_i64().unwrap();
                    hole["y_nm"] = (-y).into();
                },
                mismatch,
            ),
            (
                "dropped",
                |m| component_mut(m, "SW2")["holes"] = serde_json::json!([]),
                mismatch,
            ),
            (
                "hole-only footprint's hole dropped",
                |m| component_mut(m, "H1")["holes"] = serde_json::json!([]),
                "routing manifest non-plated holes of H1 do not match the live board",
            ),
            (
                "schema 5",
                |m| m["schema_version"] = 5.into(),
                "invalid non-plated hole",
            ),
            (
                "pad uuid",
                |m| {
                    let component = component_mut(m, "SW2");
                    let uuid = component["pads"][0]["pad_uuid"].clone();
                    component["holes"][0]["pad_uuid"] = uuid;
                },
                invalid,
            ),
        ];
        for (label, edit, expected) in cases {
            let mut edited = manifest.clone();
            edit(&mut edited);
            assert!(
                check(&edited).contains(expected),
                "{label}: {}",
                check(&edited)
            );
        }
    }

    /// The slotted holes board (see its README): unnumbered round and oval holes in
    /// two footprints, one on the bottom.
    const SLOTTED_HOLES: &str =
        include_str!("../../copperpour-core/tests/fixtures/specctra_slotted_holes.kicad_pcb");

    /// A slot's length is recorded and checked as the hole's drill is: the live board
    /// must have each slot as long as it was exported, a round hole must stay round,
    /// a slot needs schema 9, and a hole's UUID must name the same hole.
    #[test]
    fn a_manifest_whose_slots_differ_from_the_live_board_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SLOTTED_HOLES).unwrap();
        let export = export_dsn(&board, SLOTTED_HOLES, &rules()).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
        let check = |edited: &serde_json::Value| {
            let edited: Manifest = serde_json::from_value(edited.clone()).unwrap();
            match validate_manifest(&board, SLOTTED_HOLES, &edited) {
                Ok(()) => "ok".to_string(),
                Err(error) => format!("{error:#}"),
            }
        };
        assert_eq!(check(&manifest), "ok");
        let mismatch = "routing manifest non-plated holes of H1 do not match the live board";
        let cases: [ManifestCase; 7] = [
            (
                "slot under schema 8",
                |m| m["schema_version"] = 8.into(),
                "manifest records slots under schema 8, before 9",
            ),
            (
                "slot direction under schema 8",
                |m| {
                    m["schema_version"] = 8.into();
                    for reference in ["H1", "H2"] {
                        for hole in component_mut(m, reference)["holes"].as_array_mut().unwrap() {
                            hole.as_object_mut().unwrap().remove("drill_length_um");
                        }
                    }
                },
                "manifest records slots under schema 8, before 9",
            ),
            (
                "slot length",
                |m| {
                    let hole = component_mut(m, "H1")["holes"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|hole| hole.get("drill_length_um").is_some())
                        .unwrap();
                    hole["drill_length_um"] = 2100.into();
                },
                mismatch,
            ),
            (
                "slot recorded as round",
                |m| {
                    let hole = component_mut(m, "H1")["holes"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|hole| hole.get("drill_length_um").is_some())
                        .unwrap();
                    hole.as_object_mut().unwrap().remove("drill_length_um");
                },
                mismatch,
            ),
            (
                "slot turned a quarter turn",
                |m| {
                    let hole = component_mut(m, "H1")["holes"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|hole| hole.get("drill_length_um").is_some())
                        .unwrap();
                    let turned = (hole["drill_direction_degrees"].as_f64().unwrap() + 90.0) % 180.0;
                    hole["drill_direction_degrees"] = turned.into();
                },
                mismatch,
            ),
            (
                "round recorded as a slot",
                |m| {
                    let hole = component_mut(m, "H1")["holes"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|hole| hole.get("drill_length_um").is_none())
                        .unwrap();
                    hole["drill_length_um"] = 1500.into();
                },
                mismatch,
            ),
            (
                "uuids swapped",
                |m| {
                    let holes = component_mut(m, "H1")["holes"].as_array_mut().unwrap();
                    let first = holes[0]["pad_uuid"].clone();
                    holes[0]["pad_uuid"] = holes[1]["pad_uuid"].clone();
                    holes[1]["pad_uuid"] = first;
                },
                mismatch,
            ),
        ];
        for (label, edit, expected) in cases {
            let mut edited = manifest.clone();
            edit(&mut edited);
            assert!(
                check(&edited).contains(expected),
                "{label}: {}",
                check(&edited)
            );
        }
    }

    /// A manifest written before schema 9 has its pad's drill on the padstack and none on
    /// its pins, and still imports: the import reads no pad's drill.
    #[test]
    fn a_manifest_of_schema_8_without_pin_drills_still_validates() {
        let (_dir, board, source, manifest) = holes_fixture();
        let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
        manifest["schema_version"] = 8.into();
        without_nanometre_sizes(&mut manifest);
        for component in manifest["components"].as_array_mut().unwrap() {
            for pin in component["pads"].as_array_mut().unwrap() {
                pin.as_object_mut().unwrap().remove("drill_um");
            }
        }
        for padstack in manifest["padstacks"].as_array_mut().unwrap() {
            if padstack["purpose"] == "pad" {
                padstack["drill_um"] = 600.into();
            }
        }
        let edited: Manifest = serde_json::from_value(manifest).unwrap();
        validate_manifest(&board, &source, &edited).unwrap();
    }

    /// Every manifest pin must be the live board's pad with that UUID,
    /// number and net, under the name the export gives it. A swapped, stale,
    /// missing or invented mapping is refused before anything is planned.
    /// KiCad's stock TO-252-2 on the front and TO-263-2 on the bottom, each
    /// with four unnumbered paste-aperture pads (#458).
    const PASTE_PADS: &str =
        include_str!("../../copperpour-core/tests/fixtures/specctra_paste_pads.kicad_pcb");

    fn paste_fixture() -> (tempfile::TempDir, std::path::PathBuf, serde_json::Value) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, PASTE_PADS).unwrap();
        let export = export_dsn(&board, PASTE_PADS, &rules()).unwrap();
        (dir, board, serde_json::from_str(&export.manifest).unwrap())
    }
    fn check_paste(board: &std::path::Path, manifest: &serde_json::Value) -> String {
        let manifest: Manifest = serde_json::from_value(manifest.clone()).unwrap();
        match validate_manifest(board, PASTE_PADS, &manifest) {
            Ok(()) => "ok".to_string(),
            Err(error) => format!("{error:#}"),
        }
    }
    fn u1_pads(manifest: &mut serde_json::Value) -> &mut Vec<serde_json::Value> {
        manifest["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|component| component["reference"] == "U1")
            .unwrap()["non_copper_pads"]
            .as_array_mut()
            .unwrap()
    }

    /// The pads on no copper layer the manifest records are the live
    /// board's: one missing, one too many, another UUID or other layers
    /// refuse the import (#458).
    #[test]
    fn manifest_pads_on_no_copper_layer_must_be_the_live_boards() {
        let (_dir, board, manifest) = paste_fixture();
        assert_eq!(check_paste(&board, &manifest), "ok");
        let mismatch = "routing manifest pads on no copper layer of U1 do not match the live board";

        let mut missing = manifest.clone();
        u1_pads(&mut missing).pop();
        assert_eq!(check_paste(&board, &missing), mismatch);

        let mut stale = manifest.clone();
        u1_pads(&mut stale)[0]["pad_uuid"] = "00000000-0000-4000-8000-000000000000".into();
        assert_eq!(check_paste(&board, &stale), mismatch);

        let mut moved = manifest.clone();
        u1_pads(&mut moved)[0]["layers"] = serde_json::json!(["F.Mask"]);
        assert_eq!(check_paste(&board, &moved), mismatch);

        let mut renumbered = manifest.clone();
        u1_pads(&mut renumbered)[0]["pad_number"] = "25".into();
        assert_eq!(check_paste(&board, &renumbered), mismatch);
    }

    /// A recorded pad on no copper layer must have its own UUID and only
    /// technical layers, and only a schema 4 manifest records one (#458).
    #[test]
    fn manifest_pads_on_no_copper_layer_are_validated() {
        let (_dir, board, manifest) = paste_fixture();
        let invalid = "manifest contains an invalid pad on no copper layer for U1";

        let mut copper = manifest.clone();
        u1_pads(&mut copper)[0]["layers"] = serde_json::json!(["F.Cu", "F.Paste"]);
        assert_eq!(check_paste(&board, &copper), invalid);

        let mut no_layers = manifest.clone();
        u1_pads(&mut no_layers)[0]["layers"] = serde_json::json!([]);
        assert_eq!(check_paste(&board, &no_layers), invalid);

        let mut repeated = manifest.clone();
        let uuid = u1_pads(&mut repeated)[0]["pad_uuid"].clone();
        u1_pads(&mut repeated)[1]["pad_uuid"] = uuid;
        assert_eq!(check_paste(&board, &repeated), invalid);

        let mut schema_3 = manifest.clone();
        schema_3["schema_version"] = 3.into();
        assert_eq!(check_paste(&board, &schema_3), invalid);
    }

    #[test]
    fn manifest_pins_must_be_the_live_boards_pads() {
        let (_dir, board, manifest) = duplicate_fixture();
        assert_eq!(check(&board, &manifest), "ok");
        let mismatch = "routing manifest pins of J1 do not match its pads on the live board";

        let mut swapped = manifest.clone();
        let first = j1_pin(&mut swapped, "J1-MP")["pad_uuid"].clone();
        let second = j1_pin(&mut swapped, "J1-MP@1")["pad_uuid"].clone();
        j1_pin(&mut swapped, "J1-MP")["pad_uuid"] = second;
        j1_pin(&mut swapped, "J1-MP@1")["pad_uuid"] = first;
        assert_eq!(check(&board, &swapped), mismatch);

        let mut stale = manifest.clone();
        j1_pin(&mut stale, "J1-MP@1")["pad_uuid"] = "00000000-0000-4000-8000-000000000000".into();
        assert_eq!(check(&board, &stale), mismatch);

        let mut renet = manifest.clone();
        j1_pin(&mut renet, "J1-MP@1")["net"] = "VCC".into();
        assert_eq!(check(&board, &renet), mismatch);

        let mut missing = manifest.clone();
        for component in missing["components"].as_array_mut().unwrap() {
            if component["reference"] == "J1" {
                component["pads"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|pin| pin["dsn_pin"] != "J1-MP@1");
            }
        }
        assert_eq!(check(&board, &missing), mismatch);
    }

    /// The pin records themselves: a schema 2 pin needs its UUID, names are
    /// `<number>` or `<number>@<k>`, and neither a name nor a UUID repeats.
    /// Schema 1, written before repeated numbers were exported, can't name one.
    #[test]
    fn malformed_pin_records_are_refused() {
        let (_dir, board, manifest) = duplicate_fixture();
        let invalid = "manifest contains invalid pin mapping for J1";
        type Edit = fn(&mut serde_json::Value);
        let cases: [(&str, Edit); 5] = [
            ("no uuid", |m| {
                j1_pin(m, "J1-MP@1")
                    .as_object_mut()
                    .unwrap()
                    .remove("pad_uuid");
            }),
            ("padded suffix", |m| {
                j1_pin(m, "J1-MP@1")["dsn_pin"] = "J1-MP@01".into()
            }),
            ("empty suffix", |m| {
                j1_pin(m, "J1-MP@1")["dsn_pin"] = "J1-MP@".into()
            }),
            ("repeated name", |m| {
                j1_pin(m, "J1-MP@1")["dsn_pin"] = "J1-MP".into()
            }),
            ("repeated uuid", |m| {
                let uuid = j1_pin(m, "J1-MP")["pad_uuid"].clone();
                j1_pin(m, "J1-MP@1")["pad_uuid"] = uuid;
            }),
        ];
        for (label, edit) in cases {
            let mut edited = manifest.clone();
            edit(&mut edited);
            assert_eq!(check(&board, &edited), invalid, "{label}");
        }

        let mut schema_1 = manifest.clone();
        schema_1["schema_version"] = 1.into();
        for component in schema_1["components"].as_array_mut().unwrap() {
            for pin in component["pads"].as_array_mut().unwrap() {
                pin.as_object_mut().unwrap().remove("pad_uuid");
            }
        }
        assert_eq!(check(&board, &schema_1), invalid);
        let future_schema = crate::specctra::MANIFEST_SCHEMA_VERSION + 1;
        let mut unsupported_schema = manifest.clone();
        unsupported_schema["schema_version"] = future_schema.into();
        assert!(check(&board, &unsupported_schema).contains(&format!(
            "unsupported Specctra manifest schema {future_schema}"
        )));
    }

    #[test]
    fn valid_session_lowers_to_kicad_coordinates() {
        let (_dir, board, source, manifest) = fixture();
        let plan = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert_eq!(plan.tracks.len(), 2);
        assert_eq!(plan.vias.len(), 1);
        assert!(plan.arcs.is_empty());
        assert_eq!(plan.tracks[0].width_mm, 0.25);
        assert_eq!(plan.tracks[0].x1_mm, 99.5);
        assert_eq!(plan.tracks[0].y1_mm, 50.0);
        assert_eq!(plan.vias[0].x_mm, 105.0);
        assert_eq!(plan.vias[0].y_mm, 51.0);
        assert_eq!(plan.vias[0].drill_mm, 0.3);
    }

    #[test]
    fn native_mcp_job_alias_is_accepted_as_the_transport_design_name() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses()
            .replacen("(session board", "(session J-ABC123", 1)
            .replacen("(base_design board)", "(base_design J-ABC123)", 1);
        let plan = parse_import_plan(&board, &source, &manifest, &ses).unwrap();
        assert_eq!(plan.session_id, "J-ABC123");
    }

    #[test]
    fn unrelated_base_design_is_still_refused() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replacen("(base_design board)", "(base_design other)", 1);
        let error = parse_import_plan(&board, &source, &manifest, &ses).unwrap_err();
        assert!(error.to_string().contains("matches neither"), "{error:#}");
    }

    #[test]
    fn native_mcp_via_inherits_its_validated_enclosing_net() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace(" (net GND) (type protect)", "");
        let plan = parse_import_plan(&board, &source, &manifest, &ses).unwrap();
        assert_eq!(plan.vias.len(), 1);
        assert_eq!(plan.vias[0].net_name, "GND");
    }

    #[test]
    fn redundant_via_net_must_match_its_enclosing_net() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace("(net GND) (type protect)", "(net VCC) (type protect)");
        let error = parse_import_plan(&board, &source, &manifest, &ses).unwrap_err();
        assert!(error.to_string().contains("enclosing net"), "{error:#}");
    }

    /// Freerouting, not KiCad, writes this mark, after a held wire's path
    /// (`SesWriter.java:406-418` at v2.6.0); here it is added by hand to
    /// `sample_ses`. Freerouting's own session is tested beside the native
    /// export (`native_profile_protected_wiring_session_imports`).
    #[test]
    fn protected_wire_imports_as_ordinary_copper() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace("1050000 -510000))", "1050000 -510000) (type protect))");
        assert_ne!(ses, sample_ses());
        let marked = parse_import_plan(&board, &source, &manifest, &ses).unwrap();
        let unmarked = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert_eq!(marked.tracks.len(), 2);
        assert_eq!(marked, unmarked);
    }

    /// Freerouting 2.6.0 can repeat a point within a wire, and writes a trace of no length as
    /// a path with two equal points (`SesTracePath.java` at v2.6.0). Neither is copper of
    /// its own, so the rest imports as without it, and it is named (#2115).
    #[test]
    fn segments_of_no_length_are_dropped_and_the_rest_imports() {
        let (_dir, board, source, manifest) = fixture();
        let clean = parse_import_plan(&board, &source, &manifest, sample_ses()).unwrap();
        assert!(clean.dropped_tracks.is_empty());
        let wire = "(wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000 -510000))";
        for (repeated, dropped) in [
            (
                "(wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000 -500000 1050000 -510000 1050000 -510000))",
                2,
            ),
            (
                &format!("{wire} (wire (path B.Cu 2500 1050000 -510000 1050000 -510000))"),
                1,
            ),
            // The next point 0.02 um on: the DSN writes both as 105000.
            (
                "(wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000.2 -500000 1050000 -500000 1050000 -510000))",
                2,
            ),
        ] {
            let ses = sample_ses().replacen(wire, repeated, 1);
            assert_ne!(ses, sample_ses());
            let mut plan = parse_import_plan(&board, &source, &manifest, &ses).unwrap();
            assert_eq!(plan.dropped_tracks.len(), dropped, "{repeated}");
            plan.dropped_tracks.clear();
            assert_eq!(plan, clean, "{repeated}");
        }
    }

    /// Freerouting writes no type but `protect`, and leaves an item it holds
    /// as `fix` out of the session (`SesWriter.java:325-326` at v2.6.0), so
    /// these are inline; anything but a lone `protect` is refused, on a wire
    /// as on a via.
    #[test]
    fn type_other_than_protect_is_refused() {
        let (_dir, board, source, manifest) = fixture();
        for (from, to, refusal) in [
            (
                "1050000 -510000))",
                "1050000 -510000) (type fix))",
                "SES wire for net 'GND' has unsupported type 'fix'",
            ),
            (
                "1050000 -510000))",
                "1050000 -510000) (type protect fix))",
                "unexpected SES value inside 'type'",
            ),
            (
                "(type protect)",
                "(type fix)",
                "SES via for net 'GND' has unsupported type 'fix'",
            ),
        ] {
            let ses = sample_ses().replacen(from, to, 1);
            assert_ne!(ses, sample_ses());
            let error = parse_import_plan(&board, &source, &manifest, &ses).unwrap_err();
            assert!(error.to_string().contains(refusal), "{to}: {error:#}");
        }
    }

    #[test]
    fn freerouting_owned_ses_corpus_parses() {
        let source = include_str!(
            "../../copperpour-core/tests/fixtures/freerouting_issue368_no_gui_v2_3_0.ses"
        );
        let root = parse_sexp(source).unwrap();
        require_head(&root, "session").unwrap();
        assert_eq!(
            atom(&root, 1, "session id").unwrap(),
            "corney_island_wireless"
        );
        assert_eq!(one_child(&root, "routes").unwrap().head(), Some("routes"));
    }

    #[test]
    fn stale_board_revision_is_refused() {
        let (_dir, board, mut source, manifest) = fixture();
        source.push(' ');
        let error = parse_import_plan(&board, &source, &manifest, sample_ses())
            .unwrap_err()
            .to_string();
        assert!(error.contains("revision"), "{error}");
    }

    /// Each refusal names the input at fault, for the tools to type it
    /// (#1621); a live board whose text does not parse names none.
    #[test]
    fn each_refusal_names_the_input_at_fault() {
        use SesImportInput::{Board, Manifest, Session};
        fn edited(manifest: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
            let mut manifest: serde_json::Value = serde_json::from_str(manifest).unwrap();
            edit(&mut manifest);
            manifest.to_string()
        }
        fn via_padstacks(manifest: &mut serde_json::Value) -> Vec<&mut serde_json::Value> {
            let padstacks = manifest["padstacks"].as_array_mut().unwrap().iter_mut();
            padstacks
                .filter(|padstack| padstack["purpose"] == "via")
                .collect()
        }
        let (dir, board, source, manifest) = fixture();
        let repeated = edited(&manifest, |m| {
            m["padstacks"][1]["name"] = m["padstacks"][0]["name"].clone();
        });
        let schema = edited(&manifest, |m| m["schema_version"] = 99.into());
        // The board is the exported revision, so a pad that differs is the
        // manifest's.
        let other_pad = edited(&manifest, |m| {
            m["components"][0]["pads"][0]["pad_uuid"] =
                "00000000-0000-0000-0000-000000000000".into();
        });
        // Found while the session is read, but the manifest's.
        let square = edited(&manifest, |m| {
            via_padstacks(m)
                .into_iter()
                .for_each(|v| v["shape"] = "square".into());
        });
        let no_drill = edited(&manifest, |m| {
            via_padstacks(m).into_iter().for_each(|v| {
                v["drill_um"] = serde_json::Value::Null;
                v.as_object_mut().unwrap().remove("drill_nm");
            });
        });
        let sample = sample_ses();
        let unlisted = format!(
            "{}(library_out)\n    {}",
            &sample[..sample.find("(library_out").unwrap()],
            &sample[sample.find("(network_out").unwrap()..]
        );
        // What the export refuses, or what has changed on the board since.
        // A space after the closing parenthesis, which KiCad never writes:
        // another revision.
        let changed = format!("{source} ");
        let locked = edited(&manifest, |m| {
            m["supported_profile"]["locked_track_count"] = 1.into();
        });
        // KiCad's import of a session, its tracks unlocked.
        let unlocked = include_str!(
            "../../copperpour-core/tests/fixtures/specctra_native_circle.native-applied.kicad_pcb"
        );
        // A rule area in each of four footprints, no routing.
        let zoned = include_str!(
            "../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/footprint_rule_areas_kicad10.kicad_pcb"
        );
        let gone = edited(&manifest, |m| {
            m["board_path"] = dir
                .path()
                .join("gone.kicad_pcb")
                .display()
                .to_string()
                .into();
        });
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, &source).unwrap();
        let elsewhere = edited(&manifest, |m| {
            m["board_path"] = other.display().to_string().into();
        });
        let (source, manifest) = (source.as_str(), manifest.as_str());
        for (case, board_source, manifest, ses, input) in [
            ("JSON", source, "{", sample, Some(Manifest)),
            ("padstack", source, &repeated, sample, Some(Manifest)),
            ("schema", source, &schema, sample, Some(Manifest)),
            ("pad", source, &other_pad, sample, Some(Manifest)),
            ("via shape", source, &square, sample, Some(Manifest)),
            ("via drill", source, &no_drill, &unlisted, Some(Manifest)),
            ("revision", &changed, manifest, sample, Some(Board)),
            ("locked count", source, &locked, sample, Some(Board)),
            ("unlocked", unlocked, manifest, sample, Some(Board)),
            ("zone", zoned, manifest, sample, Some(Board)),
            ("board gone", source, &gone, sample, Some(Board)),
            ("other board", source, &elsewhere, sample, Some(Board)),
            ("session text", source, manifest, "(session", Some(Session)),
            ("board text", "(kicad_pcb", manifest, sample, None),
        ] {
            let error = parse_import_plan(&board, board_source, manifest, ses).unwrap_err();
            let refused = error.downcast_ref::<SesImportRefusal>();
            assert_eq!(refused.map(|r| r.input), input, "{case}: {error:#}");
        }
    }

    /// KiCad 10.0.8's board with footprints at -90, 0, -45 and 180 degrees
    /// (`specctra_negative_rotation.generate.py`), and Freerouting 2.3.0's
    /// session for its Rust export, which writes the angles in [0, 360).
    const NEGATIVE_ROTATION: &str =
        include_str!("../../copperpour-core/tests/fixtures/specctra_negative_rotation.kicad_pcb");
    const NEGATIVE_ROTATION_SES: &str = include_str!(
        "../../copperpour-core/tests/fixtures/specctra_negative_rotation.freerouting-2.3.0.ses"
    );

    fn negative_rotation_fixture() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, NEGATIVE_ROTATION).unwrap();
        let export = export_dsn(&board, NEGATIVE_ROTATION, &rules()).unwrap();
        (dir, board, export.manifest)
    }

    #[test]
    fn freerouting_session_of_negative_angles_imports() {
        let (_dir, board, manifest) = negative_rotation_fixture();
        let rotations = serde_json::from_str::<serde_json::Value>(&manifest).unwrap()["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|component| {
                (
                    component["reference"].as_str().unwrap().to_string(),
                    component["rotation_degrees"].as_f64().unwrap(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let expected = [("R1", -90.0), ("R2", 0.0), ("R3", -45.0), ("R4", 180.0)]
            .into_iter()
            .map(|(reference, degrees)| (reference.to_string(), degrees))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(rotations, expected);
        for place in [
            "(place R1 1000000 -500000 front 270)",
            "(place R3 1000000 -400000 front 315)",
            "(place R4 1100000 -400000 front 180)",
        ] {
            assert!(NEGATIVE_ROTATION_SES.contains(place), "{place}");
        }
        let plan =
            parse_import_plan(&board, NEGATIVE_ROTATION, &manifest, NEGATIVE_ROTATION_SES).unwrap();
        assert!(!plan.tracks.is_empty());
    }

    #[test]
    fn session_angle_written_as_kicad_does_still_imports() {
        let (_dir, board, manifest) = negative_rotation_fixture();
        let ses = NEGATIVE_ROTATION_SES
            .replace(
                "(place R1 1000000 -500000 front 270)",
                "(place R1 1000000 -500000 front -90)",
            )
            .replace(
                "(place R4 1100000 -400000 front 180)",
                "(place R4 1100000 -400000 front -180)",
            );
        parse_import_plan(&board, NEGATIVE_ROTATION, &manifest, &ses).unwrap();
    }

    #[test]
    fn real_rotation_in_session_is_refused() {
        let (_dir, board, manifest) = negative_rotation_fixture();
        for (from, to, reference) in [
            (
                "(place R1 1000000 -500000 front 270)",
                "(place R1 1000000 -500000 front 180)",
                "R1",
            ),
            (
                "(place R1 1000000 -500000 front 270)",
                "(place R1 1000000 -500000 front 90)",
                "R1",
            ),
            (
                "(place R2 1100000 -500000 front 0)",
                "(place R2 1100000 -500000 front 90)",
                "R2",
            ),
            (
                "(place R3 1000000 -400000 front 315)",
                "(place R3 1000000 -400000 front 45)",
                "R3",
            ),
            (
                "(place R4 1100000 -400000 front 180)",
                "(place R4 1100000 -400000 front 0)",
                "R4",
            ),
        ] {
            assert!(NEGATIVE_ROTATION_SES.contains(from), "{from}");
            let ses = NEGATIVE_ROTATION_SES.replace(from, to);
            let error = parse_import_plan(&board, NEGATIVE_ROTATION, &manifest, &ses)
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                format!("SES changes placement of component '{reference}'"),
                "{to}"
            );
        }
    }

    #[test]
    fn same_angle_compares_modulo_a_full_turn() {
        for (a, b) in [
            (-90.0, 270.0),
            (270.0, -90.0),
            (-45.0, 315.0),
            (180.0, -180.0),
            (0.0, 360.0),
            (0.0, -720.0),
            (-90.0, 269.999_999_999_9),
            (-90.0, 270.000_000_000_1),
            (12.3456789, 12.346),
            (-12.3456789, 347.654),
            (12.3455, 12.346),
            (359.9999, 0.0),
        ] {
            assert!(same_angle(a, b), "{a} {b}");
        }
        for (a, b) in [
            (90.0, 180.0),
            (-90.0, 90.0),
            (0.0, 0.001),
            (0.0, 359.999),
            (12.3454, 12.346),
            (-45.0, 45.0),
        ] {
            assert!(!same_angle(a, b), "{a} {b}");
        }
    }

    #[test]
    fn placement_change_is_refused() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace("1000000 -500000", "1001000 -500000");
        let error = parse_import_plan(&board, &source, &manifest, &ses)
            .unwrap_err()
            .to_string();
        assert!(error.contains("changes placement"), "{error}");
    }

    #[test]
    fn quarter_arc_lowers_to_kicad_start_mid_end() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace(
            "(wire (path F.Cu 2500",
            "(wire (qarc F.Cu 2500 995000 -500000 1000000 -495000 1000000 -500000)) (wire (path F.Cu 2500",
        );
        let plan = parse_import_plan(&board, &source, &manifest, &ses).unwrap();
        assert_eq!(plan.arcs.len(), 1);
        assert_eq!(plan.arcs[0].mid_x_mm, 99.64644660940672);
        assert_eq!(plan.arcs[0].mid_y_mm, 49.64644660940672);
    }

    #[test]
    fn mixed_path_and_qarc_wire_is_refused() {
        let (_dir, board, source, manifest) = fixture();
        let ses = sample_ses().replace(
            "(wire (path F.Cu 2500",
            "(wire (qarc F.Cu 2500 995000 -500000 1000000 -495000 1000000 -500000) (path F.Cu 2500",
        );
        let error = parse_import_plan(&board, &source, &manifest, &ses)
            .unwrap_err()
            .to_string();
        assert!(error.contains("exactly one path or qarc"), "{error}");
    }

    #[test]
    fn ses_routes_violating_rule_area_keepouts_are_refused() {
        let base_source =
            include_str!("../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        // Keep-out on F.Cu across (103..107, 48..52): right in the path from
        // R1-2 (100.5, 50) to R2-1 (109.5, 50).
        let with_keepout = |tracks: &str, vias: &str, layer: &str| {
            let zone = format!(
                "\t(zone\n\t\t(layer \"{layer}\")\n\t\t(uuid \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\")\n\t\t(keepout\n\t\t\t(tracks {tracks})\n\t\t\t(vias {vias})\n\t\t\t(pads allowed)\n\t\t\t(copperpour allowed)\n\t\t\t(footprints allowed)\n\t\t)\n\t\t(placement (enabled no))\n\t\t(polygon (pts (xy 103 48) (xy 107 48) (xy 107 52) (xy 103 52)))\n\t)\n"
            );
            let idx = base_source.rfind("\t(embedded_fonts").unwrap();
            let source = format!("{}{zone}{}", &base_source[..idx], &base_source[idx..]);
            std::fs::write(&board, &source).unwrap();
            let export = export_dsn(&board, &source, &rules()).unwrap();
            (source, export.manifest)
        };
        let ses_with_routes = |wires: &str, vias: &str| {
            format!(
                "(session board (base_design board)\n\
                 (placement (resolution um 10)\n\
                   (component copperpour_image_R1 (place R1 1000000 -500000 front 0))\n\
                   (component copperpour_image_R2 (place R2 1100000 -500000 front 0)))\n\
                 (was_is)\n\
                 (routes (resolution um 10)\n\
                   (library_out\n\
                     (padstack copperpour_via_0001\n\
                       (shape (circle F.Cu 6000 0 0))\n\
                       (shape (circle B.Cu 6000 0 0))\n\
                       (attach off)))\n\
                   (network_out\n\
                     (net GND {wires} {vias}))))\n"
            )
        };

        // 1. `keepout` on F.Cu: track crossing, wholly inside, and copper-overlapping fail;
        //    tangent track outside (width 0.2mm => radius 0.1mm => y=47.9mm) and B.Cu pass.
        let (src, manifest) = with_keepout("not_allowed", "not_allowed", "F.Cu");
        for (label, wire) in [
            (
                "crosses polygon",
                "(wire (path F.Cu 2000 1005000 -500000 1095000 -500000))",
            ),
            (
                "inside polygon",
                "(wire (path F.Cu 2000 1040000 -500000 1060000 -500000))",
            ),
            (
                "copper overlaps edge",
                "(wire (path F.Cu 2000 1005000 -479500 1095000 -479500))",
            ),
            (
                "qarc crosses polygon",
                "(wire (qarc F.Cu 2000 1020000 -500000 1040000 -480000 1040000 -500000))",
            ),
            // Center (100,40), radius 12: start (112,40), midpoint
            // (108.485...,48.485...), end (100,52) are all outside the
            // polygon. The arc enters it between midpoint and end.
            (
                "qarc crosses between sample points",
                "(wire (qarc F.Cu 2000 1120000 -400000 1000000 -520000 1000000 -400000))",
            ),
            // Radius 8.5 keeps the centerline outside the polygon. Its
            // 0.1-mm copper radius overlaps the corner (103,48), whose
            // distance from the circle center is sqrt(73) mm.
            (
                "qarc copper overlaps corner between sample points",
                "(wire (qarc F.Cu 2000 1085000 -400000 1000000 -485000 1000000 -400000))",
            ),
        ] {
            let err = parse_import_plan(&board, &src, &manifest, &ses_with_routes(wire, ""))
                .expect_err(label)
                .to_string();
            assert!(
                err.contains("violates a rule-area keep-out"),
                "{label}: {err}"
            );
        }
        for (label, wire) in [
            (
                "tangent outside F.Cu",
                "(wire (path F.Cu 2000 1005000 -479000 1095000 -479000))",
            ),
            (
                "uncovered B.Cu",
                "(wire (path B.Cu 2000 1005000 -500000 1095000 -500000))",
            ),
            (
                "qarc copper clears corner",
                "(wire (qarc F.Cu 2000 1084000 -400000 1000000 -484000 1000000 -400000))",
            ),
            (
                "qarc crosses on uncovered B.Cu",
                "(wire (qarc B.Cu 2000 1120000 -400000 1000000 -520000 1000000 -400000))",
            ),
        ] {
            parse_import_plan(&board, &src, &manifest, &ses_with_routes(wire, ""))
                .unwrap_or_else(|e| panic!("{label}: {e}"));
        }
        let padstack = "copperpour_via_0001";
        let via_at = |x: i64, y: i64| format!("(via {padstack} {x} {y})");
        for (label, via) in [
            ("via inside keepout", via_at(1050000, -500000)),
            ("via copper overlaps edge", via_at(1028000, -500000)),
        ] {
            let wire = "(wire (path B.Cu 2000 1005000 -500000 1095000 -500000))";
            let err = parse_import_plan(&board, &src, &manifest, &ses_with_routes(wire, &via))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("violates a rule-area keep-out"),
                "{label}: {err}"
            );
        }

        // 2. `wire_keepout`: forbids track on F.Cu, allows via inside.
        let (src, manifest) = with_keepout("not_allowed", "allowed", "F.Cu");
        let via_ok = parse_import_plan(
            &board,
            &src,
            &manifest,
            &ses_with_routes(
                "(wire (path B.Cu 2000 1005000 -500000 1095000 -500000))",
                &via_at(1050000, -500000),
            ),
        );
        assert!(via_ok.is_ok(), "{via_ok:?}");
        let track_err = parse_import_plan(
            &board,
            &src,
            &manifest,
            &ses_with_routes(
                "(wire (path F.Cu 2000 1005000 -500000 1095000 -500000))",
                "",
            ),
        )
        .unwrap_err()
        .to_string();
        assert!(
            track_err.contains("violates a rule-area keep-out"),
            "{track_err}"
        );

        // 3. `via_keepout` (even on B.Cu only): allows F.Cu track through, forbids through-via,
        //    allows tangent via outside (radius 0.3mm => x=102.7mm).
        let (src, manifest) = with_keepout("allowed", "not_allowed", "B.Cu");
        let track_ok = parse_import_plan(
            &board,
            &src,
            &manifest,
            &ses_with_routes(
                "(wire (path F.Cu 2000 1005000 -500000 1095000 -500000))",
                &via_at(1027000, -500000),
            ),
        );
        assert!(track_ok.is_ok(), "{track_ok:?}");
        let via_err = parse_import_plan(
            &board,
            &src,
            &manifest,
            &ses_with_routes(
                "(wire (path F.Cu 2000 1005000 -500000 1095000 -500000))",
                &via_at(1050000, -500000),
            ),
        )
        .unwrap_err()
        .to_string();
        assert!(
            via_err.contains("violates a rule-area keep-out"),
            "{via_err}"
        );
    }
}
