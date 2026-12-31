use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::footprint_field_placements::FieldPlacement;
use crate::tools::solder_margins::{self, Margin, Setting};
use crate::tools::{ToolContext, ToolDef, invalid_arg};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, edits_as_written_into, find_block_with_leading_whitespace,
    find_direct_child_blocks, quote_string, write_atomic_if_unchanged,
};
use serde_json::json;
use std::path::Path;

const SUPPORTED_ATTRIBUTES: &[&str] = &[
    "smd",
    "through_hole",
    "board_only",
    "exclude_from_pos_files",
    "exclude_from_bom",
    "allow_missing_courtyard",
    "dnp",
    "allow_soldermask_bridges",
];

pub fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_footprint_metadata",
        "Atomically replace a footprint's description, tags, supported attributes, Value text, \
         its own solder mask and paste margins, or its net-tie pad groups, and move, turn, hide, \
         re-layer, resize or restyle its fields (field_placements), while preserving pads, \
         graphics, properties, groups, and models. Reports each changed field's previous and \
         current value, and warns when attributes drop the footprint type (smd/through_hole) or \
         an attribute it does not accept.",
        json!({
            "type": "object",
            "properties": {
                "footprint_path": {
                    "type": "string",
                    "description": "Path to an existing .kicad_mod footprint file"
                },
                "description": {
                    "type": "string",
                    "description": "Replacement footprint description"
                },
                "tags": {
                    "type": "array",
                    "description": "Replacement search tags; an empty array removes the tags block",
                    "items": { "type": "string" }
                },
                "attributes": {
                    "type": "array",
                    "description": "Replacement KiCad footprint attributes, including the type (smd or through_hole) if it should stay; an empty array removes the attr block",
                    "items": {
                        "type": "string",
                        "enum": SUPPORTED_ATTRIBUTES
                    }
                },
                "value": {
                    "type": "string",
                    "description": "Replacement text of the footprint's Value field. Only the text changes; its position, layer, effects and UUID are kept. A footprint without a Value is refused"
                },
                "solder_mask_margin": Margin::Mask.schema("footprint"),
                "solder_paste_margin": Margin::Paste.schema("footprint"),
                "solder_paste_margin_ratio": Margin::PasteRatio.schema("footprint"),
                "net_tie_pad_groups": {
                    "type": "array",
                    "description": "Replacement net-tie pad groups, each the numbers of the pads one net tie joins, separated by commas, such as \"1, 2\"; copper graphics may then join those pads. Each pad number is trimmed and the numbers joined with \", \", as KiCad's own net ties hold them; the groups are then checked as placement and the library refresh check them, so every pad must be in the footprint, and in one group only. An empty array removes the net_tie_pad_groups block; a footprint of format 20220815 or older that is a net tie by its \"net tie\" tags needs upgrade_library first",
                    "items": { "type": "string" }
                },
                "field_placements": super::footprint_field_placements::schema()
            },
            "required": ["footprint_path"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_set_footprint_metadata(args, ctx).await }
    )
}

#[derive(Debug, Clone, PartialEq)]
struct MetadataUpdate {
    description: Option<String>,
    tags: Option<Vec<String>>,
    attributes: Option<Vec<String>>,
    /// The Value field's new text.
    value: Option<String>,
    /// The footprint's own margins to set, in KiCad's order.
    margins: Vec<(Margin, Setting)>,
    /// Net-tie pad groups, each joined with ", " as KiCad writes it.
    net_tie_pad_groups: Option<Vec<String>>,
    /// Fields to place, in name order (#1080).
    field_placements: Vec<(String, FieldPlacement)>,
}

#[derive(Debug, Clone, PartialEq)]
struct MetadataError {
    field: String,
    reason: String,
}

#[derive(Debug, Clone, PartialEq)]
struct PreparedMutation {
    replacement: String,
    changed_fields: Vec<&'static str>,
    /// `{field: {"previous": …, "current": …}}` for each changed field.
    changes: serde_json::Map<String, serde_json::Value>,
    /// `{field: {"previous": placement, "current": placement}}` for each
    /// field `field_placements` names, changed or not.
    placements: serde_json::Map<String, serde_json::Value>,
    warnings: Vec<String>,
}

/// The attributes that set a footprint's type. With neither, KiCad types it
/// as unspecified.
const TYPE_ATTRIBUTES: &[&str] = &["smd", "through_hole"];

async fn handle_set_footprint_metadata<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let Some(path) = args["footprint_path"]
        .as_str()
        .map(std::path::PathBuf::from)
    else {
        return Ok(invalid_arg("footprint_path", "missing or not a string"));
    };
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_mod") {
        return Ok(invalid_arg("footprint_path", "must end in .kicad_mod"));
    }
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Footprint file not found: {}", path.display()),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Ok(invalid_arg("footprint_path", "must name a regular file"));
    }

    let update = match parse_update(args) {
        Ok(update) => update,
        Err(error) => return Ok(invalid_arg(&error.field, error.reason)),
    };
    let source =
        match super::read_file_or_refusal(&path, "Footprint file", "Cannot read footprint file")? {
            Ok(source) => source,
            Err(refusal) => return Ok(refusal),
        };
    let prepared = match prepare_mutation(&source, &update) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(invalid_arg(&error.field, error.reason)),
    };
    if let Err(error) = persist_replacement(&path, &source, &prepared.replacement) {
        return match error {
            copperpour_sexp::SexpError::Conflict { .. } => Ok(conflict_result(&path)),
            other => Err(other.into()),
        };
    }

    Ok(CallToolResult::json(&json!({
        "success": true,
        "footprint_path": path.display().to_string(),
        "changed_fields": prepared.changed_fields,
        "changes": prepared.changes,
        "field_placements": prepared.placements,
        "warnings": prepared.warnings
    })))
}

fn parse_update(args: &serde_json::Value) -> Result<MetadataUpdate, MetadataError> {
    let description = optional_string(args, "description")?;
    let tags = optional_string_array(args, "tags")?;
    if let Some(tags) = &tags
        && tags.iter().any(|tag| tag.is_empty())
    {
        return Err(invalid("tags", "tag strings must not be empty"));
    }
    let attributes = optional_string_array(args, "attributes")?;
    if let Some(attributes) = &attributes
        && let Some(attribute) = attributes
            .iter()
            .find(|attribute| !SUPPORTED_ATTRIBUTES.contains(&attribute.as_str()))
    {
        return Err(invalid(
            "attributes",
            format!("unsupported footprint attribute '{attribute}'"),
        ));
    }
    let value = optional_string(args, "value")?;
    let margins = solder_margins::requested(args)
        .map_err(|refusal| invalid(refusal.field, refusal.reason))?;
    // KiCad reads a group as the pad numbers between its commas, trimmed
    // (`MapPadNumbersToNetTieGroups`), and writes them joined with ", ".
    let net_tie_pad_groups = optional_string_array(args, "net_tie_pad_groups")?.map(|groups| {
        groups
            .iter()
            .map(|group| {
                group
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect::<Vec<_>>()
    });
    let field_placements = super::footprint_field_placements::parse(args)
        .map_err(|(field, reason)| invalid(&field, reason))?;
    if description.is_none()
        && tags.is_none()
        && attributes.is_none()
        && value.is_none()
        && margins.is_empty()
        && net_tie_pad_groups.is_none()
        && field_placements.is_empty()
    {
        return Err(invalid(
            "metadata",
            "at least one of description, tags, attributes, value, solder_mask_margin, \
             solder_paste_margin, solder_paste_margin_ratio, net_tie_pad_groups or \
             field_placements must be supplied",
        ));
    }
    Ok(MetadataUpdate {
        description,
        tags,
        attributes,
        value,
        margins,
        net_tie_pad_groups,
        field_placements,
    })
}

fn optional_string(args: &serde_json::Value, field: &str) -> Result<Option<String>, MetadataError> {
    match args.get(field) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(|value| Some(value.to_string()))
            .ok_or_else(|| invalid(field, "must be a string when supplied")),
    }
}

fn optional_string_array(
    args: &serde_json::Value,
    field: &str,
) -> Result<Option<Vec<String>>, MetadataError> {
    let Some(value) = args.get(field) else {
        return Ok(None);
    };
    let Some(values) = value.as_array() else {
        return Err(invalid(field, "must be an array of strings when supplied"));
    };
    values
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| invalid(field, "must contain only strings"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn prepare_mutation(
    source: &str,
    update: &MetadataUpdate,
) -> Result<PreparedMutation, MetadataError> {
    let root = crate::tools::parse_footprint(source)
        .map_err(|error| invalid("footprint_path", format!("invalid S-expression: {error}")))?;
    if root.head() != Some("footprint") {
        return Err(invalid(
            "footprint_path",
            crate::tools::footprint_root_reason(root.head()),
        ));
    }
    let file_version = solder_margins::file_version(&root);
    solder_margins::refuse_zero_in_older_file(file_version, &update.margins)
        .map_err(|refusal| invalid(refusal.field, refusal.reason))?;

    let mut description = None;
    let mut tags = None;
    let mut attributes = None;
    let mut insertion_anchor = None;
    let mut child_indent = None;
    for (start, end) in find_direct_child_blocks(source, "footprint") {
        let node = copperpour_sexp::parse_sexp(&source[start..end])
            .map_err(|_| invalid("footprint_path", "contains an invalid top-level item"))?;
        let Some(tag) = node.head() else {
            continue;
        };
        if child_indent.is_none() {
            child_indent = indent_before(source, start);
        }
        let target = match tag {
            "descr" => Some(&mut description),
            "tags" => Some(&mut tags),
            "attr" => Some(&mut attributes),
            _ => None,
        };
        if let Some(target) = target {
            if target.replace((start, end)).is_some() {
                return Err(invalid(
                    "footprint_path",
                    format!("contains duplicate top-level {tag} blocks"),
                ));
            }
        } else if insertion_anchor.is_none() && is_footprint_item(tag) {
            insertion_anchor = Some(start);
        }
    }

    let indent = child_indent.unwrap_or_else(|| "  ".to_string());
    let mut edits = Vec::new();
    let mut insertions = Vec::new();
    let mut changed_fields = Vec::new();
    apply_metadata_field(
        source,
        description,
        update
            .description
            .as_ref()
            .map(|value| format!("(descr {})", quote_string(value))),
        "description",
        &mut edits,
        &mut insertions,
        &mut changed_fields,
    )?;
    apply_metadata_field(
        source,
        tags,
        update.tags.as_ref().map(|values| {
            values
                .is_empty()
                .then(String::new)
                .unwrap_or_else(|| format!("(tags {})", quote_string(&values.join(" "))))
        }),
        "tags",
        &mut edits,
        &mut insertions,
        &mut changed_fields,
    )?;
    apply_metadata_field(
        source,
        attributes,
        update.attributes.as_ref().map(|values| {
            values
                .is_empty()
                .then(String::new)
                .unwrap_or_else(|| format!("(attr {})", values.join(" ")))
        }),
        "attributes",
        &mut edits,
        &mut insertions,
        &mut changed_fields,
    )?;
    // Only the Value's text is replaced, as KiCad's `FOOTPRINT::SetValue`
    // changes only the field's text (#713); the field is never created.
    if let Some(value) = &update.value {
        let Some((span, text)) = super::footprint_rename::value_span(source) else {
            return Err(invalid(
                "value",
                "the footprint has no Value field ((property \"Value\" …) or (fp_text value …)) \
                 to change",
            ));
        };
        if &text != value {
            edits.push(SexpEdit::replace(span.0, span.1, quote_string(value)));
            changed_fields.push("value");
        }
    }

    if !insertions.is_empty() {
        let root_end = crate::tools::footprint_span(source)
            .map(|range| range.1 - 1)
            .ok_or_else(|| invalid("footprint_path", "unbalanced footprint root"))?;
        let anchor = insertion_anchor.unwrap_or(root_end);
        let serialized = if insertion_anchor.is_some() {
            format!("{}\n{indent}", insertions.join(&format!("\n{indent}")))
        } else {
            format!("{indent}{}\n", insertions.join(&format!("\n{indent}")))
        };
        edits.push(SexpEdit::insert(anchor, serialized));
    }

    // New lines in the footprint's line ending (#1513).
    let mut replacement = apply_edits(source.to_string(), edits_as_written_into(edits, source));
    // The margins go in a second pass, placed among the children as written so far.
    for (margin, setting) in &update.margins {
        replacement = solder_margins::set_footprint_margin(replacement, *margin, setting);
    }
    if let Some(groups) = &update.net_tie_pad_groups {
        let clause = (!groups.is_empty()).then(|| {
            let quoted: Vec<String> = groups.iter().map(|group| quote_string(group)).collect();
            format!("(net_tie_pad_groups {})", quoted.join(" "))
        });
        replacement = set_net_tie_pad_groups(replacement, clause);
    }
    // Fields last, on the footprint as written so far (#1080).
    let (placed, placements) =
        super::footprint_field_placements::apply(&replacement, &update.field_placements)
            .map_err(|(field, reason)| invalid(&field, reason))?;
    if placed != replacement {
        changed_fields.push("field_placements");
    }
    replacement = placed;
    let parsed = crate::tools::parse_footprint(&replacement)
        .map_err(|error| invalid("metadata", format!("replacement does not parse: {error}")))?;
    if parsed.head() != Some("footprint") {
        return Err(invalid(
            "metadata",
            "replacement changed the footprint root",
        ));
    }
    // What placement and the library refresh refuse is refused here.
    if update.net_tie_pad_groups.is_some() {
        crate::tools::library_footprint::net_ties(&parsed)
            .map_err(|error| invalid("net_tie_pad_groups", error.to_string()))?;
    }

    // Both sides read the same way, `current` off the replacement itself.
    let (before, after) = (
        metadata_values(&root, source),
        metadata_values(&parsed, &replacement),
    );
    let mut changes = serde_json::Map::new();
    for (field, previous, current) in [
        (
            "description",
            json!(before.description),
            json!(after.description),
        ),
        ("tags", json!(before.tags), json!(after.tags)),
        (
            "attributes",
            json!(before.attributes),
            json!(after.attributes),
        ),
        ("value", json!(before.value), json!(after.value)),
    ] {
        if changed_fields.contains(&field) {
            changes.insert(
                field.to_string(),
                json!({ "previous": previous, "current": current }),
            );
        }
    }
    for (margin, _) in &update.margins {
        let tokens = margin.footprint_tokens();
        let written = |node: &copperpour_sexp::SexpNode| -> Vec<String> {
            node.children()
                .unwrap_or(&[])
                .iter()
                .filter(|child| child.head().is_some_and(|head| tokens.contains(&head)))
                .map(|child| format!("{child:?}"))
                .collect()
        };
        if written(&root) != written(&parsed) {
            changed_fields.push(margin.name());
            changes.insert(
                margin.name().to_string(),
                json!({
                    "previous": solder_margins::read(&root, *margin, tokens, file_version),
                    "current": solder_margins::read(&parsed, *margin, tokens, file_version),
                }),
            );
        }
    }
    let (previous, current) = (net_tie_pad_groups(&root), net_tie_pad_groups(&parsed));
    if previous != current {
        changed_fields.push("net_tie_pad_groups");
        changes.insert(
            "net_tie_pad_groups".to_string(),
            json!({ "previous": previous, "current": current }),
        );
    }
    // Untouched attributes read the same on both sides, so they warn nothing.
    let warnings = attribute_warnings(&before.attributes, &after.attributes);

    Ok(PreparedMutation {
        replacement,
        changed_fields,
        changes,
        placements,
        warnings,
    })
}

/// The footprint children KiCad writes before its net-tie pad groups
/// (`PCB_IO_KICAD_SEXPR::format( const FOOTPRINT* )`, 10.0.8).
const BEFORE_NET_TIE_PAD_GROUPS: &[&str] = &[
    "solder_mask_margin",
    "solder_paste_margin",
    "solder_paste_margin_ratio",
    "solder_paste_ratio",
    "clearance",
    "zone_connect",
    "attr",
    "stackup",
    "private_layers",
];

/// Set the footprint's `(net_tie_pad_groups …)` clause, or remove it for
/// `None`, where KiCad writes it: after `attr` and `private_layers`, before
/// `duplicate_pad_numbers_are_jumpers` and the items.
fn set_net_tie_pad_groups(source: String, clause: Option<String>) -> String {
    let comes_before = |head: &str| {
        solder_margins::BEFORE_FOOTPRINT_MARGINS.contains(&head)
            || BEFORE_NET_TIE_PAD_GROUPS.contains(&head)
    };
    solder_margins::set_footprint_child(source, &["net_tie_pad_groups"], comes_before, clause)
}

/// The groups of a footprint's `(net_tie_pad_groups …)` clauses, as written.
pub(crate) fn net_tie_pad_groups(root: &copperpour_sexp::SexpNode) -> Vec<String> {
    root.find_all("net_tie_pad_groups")
        .into_iter()
        .flat_map(|clause| clause.children().unwrap_or_default().iter().skip(1))
        .filter_map(copperpour_sexp::SexpNode::as_str)
        .map(str::to_string)
        .collect()
}

/// The attributes of a footprint's `(attr …)` clause, as written.
pub(crate) fn attributes(root: &copperpour_sexp::SexpNode) -> Vec<String> {
    root.find("attr")
        .and_then(|clause| clause.children())
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(copperpour_sexp::SexpNode::as_str)
        .map(str::to_string)
        .collect()
}

/// A footprint's metadata as the response reports it: an absent block reads
/// as null or empty.
struct MetadataValues {
    description: Option<String>,
    tags: Vec<String>,
    attributes: Vec<String>,
    value: Option<String>,
}

fn metadata_values(root: &copperpour_sexp::SexpNode, source: &str) -> MetadataValues {
    let words = |tag: &str| -> Vec<String> {
        root.find(tag)
            .and_then(|node| node.children())
            .map(|words| {
                words[1..]
                    .iter()
                    .filter_map(|word| word.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let descr = words("descr");
    MetadataValues {
        description: (!descr.is_empty()).then(|| descr.join(" ")),
        tags: words("tags")
            .join(" ")
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        attributes: attributes(root),
        value: super::footprint_rename::value_span(source).map(|(_, text)| text),
    }
}

/// What an attribute replacement dropped without the caller saying so: the
/// footprint type, and attributes this tool has no way to write back (#895).
fn attribute_warnings(previous: &[String], current: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    let is_type = |attribute: &&String| TYPE_ATTRIBUTES.contains(&attribute.as_str());
    let dropped: Vec<&str> = previous
        .iter()
        .filter(is_type)
        .map(String::as_str)
        .collect();
    if !dropped.is_empty() && !current.iter().any(|a| is_type(&a)) {
        warnings.push(format!(
            "attributes no longer include '{}', so KiCad types the footprint as unspecified; \
             include it to keep the footprint type",
            dropped.join("', '")
        ));
    }
    let mut unsupported: Vec<&String> = Vec::new();
    for attribute in previous {
        if !SUPPORTED_ATTRIBUTES.contains(&attribute.as_str())
            && !current.contains(attribute)
            && !unsupported.contains(&attribute)
        {
            unsupported.push(attribute);
            warnings.push(format!(
                "attributes dropped '{attribute}', which the attributes argument does not accept"
            ));
        }
    }
    warnings
}

#[allow(clippy::too_many_arguments)]
fn apply_metadata_field(
    source: &str,
    existing: Option<(usize, usize)>,
    replacement: Option<String>,
    field: &'static str,
    edits: &mut Vec<SexpEdit>,
    insertions: &mut Vec<String>,
    changed_fields: &mut Vec<&'static str>,
) -> Result<(), MetadataError> {
    let Some(replacement) = replacement else {
        return Ok(());
    };
    match (existing, replacement.is_empty()) {
        (Some((start, _)), true) => {
            let range = find_block_with_leading_whitespace(source, start)
                .ok_or_else(|| invalid("footprint_path", "contains unbalanced metadata"))?;
            edits.push(SexpEdit::delete(range.0, range.1));
            changed_fields.push(field);
        }
        (Some((start, end)), false) if source[start..end] != replacement => {
            edits.push(SexpEdit::replace(start, end, replacement));
            changed_fields.push(field);
        }
        (None, false) => {
            insertions.push(replacement);
            changed_fields.push(field);
        }
        _ => {}
    }
    Ok(())
}

fn is_footprint_item(tag: &str) -> bool {
    tag.starts_with("fp_")
        || matches!(
            tag,
            "property" | "pad" | "zone" | "group" | "model" | "embedded_fonts"
        )
}

pub fn indent_before(source: &str, offset: usize) -> Option<String> {
    let line_start = source[..offset]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let indent = &source[line_start..offset];
    indent
        .chars()
        .all(|character| matches!(character, ' ' | '\t'))
        .then(|| indent.to_string())
}

fn invalid(field: &str, reason: impl Into<String>) -> MetadataError {
    MetadataError {
        field: field.to_string(),
        reason: reason.into(),
    }
}

fn conflict_result(path: &Path) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        "Footprint metadata was not changed because the file changed after it was read",
    )
}

fn persist_replacement(
    path: &Path,
    expected: &str,
    replacement: &str,
) -> Result<(), copperpour_sexp::SexpError> {
    write_atomic_if_unchanged(path, expected, replacement)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::tools::ServerConfig;
    use serde_json::json;

    const BARE_FOOTPRINT: &str = r#"(footprint "Socket"
  (version 20240108)
  (generator "pcbnew")
  (layer "F.Cu")
  (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask"))
  (model "../models/keep.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 0)))
)
"#;

    const METADATA_FOOTPRINT: &str = r#"(footprint "Socket"
  (version 20240108)
  (generator "pcbnew")
  (layer "F.Cu")
  (descr "old description")
  (tags "old tags")
  (attr through_hole exclude_from_bom)
  (fp_line (start 0 0) (end 1 1) (stroke (width 0.1) (type default)) (layer "F.SilkS"))
  (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask"))
  (model "../models/keep.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 0)))
)
"#;

    use copperpour_tool_api::test_support::test_ctx;

    fn result_text(result: &crate::mcp::protocol::CallToolResult) -> String {
        copperpour_tool_api::test_support::result_text(result).to_owned()
    }

    #[test]
    fn schema_requires_a_path_and_exposes_all_metadata_fields() {
        let metadata_tool = tool::<crate::tools::Standalone>();
        assert_eq!(metadata_tool.name, "set_footprint_metadata");
        assert_eq!(
            metadata_tool.input_schema["required"],
            json!(["footprint_path"])
        );
        assert_eq!(
            metadata_tool.input_schema["properties"]["description"]["type"],
            "string"
        );
        assert_eq!(
            metadata_tool.input_schema["properties"]["tags"]["items"]["type"],
            "string"
        );
        assert_eq!(
            metadata_tool.input_schema["properties"]["attributes"]["items"]["enum"],
            json!([
                "smd",
                "through_hole",
                "board_only",
                "exclude_from_pos_files",
                "exclude_from_bom",
                "allow_missing_courtyard",
                "dnp",
                "allow_soldermask_bridges"
            ])
        );
    }

    #[test]
    fn inserts_absent_metadata_before_footprint_items_and_escapes_strings() {
        let update = parse_update(&json!({
            "description": "socket \"quoted\" \\ path",
            "tags": ["keyboard", "hot_swap"],
            "attributes": ["exclude_from_pos_files"]
        }))
        .unwrap();

        let prepared = prepare_mutation(BARE_FOOTPRINT, &update).unwrap();

        assert_eq!(
            prepared.changed_fields,
            vec!["description", "tags", "attributes"]
        );
        assert!(
            prepared
                .replacement
                .contains(r#"(descr "socket \"quoted\" \\ path")"#)
        );
        assert!(
            prepared
                .replacement
                .contains(r#"(tags "keyboard hot_swap")"#)
        );
        assert!(
            prepared
                .replacement
                .contains("(attr exclude_from_pos_files)")
        );
        assert!(
            prepared.replacement.find("(attr ").unwrap()
                < prepared.replacement.find("(pad \"1\"").unwrap()
        );
        assert!(
            prepared
                .replacement
                .contains("(model \"../models/keep.step\"")
        );
        copperpour_sexp::parse_sexp(&prepared.replacement).unwrap();
    }

    #[test]
    fn replaces_only_supplied_metadata_and_preserves_every_other_block() {
        let update = parse_update(&json!({
            "attributes": ["exclude_from_pos_files"]
        }))
        .unwrap();

        let prepared = prepare_mutation(METADATA_FOOTPRINT, &update).unwrap();

        assert_eq!(prepared.changed_fields, vec!["attributes"]);
        assert!(prepared.replacement.contains("(descr \"old description\")"));
        assert!(prepared.replacement.contains("(tags \"old tags\")"));
        assert!(
            prepared
                .replacement
                .contains("(attr exclude_from_pos_files)")
        );
        assert!(!prepared.replacement.contains("exclude_from_bom"));
        assert!(
            prepared
                .replacement
                .contains("(fp_line (start 0 0) (end 1 1)")
        );
        assert!(prepared.replacement.contains("(pad \"1\" thru_hole circle"));
        assert!(
            prepared
                .replacement
                .contains("(model \"../models/keep.step\"")
        );
    }

    #[test]
    fn empty_tags_and_attributes_remove_only_their_blocks() {
        let update = parse_update(&json!({
            "tags": [],
            "attributes": []
        }))
        .unwrap();

        let prepared = prepare_mutation(METADATA_FOOTPRINT, &update).unwrap();

        assert_eq!(prepared.changed_fields, vec!["tags", "attributes"]);
        assert!(!prepared.replacement.contains("(tags "));
        assert!(!prepared.replacement.contains("(attr "));
        assert!(prepared.replacement.contains("(descr \"old description\")"));
        assert!(prepared.replacement.contains("(pad \"1\" thru_hole circle"));
    }

    #[test]
    fn rejects_unsupported_attributes_and_an_all_omitted_update() {
        let unsupported = parse_update(&json!({
            "attributes": ["exclude_from_pos_files", "made_up"]
        }))
        .unwrap_err();
        assert_eq!(unsupported.field, "attributes");

        let omitted = parse_update(&json!({})).unwrap_err();
        assert_eq!(omitted.field, "metadata");
    }

    #[test]
    fn accepts_old_and_current_footprint_versions() {
        let update = parse_update(&json!({"description": "new"})).unwrap();
        for source in [
            BARE_FOOTPRINT,
            &BARE_FOOTPRINT.replace("20240108", "20221018"),
        ] {
            let prepared = prepare_mutation(source, &update).unwrap();
            assert!(prepared.replacement.contains("(descr \"new\")"));
            copperpour_sexp::parse_sexp(&prepared.replacement).unwrap();
        }
    }

    #[test]
    fn old_inline_header_accepts_replacements_plus_an_inserted_attribute() {
        let source = r#"(footprint "Socket" (version 20221018) (generator pcbnew)
  (layer "F.Cu")
  (descr "old description")
  (tags "old tags")
  (fp_text reference "REF**" (at 0 0) (layer "F.SilkS"))
  (pad "1" thru_hole circle (at 0 0) (size 2 2) (drill 1) (layers "*.Cu" "*.Mask"))
)
"#;
        let update = parse_update(&json!({
            "description": "new description",
            "tags": ["keyboard", "hot_swap"],
            "attributes": ["exclude_from_pos_files"]
        }))
        .unwrap();

        let prepared = prepare_mutation(source, &update).unwrap();

        assert_eq!(prepared.replacement.matches("(footprint ").count(), 1);
        assert!(
            prepared
                .replacement
                .contains("(attr exclude_from_pos_files)")
        );
        copperpour_sexp::parse_sexp(&prepared.replacement).unwrap();
    }

    #[tokio::test]
    async fn handler_updates_metadata_with_a_revision_aware_atomic_write() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Socket.kicad_mod");
        std::fs::write(&path, BARE_FOOTPRINT).unwrap();

        let result = handle_set_footprint_metadata(
            &json!({
                "footprint_path": path,
                "attributes": ["exclude_from_pos_files"]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(body["changed_fields"], json!(["attributes"]));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("(attr exclude_from_pos_files)")
        );
    }

    #[test]
    fn stale_source_is_rejected_without_overwriting_the_newer_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Socket.kicad_mod");
        std::fs::write(&path, BARE_FOOTPRINT).unwrap();
        let update = parse_update(&json!({"description": "prepared"})).unwrap();
        let prepared = prepare_mutation(BARE_FOOTPRINT, &update).unwrap();

        let newer = BARE_FOOTPRINT.replace("(layer \"F.Cu\")", "(layer \"B.Cu\")");
        std::fs::write(&path, &newer).unwrap();

        let error = persist_replacement(&path, BARE_FOOTPRINT, &prepared.replacement)
            .expect_err("a stale expected source must conflict");
        assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
    }

    /// #895 through `tools/call`, on stock KiCad 10.0.6 footprints. KiCad's
    /// own reading of each result, from `pcbnew.FootprintLoad`, is in
    /// `tests/fixtures/footprint_attributes_kicad10.README.md`.
    async fn served(
        fixture: &str,
        mut arguments: serde_json::Value,
    ) -> (serde_json::Value, String) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(fixture);
        std::fs::copy(crate::test_support::core_fixture(fixture), &path).unwrap();
        arguments["footprint_path"] = json!(path.display().to_string());
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 895, "method": "tools/call",
                "params": { "name": "set_footprint_metadata", "arguments": arguments }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert_ne!(result["isError"], json!(true), "{result}");
        let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        (body, std::fs::read_to_string(&path).unwrap())
    }

    const C_0603: &str = "c_0603_1608metric_kicad10.kicad_mod";
    const SOLDER_JUMPER: &str = "solder_jumper_open_kicad10.kicad_mod";

    #[tokio::test]
    async fn dropping_the_footprint_type_is_reported_and_warned() {
        let (body, written) = served(C_0603, json!({ "attributes": ["exclude_from_bom"] })).await;
        assert_eq!(
            body["changes"],
            json!({ "attributes": { "previous": ["smd"], "current": ["exclude_from_bom"] } })
        );
        assert_eq!(
            body["warnings"],
            json!([
                "attributes no longer include 'smd', so KiCad types the footprint as \
                    unspecified; include it to keep the footprint type"
            ])
        );
        assert!(
            written.contains("(attr exclude_from_bom)"),
            "the write is unchanged"
        );
    }

    #[tokio::test]
    async fn keeping_the_footprint_type_warns_nothing() {
        let (body, _) = served(C_0603, json!({ "attributes": ["smd", "exclude_from_bom"] })).await;
        assert_eq!(
            body["changes"]["attributes"],
            json!({ "previous": ["smd"], "current": ["smd", "exclude_from_bom"] })
        );
        assert_eq!(body["warnings"], json!([]));
    }

    #[tokio::test]
    async fn an_attributes_edit_keeps_solder_mask_bridges_when_listed() {
        let (body, written) = served(
            SOLDER_JUMPER,
            json!({ "attributes": ["exclude_from_bom", "allow_soldermask_bridges"] }),
        )
        .await;
        assert!(written.contains("(attr exclude_from_bom allow_soldermask_bridges)"));
        assert_eq!(
            body["changes"]["attributes"],
            json!({
                "previous": [
                    "exclude_from_pos_files",
                    "exclude_from_bom",
                    "allow_soldermask_bridges"
                ],
                "current": ["exclude_from_bom", "allow_soldermask_bridges"]
            })
        );
        assert_eq!(body["warnings"], json!([]));
    }

    #[tokio::test]
    async fn leaving_out_solder_mask_bridges_drops_it_without_warning() {
        let (body, written) = served(
            SOLDER_JUMPER,
            json!({ "attributes": ["exclude_from_pos_files", "exclude_from_bom"] }),
        )
        .await;
        assert!(written.contains("(attr exclude_from_pos_files exclude_from_bom)"));
        assert_eq!(
            body["changes"]["attributes"]["previous"],
            json!([
                "exclude_from_pos_files",
                "exclude_from_bom",
                "allow_soldermask_bridges"
            ])
        );
        assert_eq!(body["warnings"], json!([]), "the caller left it out");
    }

    #[tokio::test]
    async fn description_and_tags_report_previous_and_current_values() {
        let (body, _) = served(
            SOLDER_JUMPER,
            json!({ "description": "open jumper", "tags": ["jumper"], "attributes": [
                "exclude_from_pos_files", "exclude_from_bom"
            ] }),
        )
        .await;
        assert_eq!(
            body["changes"]["description"],
            json!({
                "previous": "SMD Solder Jumper, 1x1.5mm Pads, 0.3mm gap, open",
                "current": "open jumper"
            })
        );
        assert_eq!(
            body["changes"]["tags"],
            json!({ "previous": ["solder", "jumper", "open"], "current": ["jumper"] })
        );
    }

    #[tokio::test]
    async fn an_unchanged_field_is_not_reported() {
        let (body, _) = served(C_0603, json!({ "attributes": ["smd"], "tags": ["c"] })).await;
        assert_eq!(body["changed_fields"], json!(["tags"]));
        assert_eq!(
            body["changes"],
            json!({ "tags": { "previous": ["capacitor"], "current": ["c"] } })
        );
        assert_eq!(body["warnings"], json!([]));
    }

    #[tokio::test]
    async fn a_description_edit_on_an_smd_footprint_warns_nothing() {
        let (body, _) = served(C_0603, json!({ "description": "cap" })).await;
        assert_eq!(body["changes"].as_object().unwrap().len(), 1, "{body}");
        assert_eq!(body["changes"]["description"]["current"], "cap");
        assert_eq!(body["warnings"], json!([]), "attributes were not touched");
    }

    #[tokio::test]
    async fn current_is_read_back_from_what_was_written() {
        // KiCad stores tags as one space-separated string, so "two words" is two tags.
        let (body, written) = served(C_0603, json!({ "tags": ["two words"] })).await;
        assert!(written.contains("(tags \"two words\")"));
        assert_eq!(body["changes"]["tags"]["current"], json!(["two", "words"]));
    }

    #[test]
    fn previous_tags_keep_every_atom_of_a_legacy_block() {
        let source = METADATA_FOOTPRINT.replace("(tags \"old tags\")", "(tags cap smd 0603)");
        let update = parse_update(&json!({ "tags": ["cap"] })).unwrap();
        let prepared = prepare_mutation(&source, &update).unwrap();
        assert_eq!(
            prepared.changes["tags"],
            json!({ "previous": ["cap", "smd", "0603"], "current": ["cap"] })
        );
    }

    #[test]
    fn an_unaccepted_attribute_is_warned_once() {
        let previous = ["virtual".to_string(), "virtual".to_string()];
        assert_eq!(
            attribute_warnings(&previous, &[]),
            ["attributes dropped 'virtual', which the attributes argument does not accept"]
        );
    }

    #[tokio::test]
    async fn a_description_edit_keeps_solder_mask_bridges_without_warning() {
        let (body, written) = served(SOLDER_JUMPER, json!({ "description": "open jumper" })).await;
        assert!(written.contains("allow_soldermask_bridges"));
        assert_eq!(body["warnings"], json!([]), "nothing was dropped");
    }

    // KiCad 10.0.8 wrote each of these from the stock Winbond USON-8; provenance
    // in tests/fixtures/solder_margins_kicad10.README.md.
    const MARGINS_NONE: &str = "solder_margins_none_kicad10.kicad_mod";
    const MARGINS_NONE_TEXT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/solder_margins_none_kicad10.kicad_mod"
    );
    const MARGINS_FOOTPRINT: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/solder_margins_footprint_kicad10.kicad_mod"
    );
    const MARGINS_FOOTPRINT_ZERO: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/solder_margins_footprint_zero_kicad10.kicad_mod"
    );

    #[tokio::test]
    async fn footprint_margins_are_written_as_kicad_writes_them() {
        let (body, written) = served(
            MARGINS_NONE,
            json!({
                "solder_mask_margin": 0.05,
                "solder_paste_margin": -0.03,
                "solder_paste_margin_ratio": -0.1
            }),
        )
        .await;
        assert_eq!(
            without_uuids(&written),
            without_uuids(MARGINS_FOOTPRINT),
            "the margins go where KiCad writes them, and nothing else changes"
        );
        assert_eq!(
            body["changed_fields"],
            json!([
                "solder_mask_margin",
                "solder_paste_margin",
                "solder_paste_margin_ratio"
            ])
        );
        assert_eq!(
            body["changes"],
            json!({
                "solder_mask_margin": { "previous": "inherited", "current": 0.05 },
                "solder_paste_margin": { "previous": "inherited", "current": -0.03 },
                "solder_paste_margin_ratio": { "previous": "inherited", "current": -0.1 }
            })
        );
    }

    /// Since format 20240201 a 0 is an override like any other value; only
    /// "inherited" removes one.
    #[test]
    fn a_footprint_margin_of_zero_is_written_and_inherited_removes_it() {
        let zero = parse_update(&json!({
            "solder_mask_margin": 0,
            "solder_paste_margin": 0,
            "solder_paste_margin_ratio": 0
        }))
        .unwrap();
        let prepared = prepare_mutation(MARGINS_NONE_TEXT, &zero).unwrap();
        assert_eq!(
            without_uuids(&prepared.replacement),
            without_uuids(MARGINS_FOOTPRINT_ZERO)
        );
        assert_eq!(
            prepared.changes["solder_paste_margin_ratio"],
            json!({ "previous": "inherited", "current": 0.0 })
        );

        let inherited = parse_update(&json!({
            "solder_mask_margin": "inherited",
            "solder_paste_margin": "inherited",
            "solder_paste_margin_ratio": "inherited"
        }))
        .unwrap();
        for source in [MARGINS_FOOTPRINT, MARGINS_FOOTPRINT_ZERO] {
            let prepared = prepare_mutation(source, &inherited).unwrap();
            assert_eq!(
                without_uuids(&prepared.replacement),
                without_uuids(MARGINS_NONE_TEXT)
            );
            assert_eq!(prepared.changed_fields.len(), 3);
        }
        let prepared = prepare_mutation(MARGINS_NONE_TEXT, &inherited).unwrap();
        assert_eq!(prepared.replacement, MARGINS_NONE_TEXT);
        assert!(prepared.changed_fields.is_empty());
    }

    #[test]
    fn a_footprint_margin_goes_after_the_metadata_written_in_the_same_call() {
        let update = parse_update(&json!({
            "description": "socket",
            "attributes": ["through_hole"],
            "solder_mask_margin": 0.1
        }))
        .unwrap();
        let mut source = BARE_FOOTPRINT.replace("20240108", "20260206");
        let prepared = prepare_mutation(&source, &update).unwrap();
        let at = |token: &str| prepared.replacement.find(token).unwrap();
        assert!(at("(layer \"F.Cu\")") < at("(descr \"socket\")"));
        assert!(at("(descr \"socket\")") < at("(solder_mask_margin 0.1)"));
        assert!(at("(solder_mask_margin 0.1)") < at("(attr through_hole)"));
        assert!(at("(attr through_hole)") < at("(pad \"1\""));

        // A second call replaces it in place.
        source = prepared.replacement;
        let update = parse_update(&json!({ "solder_mask_margin": -0.02 })).unwrap();
        let prepared = prepare_mutation(&source, &update).unwrap();
        assert_eq!(
            prepared.replacement,
            source.replace("(solder_mask_margin 0.1)", "(solder_mask_margin -0.02)")
        );
        assert_eq!(
            prepared.changes["solder_mask_margin"],
            json!({ "previous": 0.1, "current": -0.02 })
        );
    }

    /// Up to format 20240201 KiCad reads a 0 as "inherited", so it cannot be
    /// written as an override there, and an existing 0 reads as inherited.
    #[tokio::test]
    async fn a_footprint_margin_of_zero_is_refused_in_an_older_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Socket.kicad_mod");
        let older = BARE_FOOTPRINT.replace(
            "(layer \"F.Cu\")",
            "(layer \"F.Cu\")\n  (solder_paste_margin 0)",
        );
        std::fs::write(&path, &older).unwrap();
        for field in [
            "solder_mask_margin",
            "solder_paste_margin",
            "solder_paste_margin_ratio",
        ] {
            let result = handle_set_footprint_metadata(
                &json!({ "footprint_path": path, field: 0 }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{field}");
            let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), older);
        }

        let update = parse_update(&json!({ "solder_paste_margin": -0.05 })).unwrap();
        let prepared = prepare_mutation(&older, &update).unwrap();
        assert_eq!(
            prepared.changes["solder_paste_margin"],
            json!({ "previous": "inherited", "current": -0.05 })
        );
    }

    #[tokio::test]
    async fn a_footprint_margin_that_is_not_a_number_is_refused_on_its_argument() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Socket.kicad_mod");
        std::fs::write(&path, BARE_FOOTPRINT).unwrap();
        for (field, value) in [
            ("solder_mask_margin", json!(null)),
            ("solder_paste_margin", json!("-0.1")),
            ("solder_paste_margin_ratio", json!("none")),
        ] {
            let result = handle_set_footprint_metadata(
                &json!({ "footprint_path": path, field: value }),
                &test_ctx(),
            )
            .await
            .unwrap();
            let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
            assert_eq!(body["error"]["field"], field, "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), BARE_FOOTPRINT);
        }
    }

    // KiCad 10.0.8 wrote both from the stock Hirose FH12-24S; the second is the
    // first after `SetValue( "FH12-24S" )`. Provenance in
    // tests/fixtures/rename_footprint_kicad10.README.md.
    const VALUE_SOURCE: &str = "rename_footprint_source_kicad10.kicad_mod";
    const VALUE_SET: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/rename_footprint_kept_source_kicad10.kicad_mod"
    );

    #[tokio::test]
    async fn a_value_is_written_as_kicad_sets_it() {
        let (body, written) = served(VALUE_SOURCE, json!({ "value": "FH12-24S" })).await;
        assert_eq!(
            without_uuids(&written),
            without_uuids(VALUE_SET),
            "only the Value's text changes, as KiCad's SetValue changes it"
        );
        assert_eq!(body["changed_fields"], json!(["value"]));
        assert_eq!(
            body["changes"],
            json!({
                "value": {
                    "previous": "Hirose_FH12-24S-0.5SH_1x24-1MP_P0.50mm_Horizontal",
                    "current": "FH12-24S"
                }
            })
        );
        assert_eq!(body["warnings"], json!([]));
    }

    #[test]
    fn an_older_fp_text_value_is_replaced_in_place() {
        let source = METADATA_FOOTPRINT.replace(
            "  (fp_line",
            "  (fp_text value \"Socket\" (at 0 2) (layer \"F.Fab\"))\n  (fp_line",
        );
        let update =
            parse_update(&json!({ "value": "Socket \"2\"", "description": "new" })).unwrap();
        let prepared = prepare_mutation(&source, &update).unwrap();
        assert_eq!(
            prepared.replacement,
            source
                .replace("(descr \"old description\")", "(descr \"new\")")
                .replace(
                    "(fp_text value \"Socket\"",
                    "(fp_text value \"Socket \\\"2\\\"\""
                ),
            "the text is escaped, and nothing else of the field changes"
        );
        assert_eq!(prepared.changed_fields, vec!["description", "value"]);
        assert_eq!(
            prepared.changes["value"],
            json!({ "previous": "Socket", "current": "Socket \"2\"" })
        );
    }

    #[test]
    fn an_unchanged_value_is_not_reported() {
        let source = include_str!(
            "../../../copperpour-core/tests/fixtures/rename_footprint_kept_source_kicad10.kicad_mod"
        );
        let update = parse_update(&json!({ "value": "FH12-24S" })).unwrap();
        let prepared = prepare_mutation(source, &update).unwrap();
        assert_eq!(prepared.replacement, source);
        assert!(prepared.changed_fields.is_empty());
        assert!(prepared.changes.is_empty());
    }

    #[tokio::test]
    async fn a_footprint_without_a_value_is_refused_without_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Socket.kicad_mod");
        std::fs::write(&path, BARE_FOOTPRINT).unwrap();
        let result = handle_set_footprint_metadata(
            &json!({ "footprint_path": path, "value": "Socket", "description": "kept out" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "value", "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), BARE_FOOTPRINT);
    }

    #[test]
    fn a_value_that_is_not_a_string_is_refused_on_its_argument() {
        for value in [json!(5), json!(null), json!(["FH12"])] {
            let error = parse_update(&json!({ "value": value })).unwrap_err();
            assert_eq!(error.field, "value");
        }
        assert_eq!(
            tool::<crate::tools::Standalone>().input_schema["properties"]["value"]["type"],
            "string"
        );
    }

    use solder_margins::without_uuids;

    // KiCad 10.0.8's stock net ties; provenance in
    // tests/fixtures/net_tie_kicad10.README.md.
    const NET_TIE_2: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/net_tie_2_smd_pad0.5mm_kicad10.kicad_mod"
    );
    const NET_TIE_3: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/net_tie_3_tht_pad0.3mm_kicad10.kicad_mod"
    );
    const NET_TIE_2_LINE: &str = "\t(net_tie_pad_groups \"1, 2\")\n";

    const NET_TIE_2_ATTR: &str =
        "\t(attr exclude_from_pos_files exclude_from_bom allow_missing_courtyard)\n";

    /// `tool` served on a footprint holding `source`: whether it refused,
    /// its body, and the file afterwards.
    async fn served_on(
        source: &str,
        tool: &str,
        mut arguments: serde_json::Value,
    ) -> (bool, serde_json::Value, String) {
        let (_dir, path) = crate::test_support::temp_file("NetTie.kicad_mod", source);
        arguments["footprint_path"] = json!(path.display().to_string());
        let (is_error, body, _) = crate::test_support::served_tool(tool, arguments).await;
        (is_error, body, std::fs::read_to_string(&path).unwrap())
    }

    #[tokio::test]
    async fn net_tie_pad_groups_are_written_as_kicad_writes_them() {
        let bare = NET_TIE_2.replace(NET_TIE_2_LINE, "");
        assert_ne!(bare, NET_TIE_2);
        let (_, info, _) = served_on(&bare, "get_footprint_info", json!({})).await;
        assert_eq!(info["net_tie_pad_groups"], json!([]), "{info}");

        // Each pad number trimmed and joined with ", ", as the stock net ties
        // hold them.
        let (is_error, body, written) = served_on(
            &bare,
            "set_footprint_metadata",
            json!({ "net_tie_pad_groups": [" 1,2 "] }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(written, NET_TIE_2, "after attr, as KiCad writes it");
        assert_eq!(body["changed_fields"], json!(["net_tie_pad_groups"]));
        assert_eq!(
            body["changes"],
            json!({ "net_tie_pad_groups": { "previous": [], "current": ["1, 2"] } })
        );

        let (_, info, _) = served_on(&written, "get_footprint_info", json!({})).await;
        assert_eq!(info["net_tie_pad_groups"], json!(["1, 2"]), "{info}");
    }

    #[test]
    fn without_attr_net_tie_pad_groups_follow_the_properties() {
        let without_attr = NET_TIE_2.replace(NET_TIE_2_ATTR, "");
        let update = parse_update(&json!({ "net_tie_pad_groups": ["1, 2"] })).unwrap();
        let prepared =
            prepare_mutation(&without_attr.replace(NET_TIE_2_LINE, ""), &update).unwrap();
        assert_eq!(prepared.replacement, without_attr);
    }

    #[tokio::test]
    async fn an_empty_net_tie_list_removes_the_block() {
        let (is_error, body, written) = served_on(
            NET_TIE_2,
            "set_footprint_metadata",
            json!({ "net_tie_pad_groups": [] }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(written, NET_TIE_2.replace(NET_TIE_2_LINE, ""));
        assert_eq!(
            body["changes"],
            json!({ "net_tie_pad_groups": { "previous": ["1, 2"], "current": [] } })
        );
    }

    #[test]
    fn net_tie_pad_groups_are_replaced_in_place_and_unchanged_ones_not_reported() {
        let update = parse_update(&json!({ "net_tie_pad_groups": ["1, 2", "3"] })).unwrap();
        let prepared = prepare_mutation(NET_TIE_3, &update).unwrap();
        assert_eq!(
            prepared.replacement,
            NET_TIE_3.replace(
                "(net_tie_pad_groups \"1, 2, 3\")",
                "(net_tie_pad_groups \"1, 2\" \"3\")"
            )
        );

        let update = parse_update(&json!({ "net_tie_pad_groups": ["1, 2, 3"] })).unwrap();
        let prepared = prepare_mutation(NET_TIE_3, &update).unwrap();
        assert_eq!(prepared.replacement, NET_TIE_3);
        assert!(prepared.changed_fields.is_empty());
        assert!(prepared.changes.is_empty());
    }

    /// A group placement or the library refresh would refuse is refused on
    /// its argument; the served refusal, with nothing written or reported, is
    /// in copperpour-core's tests/integration/issue_reporting.rs.
    /// A direct call is checked as a served one is.
    #[test]
    fn net_tie_pad_groups_that_are_not_strings_are_refused_on_their_argument() {
        for groups in [json!("1, 2"), json!(["1, 2", 5]), json!(null)] {
            let error = parse_update(&json!({ "net_tie_pad_groups": groups })).unwrap_err();
            assert_eq!(error.field, "net_tie_pad_groups", "{groups}");
        }
    }

    #[test]
    fn a_net_tie_group_naming_a_missing_pad_is_refused() {
        let update = parse_update(&json!({ "net_tie_pad_groups": ["1, 3"] })).unwrap();
        let error = prepare_mutation(NET_TIE_2, &update).unwrap_err();
        assert_eq!(error.field, "net_tie_pad_groups");
        assert_eq!(
            error.reason,
            "net-tie pad group \"1, 3\" names pad '3', which the footprint does not have"
        );
    }

    /// Only a call that sets the groups checks them, so a footprint whose
    /// groups are not written with ", " keeps taking other edits, its groups
    /// untouched.
    #[tokio::test]
    async fn other_edits_leave_existing_net_tie_groups_unchecked() {
        let source = NET_TIE_2.replace("\"1, 2\"", "\"1,2\"");
        let (is_error, body, written) = served_on(
            &source,
            "set_footprint_metadata",
            json!({ "description": "tie" }),
        )
        .await;
        assert!(!is_error, "{body}");
        let (_, info, _) = served_on(&written, "get_footprint_info", json!({})).await;
        assert_eq!(info["net_tie_pad_groups"], json!(["1,2"]), "{info}");
    }

    /// An attribute is added to the ones `get_footprint_info` lists, without
    /// losing any of them.
    #[tokio::test]
    async fn listed_attributes_are_the_ones_an_edit_replaces() {
        let (_, info, _) = served_on(NET_TIE_2, "get_footprint_info", json!({})).await;
        let mut attributes = info["attributes"].clone();
        assert_eq!(
            attributes,
            json!([
                "exclude_from_pos_files",
                "exclude_from_bom",
                "allow_missing_courtyard"
            ])
        );

        attributes.as_array_mut().unwrap().push(json!("dnp"));
        let (is_error, body, written) = served_on(
            NET_TIE_2,
            "set_footprint_metadata",
            json!({ "attributes": attributes }),
        )
        .await;
        assert!(!is_error, "{body}");
        let (_, info, _) = served_on(&written, "get_footprint_info", json!({})).await;
        assert_eq!(info["attributes"], attributes, "{info}");
    }

    #[tokio::test]
    async fn a_footprint_without_attr_lists_no_attributes() {
        let without_attr = NET_TIE_2.replace(NET_TIE_2_ATTR, "");
        assert_ne!(without_attr, NET_TIE_2);
        let (_, info, _) = served_on(&without_attr, "get_footprint_info", json!({})).await;
        assert_eq!(info["attributes"], json!([]), "{info}");
    }

    /// `exclude_from_sim`, which KiCad 11 writes after `exclude_from_bom`, is
    /// put into the KiCad 10 fixture here.
    #[tokio::test]
    async fn an_attribute_an_edit_does_not_accept_is_listed() {
        let source = NET_TIE_2.replace("exclude_from_bom", "exclude_from_bom exclude_from_sim");
        assert_ne!(source, NET_TIE_2);
        let (_, info, _) = served_on(&source, "get_footprint_info", json!({})).await;
        assert_eq!(
            info["attributes"],
            json!([
                "exclude_from_pos_files",
                "exclude_from_bom",
                "exclude_from_sim",
                "allow_missing_courtyard"
            ])
        );
    }
}
