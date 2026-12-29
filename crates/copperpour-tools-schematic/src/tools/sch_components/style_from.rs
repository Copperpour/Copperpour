//! Resolve a style donor on the saved sheet, then carry its fields to one target.

use super::deletion::ComponentDeleteTargetError;
use super::field_style::{FieldStyle, observe};
use super::properties::{FieldPlacement, TEXT_SIZE_MM, normalize_placement_rotation};
use super::readback::{ComponentTarget, component_target_from_source};
use crate::mcp::protocol::CallToolResult;
use crate::tools::{invalid_arg, malformed_file_refusal};
use copperpour_schematic_editor as cse;
use copperpour_sexp::parse_sexp;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) struct StyleSource {
    symbol: cse::Symbol,
    sheet: cse::sexp::SexpNode,
    unit_field: String,
}

pub(crate) fn style_source(
    path: &Path,
    saved: &str,
    args: &Value,
    edit_index: Option<usize>,
) -> Result<Option<StyleSource>, CallToolResult> {
    let Some(value) = args.get("style_from") else {
        return Ok(None);
    };
    let prefix = edit_index.map_or_else(String::new, |i| format!("edits[{i}]."));
    let reference = value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            invalid_arg(
                &format!("{prefix}style_from"),
                "expected a non-empty reference",
            )
        })?;
    let sheet = cse::sexp::parser::parse(saved)
        .map_err(|e| malformed_file_refusal(path, "Cannot read style_from", e.to_string()))?;
    let source = component_target_from_source(path, saved, reference)
        .map_err(ComponentDeleteTargetError::into_result)?;

    // A reused sheet can also name this reference in another symbol's
    // instance records, even though its displayed Reference differs.
    let mut candidates = source.uuids();
    let mut donor = None;
    for node in sheet.find_all("symbol") {
        let uuid = node.get_value("uuid").unwrap_or_default();
        if source.units.iter().any(|u| u.uuid == uuid) {
            donor = Some(node);
        } else if node
            .find_all("instances")
            .into_iter()
            .flat_map(|i| i.find_all("project"))
            .flat_map(|p| p.find_all("path"))
            .any(|p| p.get_value("reference") == Some(reference))
        {
            candidates.push(uuid.to_owned());
        }
    }
    if candidates.len() > 1 {
        return Err(ComponentDeleteTargetError::Ambiguous {
            target: format!("style_from {reference}"),
            candidates,
        }
        .into_result());
    }
    let node = donor.ok_or_else(|| {
        ComponentDeleteTargetError::stale(path, format!("cannot read style_from {reference}"))
            .into_result()
    })?;
    check_at(path, node.find("at"), reference)?;
    let symbol = cse::Symbol::from_sexp(node)
        .map_err(|e| malformed_file_refusal(path, "Cannot read style_from", e.to_string()))?;
    let instances = symbol.instance_paths();
    // One record in each project sharing the sheet is still one instance; the
    // target's own check proved that those projects place it.
    let projects: std::collections::BTreeSet<_> =
        instances.iter().map(|(project, _)| project).collect();
    if instances.len() > projects.len() {
        return Err(ComponentDeleteTargetError::Ambiguous {
            target: format!("style_from {reference} sheet instances"),
            candidates: instances
                .iter()
                .map(|(project, path)| format!("{project}:{path}"))
                .collect(),
        }
        .into_result());
    }
    Ok(Some(StyleSource {
        symbol,
        sheet,
        unit_field: format!("{prefix}unit"),
    }))
}

// The editor treats an unreadable angle as absent and drops it on move.
// Check the original tokens while omitted rotation and bad rotation differ.
fn check_at(
    path: &Path,
    at: Option<&cse::sexp::SexpNode>,
    name: &str,
) -> Result<(), CallToolResult> {
    let values = at.map_or(&[][..], |at| at.args());
    if !(2..=3).contains(&values.len())
        || !values.iter().all(|n| {
            n.text()
                .and_then(|v| v.parse::<f64>().ok())
                .is_some_and(f64::is_finite)
        })
    {
        return Err(malformed_file_refusal(
            path,
            "Cannot read style_from",
            format!("invalid placement for '{name}': expected finite x, y and optional rotation"),
        ));
    }
    Ok(())
}

pub(super) fn copied_placements(
    path: &Path,
    source: StyleSource,
    target: &ComponentTarget,
    unit: Option<u32>,
) -> Result<BTreeMap<String, FieldPlacement>, CallToolResult> {
    let to = match unit {
        Some(wanted) => target
            .units
            .iter()
            .find(|u| u.unit == wanted)
            .ok_or_else(|| {
                invalid_arg(
                    &source.unit_field,
                    format!("'{}' has no placed unit {wanted}", target.reference),
                )
            })?,
        None => match target.units.as_slice() {
            [only] => only,
            _ => {
                return Err(invalid_arg(
                    &source.unit_field,
                    format!("style_from needs a target unit for '{}'", target.reference),
                ));
            }
        },
    };
    let target_at = source
        .sheet
        .find_all("symbol")
        .into_iter()
        .find(|node| node.get_value("uuid") == Some(to.uuid.as_str()))
        .and_then(|node| node.find("at"));
    check_at(path, target_at, &target.reference)?;

    // Work on a detached symbol. The editor already knows how a mirrored
    // body carries field offsets and leaves stored text angles relative.
    let mut source = source.symbol;
    source
        .properties
        .retain(|p| to.fields.contains_key(&p.name));
    for property in &source.properties {
        check_at(
            path,
            property.sub_nodes.iter().find(|n| n.tag() == Some("at")),
            &property.name,
        )?;
    }
    source.set_rotation(to.rotation);
    source.set_mirror(to.mirror.as_deref());
    source.move_to(to.x, to.y);

    let mut copied = BTreeMap::new();
    for property in &source.properties {
        let malformed = || {
            malformed_file_refusal(
                path,
                "Cannot read style_from",
                format!(
                    "invalid '{}' field on source {}",
                    property.name, source.uuid
                ),
            )
        };
        let node =
            parse_sexp(&cse::sexp::writer::write(&property.to_sexp())).map_err(|_| malformed())?;
        let (x, y, angle) = copperpour_sexp::schematic::parse_at(&node).ok_or_else(malformed)?;
        let effects = node.find("effects");
        if let Some(size) = effects
            .and_then(|e| e.find("font"))
            .and_then(|f| f.find("size"))
            && !size.finite_pair().is_some_and(|(height, width)| {
                TEXT_SIZE_MM.contains(&height) && TEXT_SIZE_MM.contains(&width)
            })
        {
            return Err(malformed_file_refusal(
                path,
                "Cannot read style_from",
                format!(
                    "invalid text size for '{}': expected two dimensions from 0.001 to 250 mm",
                    property.name
                ),
            ));
        }
        let style = observe(effects);
        copied.insert(
            property.name.clone(),
            FieldPlacement {
                x: Some(x),
                y: Some(y),
                rotation: Some(normalize_placement_rotation(angle)),
                hide: None,
                style: FieldStyle {
                    size: Some(style.height),
                    width: Some(style.width),
                    horizontal: Some(style.horizontal),
                    vertical: Some(style.vertical),
                    bold: Some(style.bold),
                    italic: Some(style.italic),
                },
            },
        );
    }
    Ok(copied)
}

impl FieldPlacement {
    pub(super) fn inherit(&mut self, from: Self) {
        self.x = self.x.or(from.x);
        self.y = self.y.or(from.y);
        self.rotation = self.rotation.or(from.rotation);
        let style = &mut self.style;
        // An explicit size sets both dimensions unless width is given too.
        style.width = style.width.or(style.size).or(from.style.width);
        style.size = style.size.or(from.style.size);
        style.horizontal = style.horizontal.or(from.style.horizontal);
        style.vertical = style.vertical.or(from.style.vertical);
        style.bold = style.bold.or(from.style.bold);
        style.italic = style.italic.or(from.style.italic);
    }
}
