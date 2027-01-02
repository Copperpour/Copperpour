//! Revision-aware, UUID-targeted schematic edit commands.
//!
//! Commands preserve KiCad formatting by replacing only complete top-level
//! item blocks. Each changed item carries its exact previous block as a
//! precondition. Consequently, a command prepared against an older document
//! can be safely rebased when only unrelated items changed, while concurrent
//! changes to the same item fail explicitly.

use crate::writer::{
    SexpEdit, apply_edits, escape_string, find_direct_child_blocks, line_ending, transact_atomic,
    with_line_ending,
};
use crate::{SexpError, SexpNode, parse_sexp};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

const SCHEMATIC_ROOT: &str = "kicad_sch";

/// Stable content identity used to detect whether a command was rebased.
///
/// Correctness does not depend on hash uniqueness: item preconditions compare
/// exact source blocks before every commit. The byte length is included to make
/// accidental collisions still less likely and useful in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DocumentRevision {
    hash: u64,
    bytes: u64,
}

impl DocumentRevision {
    /// Compute a deterministic revision token for `source`.
    #[must_use]
    pub fn of(source: &str) -> Self {
        Self::of_bytes(source.as_bytes())
    }

    /// Compute the revision before attempting to decode the saved bytes.
    #[must_use]
    pub fn of_bytes(source: &[u8]) -> Self {
        // FNV-1a is deliberately implemented locally: this token is an
        // identity hint, not a security boundary, and exact strings remain the
        // transaction precondition.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in source {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            hash,
            bytes: source.len() as u64,
        }
    }

    /// Deterministic hash component of this revision.
    #[must_use]
    pub fn hash(self) -> u64 {
        self.hash
    }

    /// UTF-8 byte length of the document revision.
    #[must_use]
    pub fn bytes(self) -> u64 {
        self.bytes
    }
}

impl fmt::Display for DocumentRevision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:016x}/{}", self.hash, self.bytes)
    }
}

/// UUID of a top-level KiCad schematic item.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// Construct a non-empty item identifier.
    ///
    /// # Errors
    ///
    /// Returns [`SexpError::InvalidValue`] for an empty or whitespace-only ID.
    pub fn new(value: impl Into<String>) -> Result<Self, SexpError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(SexpError::InvalidValue(
                "schematic item UUID cannot be empty".to_owned(),
            ));
        }
        Ok(Self(value))
    }

    /// Borrow the UUID text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable insertion location for a newly-created or restored item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ItemAnchor {
    /// Insert immediately before another UUID-owned top-level item.
    Before(ItemId),
    /// Insert before KiCad's trailing instance tables, preserving the
    /// conventional top-level item ordering.
    BeforeFooter,
    /// Insert after all existing top-level children, before the root closing
    /// parenthesis.
    EndOfDocument,
}

/// One exact top-level item transition within an atomic command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemChange {
    /// UUID of the affected item.
    pub id: ItemId,
    /// Exact block required before applying; `None` requires the item to be
    /// absent and represents insertion.
    pub before: Option<String>,
    /// Replacement block; `None` represents deletion.
    pub after: Option<String>,
    /// Location used when `before` is `None`.
    pub anchor: ItemAnchor,
    /// For an insertion, the line break written after the block, exactly:
    /// `"\n"` or `"\r\n"`. `None` writes `\n` in the document's line ending.
    /// The inverse of a deletion records the line break it removed, so undo
    /// puts it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_break: Option<String>,
}

/// An atomic, invertible group of schematic item changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchematicCommand {
    /// Human-readable operation name for history and conflict UI.
    pub label: String,
    /// Document revision on which this command was prepared.
    pub base_revision: DocumentRevision,
    /// Refuse to rebase this command over any intervening document change.
    ///
    /// Most UUID-owned edits should leave this disabled so disjoint changes
    /// can merge safely. Enable it when validation depends on document-wide
    /// invariants such as a unique hierarchical-sheet name or page number.
    #[serde(default)]
    pub require_unchanged_document: bool,
    /// Write every block exactly as given, not in the document's line ending.
    ///
    /// Set on the inverse that [`prepare_command`] returns: its blocks are
    /// bytes the command found in the file or wrote there, and undo restores
    /// those bytes even when the document's line ending has changed since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verbatim: bool,
    /// UUID-targeted changes committed as one durable replacement.
    pub changes: Vec<ItemChange>,
}

impl SchematicCommand {
    /// Prepare a command that replaces one existing item block.
    ///
    /// # Errors
    ///
    /// Fails when the target is absent, the replacement is malformed, or its
    /// UUID does not match `id`.
    pub fn replace_item(
        source: &str,
        id: ItemId,
        replacement: impl Into<String>,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let items = document_items(source)?;
        let current = require_item(&items, &id)?.source.to_owned();
        let replacement = replacement.into();
        require_block_id(&replacement, &id)?;
        Ok(Self {
            label: label.into(),
            base_revision: DocumentRevision::of(source),
            require_unchanged_document: false,
            verbatim: false,
            changes: vec![ItemChange {
                id,
                before: Some(current),
                after: Some(replacement),
                anchor: ItemAnchor::EndOfDocument,
                line_break: None,
            }],
        })
    }

    /// Prepare a replacement by taking the target block from a fully edited
    /// document while retaining `source` as the exact item precondition.
    ///
    /// This bridges existing format-preserving editors that currently produce
    /// a complete candidate document into the UUID-targeted transaction model.
    pub fn replace_item_from_document(
        source: &str,
        edited_source: &str,
        id: ItemId,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let edited_items = document_items(edited_source)?;
        let replacement = require_item(&edited_items, &id)?.source.to_owned();
        Self::replace_item(source, id, replacement, label)
    }

    /// Prepare one atomic replacement command for several UUID-owned items by
    /// comparing their blocks in `source` and `edited_source`.
    pub fn replace_items_from_document(
        source: &str,
        edited_source: &str,
        ids: impl IntoIterator<Item = ItemId>,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let current_items = document_items(source)?;
        let edited_items = document_items(edited_source)?;
        let changes = ids
            .into_iter()
            .map(|id| {
                let before = require_item(&current_items, &id)?.source.to_owned();
                let after = require_item(&edited_items, &id)?.source.to_owned();
                Ok(ItemChange {
                    id,
                    before: Some(before),
                    after: Some(after),
                    anchor: ItemAnchor::EndOfDocument,
                    line_break: None,
                })
            })
            .collect::<Result<Vec<_>, SexpError>>()?;
        Self::from_changes(source, label, changes)
    }

    /// Prepare an exact update of an existing `(property "Name" "Value")`
    /// field on one top-level item.
    ///
    /// The surrounding item remains byte-for-byte unchanged, including its
    /// indentation and unknown child nodes.
    pub fn set_property(
        source: &str,
        id: ItemId,
        property_name: &str,
        value: &str,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let items = document_items(source)?;
        let item = require_item(&items, &id)?;
        let node = parse_sexp(item.source)?;
        let parent = node
            .head()
            .ok_or_else(|| SexpError::MissingNode(format!("item {id} type")))?;
        let property_range = find_direct_child_blocks(item.source, parent)
            .into_iter()
            .find(|(start, end)| {
                parse_sexp(&item.source[*start..*end])
                    .ok()
                    .is_some_and(|property| {
                        property.head() == Some("property")
                            && property.get(1).and_then(SexpNode::as_str) == Some(property_name)
                    })
            })
            .ok_or_else(|| {
                SexpError::MissingNode(format!("property {property_name} on item {id}"))
            })?;
        let property = &item.source[property_range.0..property_range.1];
        let strings = quoted_string_contents(property);
        let value_range = strings.get(1).ok_or_else(|| {
            SexpError::InvalidValue(format!(
                "property {property_name} on item {id} has no quoted value"
            ))
        })?;
        let replacement = apply_edits(
            item.source.to_owned(),
            vec![SexpEdit::replace(
                property_range.0 + value_range.0,
                property_range.0 + value_range.1,
                escape_string(value),
            )],
        );
        Self::replace_item(source, id, replacement, label)
    }

    /// Ensure every placed symbol carries one hierarchical instance path.
    ///
    /// Existing symbol blocks are changed individually, preserving all other
    /// top-level items byte-for-byte. Returns `None` when every symbol already
    /// has the requested project/path pair.
    ///
    /// # Errors
    ///
    /// Fails when a placed symbol lacks a UUID, has malformed instance data,
    /// or the generated replacements fail command validation.
    pub fn ensure_symbol_instance_path(
        source: &str,
        project_name: &str,
        path: &str,
        label: impl Into<String>,
    ) -> Result<Option<Self>, SexpError> {
        Self::ensure_symbol_instance_paths(source, project_name, &[path.to_owned()], label)
    }

    /// Ensure every placed symbol carries each of `paths` under `project_name`.
    ///
    /// The paths a symbol records already, and every other project's
    /// instances, are left as they are. Returns `None` when every symbol
    /// already records them all.
    ///
    /// # Errors
    ///
    /// Fails when `paths` is empty, a placed symbol lacks a UUID or has
    /// malformed instance data, or the replacements fail command validation.
    pub fn ensure_symbol_instance_paths(
        source: &str,
        project_name: &str,
        paths: &[String],
        label: impl Into<String>,
    ) -> Result<Option<Self>, SexpError> {
        if paths.is_empty() {
            return Err(SexpError::InvalidValue(
                "a symbol instance set needs at least one path".to_owned(),
            ));
        }
        let mut wanted = paths.to_vec();
        wanted.sort();
        wanted.dedup();
        Self::patch_placed_symbols(source, label, |symbol, node, reference, unit| {
            let recorded = symbol_instance_paths(node, project_name);
            let mut replacement: Option<String> = None;
            for path in wanted.iter().filter(|path| !recorded.contains(path)) {
                let current = replacement.as_deref().unwrap_or(symbol);
                replacement = Some(insert_symbol_instance_path(
                    current,
                    project_name,
                    path,
                    reference,
                    unit,
                )?);
            }
            Ok(replacement)
        })
    }

    /// Make every placed symbol record exactly `paths` under `project_name`.
    ///
    /// Paths of that project which are not in `paths` are removed, missing
    /// ones are added, and every other project's instances are left as they
    /// are. Returns `None` when every symbol already matches.
    ///
    /// # Errors
    ///
    /// Fails when `paths` is empty, a placed symbol lacks a UUID or has
    /// malformed instance data, or the replacements fail command validation.
    pub fn set_symbol_instance_paths(
        source: &str,
        project_name: &str,
        paths: &[String],
        label: impl Into<String>,
    ) -> Result<Option<Self>, SexpError> {
        Self::repair_symbol_instances(source, &[(project_name, paths)], &[], label)
    }

    /// Remove every instance record `project_name` holds on a placed symbol,
    /// its whole `(project …)` block, for when the project no longer places
    /// the file at all. A symbol left with no project keeps no `(instances …)`
    /// block, as KiCad saves it. Other projects' records are left as they are.
    /// Returns `None` when no symbol changes.
    ///
    /// # Errors
    ///
    /// Returns an error when the source cannot be parsed.
    pub fn drop_symbol_instance_project(
        source: &str,
        project_name: &str,
        label: impl Into<String>,
    ) -> Result<Option<Self>, SexpError> {
        Self::patch_placed_symbols(source, label, |symbol, _node, _reference, _unit| {
            let replacement = remove_instance_projects(symbol, &[project_name.to_owned()])?;
            let replacement = remove_empty_instances(&replacement)?;
            Ok((replacement != symbol).then_some(replacement))
        })
    }

    /// Make every placed symbol record exactly its paths under the name of each
    /// of `owners`, as [`Self::set_symbol_instance_paths`] does, and remove the
    /// instances of every project `dropped` names, its whole `(project …)`
    /// block. A path added that a dropped project records takes that record's
    /// reference and unit: eeschema reads a record at a symbol's path as its
    /// instance whatever project it names (`SCH_SYMBOL::GetInstance`) and
    /// saves it under its own project's name. Any other path takes the
    /// symbol's Reference and unit. Returns `None` when no symbol changes.
    ///
    /// # Errors
    ///
    /// As [`Self::set_symbol_instance_paths`], for each owner, and when
    /// `dropped` names an owner, whose records its paths alone decide.
    pub fn repair_symbol_instances(
        source: &str,
        owners: &[(&str, &[String])],
        dropped: &[String],
        label: impl Into<String>,
    ) -> Result<Option<Self>, SexpError> {
        let mut wanted = Vec::with_capacity(owners.len());
        for &(project_name, paths) in owners {
            if paths.is_empty() {
                return Err(SexpError::InvalidValue(
                    "a symbol instance set needs at least one path".to_owned(),
                ));
            }
            if dropped.iter().any(|project| project == project_name) {
                return Err(SexpError::InvalidValue(format!(
                    "project '{project_name}' keeps exactly its wanted paths; it is not dropped"
                )));
            }
            let mut paths = paths.to_vec();
            paths.sort();
            paths.dedup();
            wanted.push((project_name, paths));
        }
        Self::patch_placed_symbols(source, label, |symbol, node, reference, unit| {
            let dropped_projects: Vec<&SexpNode> = node
                .find("instances")
                .map(|instances| instances.find_all("project"))
                .unwrap_or_default()
                .into_iter()
                .filter(|project| {
                    project
                        .get(1)
                        .and_then(SexpNode::as_str)
                        .is_some_and(|name| dropped.iter().any(|drop| drop == name))
                })
                .collect();
            let recorded = wanted.iter().all(|(project_name, paths)| {
                let mut recorded = symbol_instance_paths(node, project_name);
                recorded.sort();
                recorded == *paths
            });
            if recorded && dropped_projects.is_empty() {
                return Ok(None);
            }
            // Each dropped record's path, reference and unit.
            let carried: Vec<(&str, &str, u32)> = dropped_projects
                .iter()
                .flat_map(|project| project.find_all("path"))
                .filter_map(|record| {
                    let path = record.get(1)?.as_str()?;
                    let reference = record.find("reference")?.get(1)?.as_str()?;
                    let unit = record.find("unit")?.get(1)?.as_str()?.parse().ok()?;
                    Some((path, reference, unit))
                })
                .collect();
            let mut replacement = remove_instance_projects(symbol, dropped)?;
            for (project_name, paths) in &wanted {
                let (trimmed, kept) =
                    remove_symbol_instance_paths(&replacement, project_name, paths)?;
                replacement = trimmed;
                for path in paths.iter().filter(|path| !kept.contains(path)) {
                    let (reference, unit) = carried
                        .iter()
                        .find(|(at, _, _)| at == path)
                        .map_or((reference, unit), |(_, reference, unit)| {
                            (*reference, *unit)
                        });
                    replacement = insert_symbol_instance_path(
                        &replacement,
                        project_name,
                        path,
                        reference,
                        unit,
                    )?;
                }
            }
            Ok(Some(replacement))
        })
    }

    /// Replace each placed symbol for which `patch` returns new source, given
    /// the symbol's source, parsed node, Reference and unit.
    fn patch_placed_symbols(
        source: &str,
        label: impl Into<String>,
        mut patch: impl FnMut(&str, &SexpNode, &str, u32) -> Result<Option<String>, SexpError>,
    ) -> Result<Option<Self>, SexpError> {
        let items = document_items(source)?;
        let mut changes = Vec::new();
        for item in items
            .iter()
            .filter(|item| item.kind.as_deref() == Some("symbol"))
        {
            let node = parse_sexp(item.source)?;
            if node.find("lib_id").is_none() {
                continue;
            }
            let reference = node.property_value("Reference").unwrap_or_default();
            let unit = node
                .find("unit")
                .and_then(|unit| unit.get(1))
                .and_then(SexpNode::as_str)
                .and_then(|unit| unit.parse::<u32>().ok())
                .unwrap_or(1);
            let Some(replacement) = patch(item.source, &node, reference, unit)? else {
                continue;
            };
            let id = item.id.clone().ok_or_else(|| {
                SexpError::MissingNode("placed symbol UUID for instance patch".to_owned())
            })?;
            changes.push(ItemChange {
                id,
                before: Some(item.source.to_owned()),
                after: Some(replacement),
                anchor: ItemAnchor::EndOfDocument,
                line_break: None,
            });
        }
        if changes.is_empty() {
            return Ok(None);
        }
        Self::from_changes(source, label, changes).map(Some)
    }

    /// Insert one nested pin into a hierarchical sheet as a sheet-item
    /// replacement command.
    ///
    /// # Errors
    ///
    /// Fails when the sheet is absent, `pin` is malformed, or another direct
    /// pin on the sheet already has the same name.
    pub fn insert_sheet_pin(
        source: &str,
        sheet_id: ItemId,
        pin: &str,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let items = document_items(source)?;
        let sheet = require_item(&items, &sheet_id)?;
        let sheet_node = parse_sexp(sheet.source)?;
        if sheet_node.head() != Some("sheet") {
            return Err(SexpError::InvalidValue(format!(
                "schematic item {sheet_id} is not a sheet"
            )));
        }
        let pin = pin.trim();
        let pin_node = parse_sexp(pin)?;
        if pin_node.head() != Some("pin") {
            return Err(SexpError::InvalidValue(
                "hierarchical sheet child must be a pin".to_owned(),
            ));
        }
        let pin_name = pin_node
            .get(1)
            .and_then(SexpNode::as_str)
            .ok_or_else(|| SexpError::MissingNode("hierarchical pin name".to_owned()))?;
        if sheet_node
            .find_all("pin")
            .iter()
            .any(|existing| existing.get(1).and_then(SexpNode::as_str) == Some(pin_name))
        {
            return Err(SexpError::InvalidValue(format!(
                "sheet already has a pin named {pin_name}"
            )));
        }
        let direct = find_direct_child_blocks(sheet.source, "sheet");
        let anchor = direct
            .iter()
            .find_map(|(start, end)| {
                parse_sexp(&sheet.source[*start..*end])
                    .ok()
                    .is_some_and(|node| node.head() == Some("instances"))
                    .then_some(*start)
            })
            .unwrap_or(closing_line_start(sheet.source)?);
        let line_start = sheet.source[..anchor]
            .rfind('\n')
            .map_or(anchor, |newline| newline + 1);
        let indent = if sheet.source[line_start..anchor]
            .chars()
            .all(char::is_whitespace)
        {
            line_indent(sheet.source, anchor)
        } else {
            "\t".to_owned()
        };
        let formatted = pin
            .lines()
            .map(|line| format!("{indent}{line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let prefix = if sheet.source[..line_start].ends_with('\n') || line_start == 0 {
            ""
        } else {
            "\n"
        };
        let replacement = apply_edits(
            sheet.source.to_owned(),
            vec![SexpEdit::insert(
                line_start,
                format!("{prefix}{formatted}\n"),
            )],
        );
        Self::replace_item(source, sheet_id, replacement, label)
    }

    /// Prepare a command that deletes one existing item.
    ///
    /// The following UUID-owned item is captured as an insertion anchor so an
    /// inverse undo restores the original top-level order.
    pub fn delete_item(
        source: &str,
        id: ItemId,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        Self::delete_items(source, [id], label)
    }

    /// Prepare one atomic deletion for several existing items.
    ///
    /// Changes are stored in reverse document order and anchor to the next
    /// surviving UUID. This lets the inverse restore adjacent deleted items in
    /// their exact original order without depending on another deleted item.
    pub fn delete_items(
        source: &str,
        ids: impl IntoIterator<Item = ItemId>,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        let items = document_items(source)?;
        let ids = ids.into_iter().collect::<Vec<_>>();
        let selected = ids
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        if selected.is_empty() {
            return Err(SexpError::InvalidValue(
                "delete command needs at least one item UUID".to_owned(),
            ));
        }
        if selected.len() != ids.len() {
            return Err(SexpError::InvalidValue(
                "delete command contains a duplicate item UUID".to_owned(),
            ));
        }
        for id in &selected {
            require_item(&items, id)?;
        }
        let changes = items
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, item)| {
                let id = item.id.as_ref()?;
                selected.contains(id).then(|| {
                    let anchor = items[index + 1..]
                        .iter()
                        .filter_map(|candidate| candidate.id.as_ref())
                        .find(|candidate| !selected.contains(*candidate))
                        .cloned()
                        .map(ItemAnchor::Before)
                        .unwrap_or_else(|| {
                            if items[index + 1..]
                                .iter()
                                .any(|candidate| is_footer_tag(candidate.kind.as_deref()))
                            {
                                ItemAnchor::BeforeFooter
                            } else {
                                ItemAnchor::EndOfDocument
                            }
                        });
                    ItemChange {
                        id: id.clone(),
                        before: Some(item.source.to_owned()),
                        after: None,
                        anchor,
                        line_break: None,
                    }
                })
            })
            .collect();
        Self::from_changes(source, label, changes)
    }

    /// Prepare a command that inserts a new UUID-owned top-level item.
    pub fn insert_item(
        source: &str,
        item: impl Into<String>,
        anchor: ItemAnchor,
        label: impl Into<String>,
    ) -> Result<Self, SexpError> {
        // Inserted formatters commonly include a leading newline/indent for
        // direct textual insertion. Item preconditions, however, are always
        // captured from the opening `(` through the matching `)`. Store that
        // same canonical span so the generated inverse matches exactly.
        let item = item.into().trim().to_owned();
        let id = block_id(&item)?
            .ok_or_else(|| SexpError::MissingNode("inserted schematic item UUID".to_owned()))?;
        if document_items(source)?
            .iter()
            .any(|existing| existing.id.as_ref() == Some(&id))
        {
            return Err(SexpError::InvalidValue(format!(
                "schematic item {id} already exists"
            )));
        }
        Ok(Self {
            label: label.into(),
            base_revision: DocumentRevision::of(source),
            require_unchanged_document: false,
            verbatim: false,
            changes: vec![ItemChange {
                id,
                before: None,
                after: Some(item),
                anchor,
                line_break: None,
            }],
        })
    }

    /// Build an atomic multi-item command from validated transitions.
    ///
    /// # Errors
    ///
    /// Fails for an empty command, duplicate target UUIDs, changes that are
    /// absent on both sides, or blocks whose direct UUID differs from the
    /// change ID. A replacement that leaves the block unchanged is accepted and
    /// commits as a no-op.
    pub fn from_changes(
        source: &str,
        label: impl Into<String>,
        changes: Vec<ItemChange>,
    ) -> Result<Self, SexpError> {
        validate_changes(&changes)?;
        let command = Self {
            label: label.into(),
            base_revision: DocumentRevision::of(source),
            require_unchanged_document: false,
            verbatim: false,
            changes,
        };
        command.validate_against(source)?;
        Ok(command)
    }

    /// Require the complete document revision to remain unchanged at commit.
    ///
    /// Use this only when the operation depends on a document-wide invariant;
    /// normal item edits should retain their safe disjoint-rebase behavior.
    #[must_use]
    pub fn requiring_unchanged_document(mut self) -> Self {
        self.require_unchanged_document = true;
        self
    }

    fn validate_against(&self, source: &str) -> Result<(), SexpError> {
        validate_changes(&self.changes)?;
        let items = document_items(source)?;
        for change in &self.changes {
            let current = items
                .iter()
                .find(|item| item.id.as_ref() == Some(&change.id));
            match (&change.before, current) {
                (Some(expected), Some(item)) if expected == item.source => {}
                (None, None) => {}
                (Some(_), None) => return Err(missing_item(&change.id)),
                (None, Some(_)) => {
                    return Err(SexpError::InvalidValue(format!(
                        "schematic item {} already exists",
                        change.id
                    )));
                }
                (Some(_), Some(_)) => {
                    return Err(SexpError::InvalidValue(format!(
                        "schematic item {} does not match its prepared revision",
                        change.id
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Result of a committed command, including the command used for safe undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionOutcome {
    /// Revision actually read while holding the transaction lock.
    pub previous_revision: DocumentRevision,
    /// Revision produced by the command.
    pub revision: DocumentRevision,
    /// True when unrelated document content changed after command preparation.
    pub rebased: bool,
    /// True when the command actually altered the document. False for a command
    /// whose every change restates the block that is already there — the caller
    /// asked for the state that exists, and nothing was written.
    pub changed: bool,
    /// Exact inverse transaction. Committing it performs conflict-safe undo.
    pub inverse: SchematicCommand,
}

/// Commit a command under the shared document transaction lock.
///
/// Exact per-item preconditions allow safe rebasing over unrelated changes.
/// Any changed, inserted, or deleted target produces
/// [`SexpError::ItemConflict`] and leaves the document untouched.
///
/// # Errors
///
/// Returns a document or item conflict for a stale target and an invalid-value
/// error for a malformed command, all before any write, or an I/O error or
/// `ReadbackMismatch` from the atomic writer.
pub fn commit_command(
    path: impl AsRef<Path>,
    command: &SchematicCommand,
) -> Result<TransactionOutcome, SexpError> {
    let path = path.as_ref().to_path_buf();
    validate_changes(&command.changes)?;
    transact_atomic(&path, |current| prepare_command(&path, current, command))
}

/// Evaluate a command against `current` without writing it.
///
/// This exposes the same precondition and inverse-command logic used by
/// [`commit_command`] for callers that need to include the resulting document
/// in a durable multi-file transaction.
///
/// Every block is written with `current`'s line ending, so a block built
/// with `\n` goes into a CRLF file as CRLF, as KiCad would save it; a file
/// that mixes both gets blocks as they are ([`line_ending`]). The inverse
/// command holds the blocks as written, so it matches them exactly, and is
/// [`verbatim`](SchematicCommand::verbatim): undo writes the blocks it
/// restores byte for byte, even when this command changed the document's
/// line ending (by replacing the only block of a mixed file that used the
/// other one). A deletion that removes the item's whole line records that
/// line's break in the inverse ([`ItemChange::line_break`]).
///
/// # Errors
///
/// Returns a document or item conflict when the command preconditions do not
/// match `current`, or an invalid-value error for a malformed command.
pub fn prepare_command(
    path: &Path,
    current: &str,
    command: &SchematicCommand,
) -> Result<(String, TransactionOutcome), SexpError> {
    let previous_revision = DocumentRevision::of(current);
    if command.require_unchanged_document && previous_revision != command.base_revision {
        return Err(SexpError::Conflict {
            path: path.to_path_buf(),
        });
    }
    let items = document_items(current)?;
    // Decided once: each change's text is converted, not the document.
    let eol = line_ending(current);
    let as_written =
        |text: &str| eol.map_or_else(|| text.to_owned(), |eol| with_line_ending(text, eol));
    let block_as_written = |text: &str| {
        if command.verbatim {
            text.to_owned()
        } else {
            as_written(text)
        }
    };
    let mut edits = Vec::with_capacity(command.changes.len());
    let mut written = Vec::with_capacity(command.changes.len());
    let mut removed_breaks = Vec::with_capacity(command.changes.len());

    for change in &command.changes {
        let after = change.after.as_deref().map(block_as_written);
        let mut removed_break = None;
        let found = items
            .iter()
            .find(|item| item.id.as_ref() == Some(&change.id));
        match (&change.before, found) {
            (Some(expected), Some(item)) if item.source == expected => {
                let (start, end) = if change.after.is_none() {
                    let (start, end) = deletion_span(current, item.start, item.end);
                    if end > item.end {
                        // The whole line went, with its break.
                        let crlf = current[..end].ends_with("\r\n");
                        removed_break = Some(if crlf { "\r\n" } else { "\n" }.to_owned());
                    }
                    (start, end)
                } else {
                    (item.start, item.end)
                };
                edits.push(SexpEdit::replace(
                    start,
                    end,
                    after.as_deref().unwrap_or_default(),
                ));
            }
            (None, None) => {
                let replacement = after.as_deref().ok_or_else(|| {
                    SexpError::InvalidValue(format!(
                        "item {} cannot be absent before and after a command",
                        change.id
                    ))
                })?;
                // The prefix is indentation only; the suffix ends the line,
                // with the break the change records or `\n` as written.
                let (offset, prefix, suffix) = insertion_point(current, &items, &change.anchor)?;
                let suffix = match change.line_break.as_deref() {
                    Some(line_break @ ("\n" | "\r\n")) => {
                        format!(
                            "{line_break}{}",
                            suffix.strip_prefix('\n').unwrap_or(&suffix)
                        )
                    }
                    // `validate_changes` refuses it too; a command built
                    // field by field reaches here without it.
                    Some(_) => {
                        return Err(SexpError::InvalidValue(format!(
                            "schematic item {} has a line break that is neither LF nor CRLF",
                            change.id
                        )));
                    }
                    None => as_written(&suffix),
                };
                edits.push(SexpEdit::insert(
                    offset,
                    format!("{prefix}{replacement}{suffix}"),
                ));
            }
            (Some(_), None) => {
                return Err(item_conflict(path, &change.id, "target item was deleted"));
            }
            (None, Some(_)) => {
                return Err(item_conflict(path, &change.id, "target UUID was inserted"));
            }
            (Some(_), Some(_)) => {
                return Err(item_conflict(path, &change.id, "target item was modified"));
            }
        }
        written.push(after);
        removed_breaks.push(removed_break);
    }

    let next = apply_edits(current.to_owned(), edits);
    let changed = next != current;
    let revision = DocumentRevision::of(&next);
    let inverse = SchematicCommand {
        label: inverse_label(&command.label),
        base_revision: revision,
        require_unchanged_document: false,
        verbatim: true,
        changes: command
            .changes
            .iter()
            .zip(written.into_iter().zip(removed_breaks))
            .map(|(change, (written, removed_break))| ItemChange {
                id: change.id.clone(),
                before: written,
                after: change.before.clone(),
                anchor: change.anchor.clone(),
                line_break: removed_break,
            })
            .collect(),
    };
    let outcome = TransactionOutcome {
        previous_revision,
        revision,
        rebased: previous_revision != command.base_revision,
        changed,
        inverse,
    };
    Ok((next, outcome))
}

#[derive(Debug)]
struct DocumentItem<'a> {
    id: Option<ItemId>,
    kind: Option<String>,
    start: usize,
    end: usize,
    source: &'a str,
}

fn document_items(source: &str) -> Result<Vec<DocumentItem<'_>>, SexpError> {
    let ranges = find_direct_child_blocks(source, SCHEMATIC_ROOT);
    if ranges.is_empty() {
        return Err(SexpError::MissingNode(SCHEMATIC_ROOT.to_owned()));
    }
    ranges
        .into_iter()
        .map(|(start, end)| {
            let block = &source[start..end];
            let node = parse_sexp(block)?;
            Ok(DocumentItem {
                id: item_uuid(&node)
                    .map(|uuid| ItemId::new(uuid.to_owned()))
                    .transpose()?,
                kind: node.head().map(ToOwned::to_owned),
                start,
                end,
                source: block,
            })
        })
        .collect()
}

fn block_id(block: &str) -> Result<Option<ItemId>, SexpError> {
    let node = parse_sexp(block)?;
    item_uuid(&node)
        .map(|uuid| ItemId::new(uuid.to_owned()))
        .transpose()
}

/// UUID that identifies a top-level item.
///
/// Most items carry `(uuid …)` as a direct child. KiCad writes a rule area
/// with no UUID of its own: its identity is the UUID of the one
/// `(polyline …)` that draws it, so that UUID identifies the rule area too.
pub fn item_uuid(node: &SexpNode) -> Option<&str> {
    let direct = node
        .find("uuid")
        .and_then(|uuid| uuid.get(1))
        .and_then(SexpNode::as_str);
    if direct.is_some() || node.head() != Some("rule_area") {
        return direct;
    }
    node.find("polyline")?
        .find("uuid")?
        .get(1)
        .and_then(SexpNode::as_str)
}

fn require_block_id(block: &str, expected: &ItemId) -> Result<(), SexpError> {
    match block_id(block)? {
        Some(actual) if &actual == expected => Ok(()),
        Some(actual) => Err(SexpError::InvalidValue(format!(
            "replacement UUID {actual} does not match target {expected}"
        ))),
        None => Err(SexpError::MissingNode(format!(
            "replacement UUID for {expected}"
        ))),
    }
}

fn require_item<'a>(
    items: &'a [DocumentItem<'a>],
    id: &ItemId,
) -> Result<&'a DocumentItem<'a>, SexpError> {
    items
        .iter()
        .find(|item| item.id.as_ref() == Some(id))
        .ok_or_else(|| missing_item(id))
}

fn validate_changes(changes: &[ItemChange]) -> Result<(), SexpError> {
    if changes.is_empty() {
        return Err(SexpError::InvalidValue(
            "schematic command must contain at least one item change".to_owned(),
        ));
    }
    let mut ids = std::collections::HashSet::with_capacity(changes.len());
    for change in changes {
        if !ids.insert(&change.id) {
            return Err(SexpError::InvalidValue(format!(
                "duplicate schematic command target {}",
                change.id
            )));
        }
        // A change that is absent on both sides is neither an insertion nor a
        // deletion, so it cannot be applied. A replacement whose block is
        // unchanged is a different matter: the caller asked for the state that
        // already exists, which is a request the document can honor. Committing
        // it writes nothing (`transact_atomic` skips an identical document) and
        // reports `changed: false`.
        if change.before.is_none() && change.after.is_none() {
            return Err(SexpError::InvalidValue(format!(
                "schematic item {} is absent before and after the command",
                change.id
            )));
        }
        if !matches!(change.line_break.as_deref(), None | Some("\n" | "\r\n")) {
            return Err(SexpError::InvalidValue(format!(
                "schematic item {} has a line break that is neither LF nor CRLF",
                change.id
            )));
        }
        if let Some(before) = &change.before {
            require_block_id(before, &change.id)?;
        }
        if let Some(after) = &change.after {
            require_block_id(after, &change.id)?;
        }
    }
    Ok(())
}

fn is_footer_tag(tag: Option<&str>) -> bool {
    matches!(
        tag,
        Some("net_chain" | "sheet_instances" | "symbol_instances" | "embedded_fonts")
    )
}

fn insertion_point(
    source: &str,
    items: &[DocumentItem<'_>],
    anchor: &ItemAnchor,
) -> Result<(usize, String, String), SexpError> {
    match anchor {
        ItemAnchor::Before(id) => {
            let item = require_item(items, id)?;
            let indent = line_indent(source, item.start);
            Ok((item.start, String::new(), format!("\n{indent}")))
        }
        ItemAnchor::BeforeFooter => {
            if let Some(item) = items
                .iter()
                .find(|item| is_footer_tag(item.kind.as_deref()))
            {
                let indent = line_indent(source, item.start);
                Ok((item.start, String::new(), format!("\n{indent}")))
            } else {
                insertion_point(source, items, &ItemAnchor::EndOfDocument)
            }
        }
        ItemAnchor::EndOfDocument => {
            let root_start = crate::writer::find_block_starts(source, SCHEMATIC_ROOT)
                .into_iter()
                .next()
                .ok_or_else(|| SexpError::MissingNode(SCHEMATIC_ROOT.to_owned()))?;
            let (_, root_end) = crate::writer::find_balanced_block(source, root_start)
                .ok_or_else(|| SexpError::MissingNode(SCHEMATIC_ROOT.to_owned()))?;
            let item_indent = items
                .iter()
                .find(|item| item.id.is_some())
                .map_or_else(|| "\t".to_owned(), |item| line_indent(source, item.start));
            let closing = root_end - 1;
            let closing_line = source[..closing]
                .rfind('\n')
                .map_or(0, |newline| newline + 1);
            Ok((closing_line, item_indent, "\n".to_owned()))
        }
    }
}

fn deletion_span(source: &str, item_start: usize, item_end: usize) -> (usize, usize) {
    let line_start = source[..item_start]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let line_end = source[item_end..]
        .find('\n')
        .map(|newline| item_end + newline + 1)
        .unwrap_or(item_end);
    let before_is_indent = source[line_start..item_start]
        .chars()
        .all(char::is_whitespace);
    let after_content_end = line_end.saturating_sub(usize::from(line_end > item_end));
    let after_is_indent = source[item_end..after_content_end]
        .chars()
        .all(char::is_whitespace);
    if before_is_indent && after_is_indent {
        (line_start, line_end)
    } else {
        (item_start, item_end)
    }
}

fn inverse_label(label: &str) -> String {
    label
        .strip_prefix("Undo ")
        .map_or_else(|| format!("Undo {label}"), ToOwned::to_owned)
}

fn quoted_string_contents(source: &str) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut ranges = Vec::new();
    let mut start = None;
    let mut escaped = false;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if let Some(content_start) = start {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                ranges.push((content_start, index));
                start = None;
            }
        } else if byte == b'"' {
            start = Some(index + 1);
        }
    }
    ranges
}

fn line_indent(source: &str, offset: usize) -> String {
    let line_start = source[..offset].rfind('\n').map_or(0, |index| index + 1);
    source[line_start..offset]
        .chars()
        .take_while(|character| character.is_whitespace())
        .collect()
}

fn missing_item(id: &ItemId) -> SexpError {
    SexpError::MissingNode(format!("schematic item {id}"))
}

fn item_conflict(path: &Path, id: &ItemId, reason: &str) -> SexpError {
    SexpError::ItemConflict {
        path: PathBuf::from(path),
        item: id.to_string(),
        reason: reason.to_owned(),
    }
}

fn symbol_instance_paths(node: &SexpNode, project_name: &str) -> Vec<String> {
    node.find("instances")
        .map(|instances| {
            instances
                .find_all("project")
                .into_iter()
                .filter(|project| project.get(1).and_then(SexpNode::as_str) == Some(project_name))
                .flat_map(|project| project.find_all("path"))
                .filter_map(|path| path.get(1).and_then(SexpNode::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Remove each `project_name` path of `symbol` that is not in `keep`, or that
/// repeats one already kept, line and all. Returns the edited symbol and the
/// paths it still records.
fn remove_symbol_instance_paths(
    symbol: &str,
    project_name: &str,
    keep: &[String],
) -> Result<(String, Vec<String>), SexpError> {
    let mut kept = Vec::new();
    let mut edits = Vec::new();
    let Some((instances_start, instances_end)) = find_direct_child_blocks(symbol, "symbol")
        .into_iter()
        .find(|(start, end)| {
            parse_sexp(&symbol[*start..*end]).is_ok_and(|node| node.head() == Some("instances"))
        })
    else {
        return Ok((symbol.to_owned(), kept));
    };
    let instances = &symbol[instances_start..instances_end];
    for (project_start, project_end) in find_direct_child_blocks(instances, "instances") {
        let project = &instances[project_start..project_end];
        let project_node = parse_sexp(project)?;
        if project_node.head() != Some("project")
            || project_node.get(1).and_then(SexpNode::as_str) != Some(project_name)
        {
            continue;
        }
        for (path_start, path_end) in find_direct_child_blocks(project, "project") {
            let path_node = parse_sexp(&project[path_start..path_end])?;
            if path_node.head() != Some("path") {
                continue;
            }
            let path = path_node
                .get(1)
                .and_then(SexpNode::as_str)
                .ok_or_else(|| SexpError::MissingNode("symbol instance path string".to_owned()))?;
            if keep.iter().any(|wanted| wanted == path) && !kept.iter().any(|seen| seen == path) {
                kept.push(path.to_owned());
                continue;
            }
            let offset = instances_start + project_start;
            let (start, end) = deletion_span(symbol, offset + path_start, offset + path_end);
            edits.push(SexpEdit::delete(start, end));
        }
    }
    Ok((apply_edits(symbol.to_owned(), edits), kept))
}

/// Remove each `(project …)` block of `symbol`'s instances that `dropped`
/// names, line and all.
fn remove_instance_projects(symbol: &str, dropped: &[String]) -> Result<String, SexpError> {
    if dropped.is_empty() {
        return Ok(symbol.to_owned());
    }
    let Some((instances_start, instances_end)) = find_direct_child_blocks(symbol, "symbol")
        .into_iter()
        .find(|(start, end)| {
            parse_sexp(&symbol[*start..*end]).is_ok_and(|node| node.head() == Some("instances"))
        })
    else {
        return Ok(symbol.to_owned());
    };
    let instances = &symbol[instances_start..instances_end];
    let mut edits = Vec::new();
    for (project_start, project_end) in find_direct_child_blocks(instances, "instances") {
        let project = parse_sexp(&instances[project_start..project_end])?;
        let named = project.head() == Some("project")
            && project
                .get(1)
                .and_then(SexpNode::as_str)
                .is_some_and(|name| dropped.iter().any(|drop| drop == name));
        if named {
            let (start, end) = deletion_span(
                symbol,
                instances_start + project_start,
                instances_start + project_end,
            );
            edits.push(SexpEdit::delete(start, end));
        }
    }
    Ok(apply_edits(symbol.to_owned(), edits))
}

/// Remove the symbol's `(instances …)` block when it holds no `(project …)`
/// block, which is how KiCad saves a symbol with no instances.
fn remove_empty_instances(symbol: &str) -> Result<String, SexpError> {
    let Some((start, end)) =
        find_direct_child_blocks(symbol, "symbol")
            .into_iter()
            .find(|(start, end)| {
                parse_sexp(&symbol[*start..*end]).is_ok_and(|node| node.head() == Some("instances"))
            })
    else {
        return Ok(symbol.to_owned());
    };
    let instances = parse_sexp(&symbol[start..end])?;
    if instances
        .children()
        .is_some_and(|children| children.len() > 1)
    {
        return Ok(symbol.to_owned());
    }
    let (start, end) = deletion_span(symbol, start, end);
    Ok(apply_edits(
        symbol.to_owned(),
        vec![SexpEdit::delete(start, end)],
    ))
}

fn insert_symbol_instance_path(
    symbol: &str,
    project_name: &str,
    path: &str,
    reference: &str,
    unit: u32,
) -> Result<String, SexpError> {
    let direct = find_direct_child_blocks(symbol, "symbol");
    let instances = direct.iter().find_map(|(start, end)| {
        parse_sexp(&symbol[*start..*end])
            .ok()
            .filter(|node| node.head() == Some("instances"))
            .map(|_| (*start, *end))
    });
    let project_name_escaped = escape_string(project_name);
    let path_escaped = escape_string(path);
    let reference_escaped = escape_string(reference);

    if let Some((instances_start, instances_end)) = instances {
        let instances_source = &symbol[instances_start..instances_end];
        let projects = find_direct_child_blocks(instances_source, "instances");
        if let Some((project_start, project_end)) = projects.iter().find_map(|(start, end)| {
            let node = parse_sexp(&instances_source[*start..*end]).ok()?;
            (node.head() == Some("project")
                && node.get(1).and_then(SexpNode::as_str) == Some(project_name))
            .then_some((*start, *end))
        }) {
            let project_source = &instances_source[project_start..project_end];
            let closing = closing_line_start(project_source)?;
            let closing_indent = closing_indent(project_source, closing)?;
            let unit_indent = indentation_unit(closing_indent);
            let path_indent = format!("{closing_indent}{unit_indent}");
            let field_indent = format!("{path_indent}{unit_indent}");
            let prefix = insertion_prefix(project_source, closing);
            let insertion = format!(
                "{prefix}{path_indent}(path \"{path_escaped}\"\n{field_indent}(reference \"{reference_escaped}\")\n{field_indent}(unit {unit})\n{path_indent})\n"
            );
            return Ok(apply_edits(
                symbol.to_owned(),
                vec![SexpEdit::insert(
                    instances_start + project_start + closing,
                    insertion,
                )],
            ));
        }

        let closing = closing_line_start(instances_source)?;
        let closing_indent = closing_indent(instances_source, closing)?;
        let unit_indent = indentation_unit(closing_indent);
        let project_indent = format!("{closing_indent}{unit_indent}");
        let path_indent = format!("{project_indent}{unit_indent}");
        let field_indent = format!("{path_indent}{unit_indent}");
        let prefix = insertion_prefix(instances_source, closing);
        let insertion = format!(
            "{prefix}{project_indent}(project \"{project_name_escaped}\"\n{path_indent}(path \"{path_escaped}\"\n{field_indent}(reference \"{reference_escaped}\")\n{field_indent}(unit {unit})\n{path_indent})\n{project_indent})\n"
        );
        return Ok(apply_edits(
            symbol.to_owned(),
            vec![SexpEdit::insert(instances_start + closing, insertion)],
        ));
    }

    let closing = closing_line_start(symbol)?;
    let closing_indent = closing_indent(symbol, closing)?;
    let unit_indent = indentation_unit(closing_indent);
    let instances_indent = direct
        .first()
        .map(|(start, _)| line_indent(symbol, *start))
        .unwrap_or_else(|| format!("{closing_indent}{unit_indent}"));
    let project_indent = format!("{instances_indent}{unit_indent}");
    let path_indent = format!("{project_indent}{unit_indent}");
    let field_indent = format!("{path_indent}{unit_indent}");
    let prefix = insertion_prefix(symbol, closing);
    let insertion = format!(
        "{prefix}{instances_indent}(instances\n{project_indent}(project \"{project_name_escaped}\"\n{path_indent}(path \"{path_escaped}\"\n{field_indent}(reference \"{reference_escaped}\")\n{field_indent}(unit {unit})\n{path_indent})\n{project_indent})\n{instances_indent})\n"
    );
    Ok(apply_edits(
        symbol.to_owned(),
        vec![SexpEdit::insert(closing, insertion)],
    ))
}

fn closing_line_start(source: &str) -> Result<usize, SexpError> {
    let closing = source.rfind(')').ok_or_else(|| {
        SexpError::InvalidValue("S-expression block has no closing parenthesis".to_owned())
    })?;
    let line_start = source[..closing].rfind('\n').map_or(0, |line| line + 1);
    if source[line_start..closing].chars().all(char::is_whitespace) {
        Ok(line_start)
    } else {
        Ok(closing)
    }
}

fn closing_indent(source: &str, line_start: usize) -> Result<&str, SexpError> {
    let closing = source[line_start..]
        .find(')')
        .map(|offset| line_start + offset)
        .ok_or_else(|| {
            SexpError::InvalidValue("S-expression block has no closing parenthesis".to_owned())
        })?;
    let indent = &source[line_start..closing];
    if !indent.chars().all(char::is_whitespace) {
        return Err(SexpError::InvalidValue(
            "S-expression closing parenthesis is not on its own line".to_owned(),
        ));
    }
    Ok(indent)
}

fn insertion_prefix(source: &str, offset: usize) -> &'static str {
    if source[..offset].ends_with('\n') {
        ""
    } else {
        "\n"
    }
}

fn indentation_unit(indent: &str) -> &'static str {
    if indent.is_empty() || indent.contains('\t') {
        "\t"
    } else {
        "  "
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"(kicad_sch
  (version 20250101)
  (wire (pts (xy 0 0) (xy 10 0)) (uuid "wire-a"))
  (junction (at 10 0) (uuid "junction-b"))
  (sheet_instances (path "/" (page "1")))
)"#;

    fn replace_coordinate(source: &str, id: &str, old: &str, new: &str) -> SchematicCommand {
        let id = ItemId::new(id).expect("fixture ID is valid");
        let items = document_items(source).expect("fixture parses");
        let before = require_item(&items, &id)
            .expect("fixture item exists")
            .source;
        let after = before.replace(old, new);
        SchematicCommand::replace_item(source, id, after, "Move item")
            .expect("replacement is valid")
    }

    #[test]
    fn restating_the_current_block_commits_as_a_no_op() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        // The caller asks for the coordinate the wire already has.
        let unchanged = replace_coordinate(SOURCE, "wire-a", "10 0", "10 0");

        let outcome = commit_command(&path, &unchanged).expect("no-op command commits");

        assert!(!outcome.changed, "a restated block changes nothing");
        assert_eq!(outcome.previous_revision, outcome.revision);
        assert_eq!(
            std::fs::read_to_string(&path).expect("read result"),
            SOURCE,
            "the document is left byte-for-byte alone"
        );
    }

    #[test]
    fn an_effective_command_reports_changed() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let moved = replace_coordinate(SOURCE, "wire-a", "10 0", "20 0");

        let outcome = commit_command(&path, &moved).expect("command commits");

        assert!(outcome.changed);
        assert_ne!(outcome.previous_revision, outcome.revision);
    }

    #[test]
    fn a_change_absent_on_both_sides_is_still_refused() {
        let id = ItemId::new("wire-a").expect("fixture ID is valid");
        let error = SchematicCommand::from_changes(
            SOURCE,
            "Neither insert nor delete",
            vec![ItemChange {
                id,
                before: None,
                after: None,
                anchor: ItemAnchor::BeforeFooter,
                line_break: None,
            }],
        )
        .expect_err("a change that is absent on both sides cannot be applied");

        assert!(matches!(error, SexpError::InvalidValue(_)), "{error:?}");
    }

    #[test]
    fn the_inverse_of_a_no_op_still_commits() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let unchanged = replace_coordinate(SOURCE, "wire-a", "10 0", "10 0");

        let outcome = commit_command(&path, &unchanged).expect("no-op command commits");
        let undone = commit_command(&path, &outcome.inverse).expect("undo of a no-op commits");

        assert!(!undone.changed);
        assert_eq!(std::fs::read_to_string(&path).expect("read result"), SOURCE);
    }

    #[test]
    fn document_revision_is_deterministic_and_content_sensitive() {
        assert_eq!(DocumentRevision::of(SOURCE), DocumentRevision::of(SOURCE));
        assert_ne!(
            DocumentRevision::of(SOURCE),
            DocumentRevision::of(&SOURCE.replace("10 0", "20 0"))
        );
    }

    #[test]
    fn disjoint_stale_commands_rebase_safely() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let wire = replace_coordinate(SOURCE, "wire-a", "10 0", "20 0");
        let junction = replace_coordinate(SOURCE, "junction-b", "10 0", "30 0");

        let first = commit_command(&path, &wire).expect("first command commits");
        let second = commit_command(&path, &junction).expect("disjoint command rebases");

        assert!(!first.rebased);
        assert!(second.rebased);
        let result = std::fs::read_to_string(path).expect("read result");
        assert!(result.contains("(xy 20 0)"));
        assert!(result.contains("(at 30 0)"));
    }

    #[test]
    fn strict_command_refuses_an_unrelated_document_change() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let strict_insert = SchematicCommand::insert_item(
            SOURCE,
            r#"(label "STRICT" (at 5 5 0) (uuid "strict-label"))"#,
            ItemAnchor::BeforeFooter,
            "Add document-wide unique item",
        )
        .expect("insert prepares")
        .requiring_unchanged_document();
        let unrelated = replace_coordinate(SOURCE, "wire-a", "10 0", "20 0");

        commit_command(&path, &unrelated).expect("unrelated command commits");
        let error = commit_command(&path, &strict_insert).expect_err("strict command conflicts");

        assert!(matches!(error, SexpError::Conflict { .. }));
        let result = std::fs::read_to_string(path).expect("read result");
        assert!(result.contains("(xy 20 0)"));
        assert!(!result.contains("strict-label"));
    }

    #[test]
    fn same_item_stale_command_reports_item_conflict() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let first = replace_coordinate(SOURCE, "wire-a", "10 0", "20 0");
        let second = replace_coordinate(SOURCE, "wire-a", "10 0", "30 0");

        commit_command(&path, &first).expect("first command commits");
        let error = commit_command(&path, &second).expect_err("same item must conflict");

        assert!(matches!(error, SexpError::ItemConflict { .. }));
        assert!(
            std::fs::read_to_string(path)
                .expect("read result")
                .contains("(xy 20 0)")
        );
    }

    #[test]
    fn inverse_command_undoes_without_reverting_unrelated_change() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let wire = replace_coordinate(SOURCE, "wire-a", "10 0", "20 0");
        let junction = replace_coordinate(SOURCE, "junction-b", "10 0", "30 0");

        let wire_outcome = commit_command(&path, &wire).expect("wire command commits");
        commit_command(&path, &junction).expect("junction command rebases");
        let undo = commit_command(&path, &wire_outcome.inverse).expect("inverse rebases");

        assert!(undo.rebased);
        let result = std::fs::read_to_string(path).expect("read result");
        assert!(result.contains("(xy 10 0)"));
        assert!(result.contains("(at 30 0)"));
    }

    #[test]
    fn delete_and_inverse_restore_original_order() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let command = SchematicCommand::delete_item(
            SOURCE,
            ItemId::new("wire-a").expect("valid ID"),
            "Delete wire",
        )
        .expect("delete prepares");

        let outcome = commit_command(&path, &command).expect("delete commits");
        assert!(
            !std::fs::read_to_string(&path)
                .expect("read deleted result")
                .contains("wire-a")
        );
        commit_command(&path, &outcome.inverse).expect("undo delete commits");

        let result = std::fs::read_to_string(path).expect("read restored result");
        assert_eq!(result, SOURCE);
        assert!(
            result.find("wire-a").expect("wire restored")
                < result.find("junction-b").expect("junction remains")
        );
    }

    #[test]
    fn multi_delete_inverse_restores_adjacent_items_before_footer_in_order() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let command = SchematicCommand::delete_items(
            SOURCE,
            [
                ItemId::new("wire-a").expect("valid ID"),
                ItemId::new("junction-b").expect("valid ID"),
            ],
            "Delete items",
        )
        .expect("multi-delete prepares");

        let outcome = commit_command(&path, &command).expect("multi-delete commits");
        let deleted = std::fs::read_to_string(&path).expect("read deleted result");
        assert!(!deleted.contains("wire-a"));
        assert!(!deleted.contains("junction-b"));

        commit_command(&path, &outcome.inverse).expect("undo multi-delete commits");
        let restored = std::fs::read_to_string(path).expect("read restored result");
        assert_eq!(restored, SOURCE);
        let wire = restored.find("wire-a").expect("wire restored");
        let junction = restored.find("junction-b").expect("junction restored");
        let footer = restored.find("sheet_instances").expect("footer remains");
        assert!(wire < junction && junction < footer);
    }

    #[test]
    fn insert_and_inverse_remove_only_inserted_item() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("design.kicad_sch");
        std::fs::write(&path, SOURCE).expect("write fixture");
        let inserted = r#"(label "NEW" (at 5 5 0) (uuid "label-c"))"#;
        let command = SchematicCommand::insert_item(
            SOURCE,
            inserted,
            ItemAnchor::Before(ItemId::new("junction-b").expect("valid ID")),
            "Add label",
        )
        .expect("insert prepares");

        let outcome = commit_command(&path, &command).expect("insert commits");
        let inserted_source = std::fs::read_to_string(&path).expect("read inserted result");
        assert!(
            inserted_source.find("label-c").expect("label inserted")
                < inserted_source
                    .find("junction-b")
                    .expect("junction remains")
        );

        commit_command(&path, &outcome.inverse).expect("undo insert commits");
        assert!(
            !std::fs::read_to_string(path)
                .expect("read undo result")
                .contains("label-c")
        );
    }

    #[test]
    fn indented_formatter_insertion_has_an_exact_inverse() {
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), SOURCE).expect("write fixture");
        let command = SchematicCommand::insert_item(
            SOURCE,
            "\n  (label \"FORMATTED\" (at 5 5 0) (uuid \"formatted-label\"))\n",
            ItemAnchor::BeforeFooter,
            "Add formatted label",
        )
        .expect("insert prepares");

        let outcome = commit_command(path.path(), &command).expect("insert commits");
        commit_command(path.path(), &outcome.inverse).expect("inverse matches inserted block");

        assert_eq!(std::fs::read_to_string(path.path()).unwrap(), SOURCE);
    }

    #[test]
    fn end_insertion_uses_sibling_indentation_and_preserves_root_closing_indent() {
        let command = SchematicCommand::insert_item(
            SOURCE,
            r#"(label "END" (at 5 5 0) (uuid "label-end"))"#,
            ItemAnchor::EndOfDocument,
            "Add ending label",
        )
        .expect("insert prepares");
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), SOURCE).expect("write fixture");

        commit_command(path.path(), &command).expect("insert commits");

        let result = std::fs::read_to_string(path.path()).expect("read result");
        assert!(result.contains("\n  (label \"END\""));
        assert!(result.ends_with("\n)"));
        parse_sexp(&result).expect("result remains valid S-expression");
    }

    #[test]
    fn property_command_preserves_item_format_and_escapes_value() {
        let source = r#"(kicad_sch
	(symbol
		(lib_id "Device:R")
		(property "Reference" "R1" (at 1 2 0))
		(property "Value" "10k" (at 1 3 0))
		(uuid "symbol-a"))
)"#;
        let command = SchematicCommand::set_property(
            source,
            ItemId::new("symbol-a").expect("valid ID"),
            "Value",
            "4.7k \"precision\"",
            "Edit value",
        )
        .expect("property command prepares");
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), source).expect("write fixture");

        let outcome = commit_command(path.path(), &command).expect("property edit commits");
        let edited = std::fs::read_to_string(path.path()).expect("read edited source");
        assert!(edited.contains(r#"(property "Value" "4.7k \"precision\"" (at 1 3 0))"#));
        assert!(edited.contains("\t\t(lib_id \"Device:R\")"));

        commit_command(path.path(), &outcome.inverse).expect("property undo commits");
        assert_eq!(
            std::fs::read_to_string(path.path()).expect("read restored source"),
            source
        );
    }

    #[test]
    fn symbol_instance_patch_is_targeted_parseable_and_idempotent() {
        let source = r#"(kicad_sch
	(symbol
		(lib_id "Device:R")
		(at 10 20 0)
		(unit 1)
		(property "Reference" "R1" (at 10 20 0))
		(uuid "symbol-a")
	)
	(symbol
		(lib_id "Device:C")
		(at 30 40 0)
		(unit 2)
		(property "Reference" "C1" (at 30 40 0))
		(uuid "symbol-b")
		(instances
			(project "other"
				(path "/other" (reference "C1") (unit 2))
			)
		)
	)
	(sheet_instances (path "/" (page "1")))
)"#;
        let command = SchematicCommand::ensure_symbol_instance_path(
            source,
            "demo",
            "/root/sheet",
            "Link child symbols",
        )
        .expect("patch prepares")
        .expect("symbols need patching");

        assert_eq!(command.changes.len(), 2);
        let path = Path::new("child.kicad_sch");
        let (patched, _) = prepare_command(path, source, &command).expect("patch applies");
        parse_sexp(&patched).expect("patched schematic parses");
        assert_eq!(patched.matches("(project \"demo\"").count(), 2);
        assert_eq!(patched.matches("(path \"/root/sheet\"").count(), 2);
        assert!(patched.contains("(reference \"R1\")"));
        assert!(patched.contains("(reference \"C1\")"));
        assert!(patched.contains("(unit 2)"));
        assert!(patched.contains("(project \"other\""));
        assert!(
            SchematicCommand::ensure_symbol_instance_path(
                &patched,
                "demo",
                "/root/sheet",
                "Link child symbols",
            )
            .expect("idempotence check succeeds")
            .is_none()
        );
    }

    /// The plural form's edits are covered by the sheet tools' tests on the
    /// eeschema-saved nested fixture; this is its one guard, which fires
    /// before any text is read.
    #[test]
    fn an_empty_symbol_instance_set_is_refused_before_reading() {
        let error = SchematicCommand::ensure_symbol_instance_paths("", "demo", &[], "Link")
            .expect_err("an empty set is refused");
        assert!(matches!(error, SexpError::InvalidValue(_)), "{error}");
    }

    #[test]
    fn symbol_instance_set_prunes_only_the_named_project() {
        let source = r#"(kicad_sch
	(symbol
		(lib_id "Device:R")
		(at 10 20 0)
		(unit 1)
		(property "Reference" "R1" (at 10 20 0))
		(uuid "symbol-a")
		(instances
			(project "demo"
				(path "/root/gone"
					(reference "R1")
					(unit 1)
				)
				(path "/root/live"
					(reference "R7")
					(unit 1)
				)
				(path "/root/live"
					(reference "R1")
					(unit 1)
				)
			)
			(project "child"
				(path "/fossil"
					(reference "R1")
					(unit 1)
				)
			)
		)
	)
	(sheet_instances (path "/" (page "1")))
)"#;
        let wanted = ["/root/live".to_owned(), "/root/new".to_owned()];
        let command =
            SchematicCommand::set_symbol_instance_paths(source, "demo", &wanted, "Reconcile")
                .expect("reconcile prepares")
                .expect("the symbol needs reconciling");
        let (patched, _) =
            prepare_command(Path::new("child.kicad_sch"), source, &command).expect("applies");
        parse_sexp(&patched).expect("reconciled schematic parses");

        assert!(!patched.contains("/root/gone"));
        assert_eq!(patched.matches("(path \"/root/live\"").count(), 1);
        // The first kept entry keeps its own reference.
        assert!(patched.contains("(path \"/root/live\"\n\t\t\t\t\t(reference \"R7\")"));
        assert_eq!(patched.matches("(path \"/root/new\"").count(), 1);
        assert!(patched.contains("(project \"child\"\n\t\t\t\t(path \"/fossil\""));
        assert!(
            !patched.contains("\n\n"),
            "removed paths leave no blank lines"
        );
        assert!(
            SchematicCommand::set_symbol_instance_paths(&patched, "demo", &wanted, "Reconcile")
                .expect("idempotence check succeeds")
                .is_none()
        );
        assert!(
            SchematicCommand::set_symbol_instance_paths(source, "demo", &[], "Reconcile").is_err()
        );
    }

    /// Eeschema's save of a leaf whose two symbols record `owner` at both
    /// placements of the sheet, `""` at the leaf's own uuid and `other` from a
    /// project elsewhere: see `tests/fixtures/instance_repair/README.md`.
    #[test]
    fn symbol_instance_repair_drops_the_named_projects_whole() {
        let source = include_str!("../tests/fixtures/instance_repair/leaf.kicad_sch");
        let owner = [
            "/0283ae14-46d1-4035-9465-08c9d058cabd/b0fe0e7a-f8ee-431e-b018-f905325d2651".to_owned(),
            "/0283ae14-46d1-4035-9465-08c9d058cabd/df588be5-ee17-47a5-bff4-d80bef7e7401".to_owned(),
        ];
        let dropped = [String::new(), "other".to_owned()];
        let command = SchematicCommand::repair_symbol_instances(
            source,
            &[("owner", &owner)],
            &dropped,
            "Repair",
        )
        .expect("repair prepares")
        .expect("the symbols need repairing");
        let (patched, _) =
            prepare_command(Path::new("leaf.kicad_sch"), source, &command).expect("applies");

        // The sheet less each dropped project's block, cut out line by line
        // here: every other byte stays.
        let mut expected = source.to_owned();
        for project in ["\"\"", "\"other\""] {
            let open = format!("\n\t\t\t(project {project}\n");
            while let Some(start) = expected.find(&open) {
                let end =
                    start + expected[start..].find("\n\t\t\t)\n").unwrap() + "\n\t\t\t)".len();
                expected.replace_range(start..end, "");
            }
        }
        assert_ne!(expected, source, "the fixture records both projects");
        assert_eq!(patched, expected);
        assert!(
            SchematicCommand::repair_symbol_instances(
                &patched,
                &[("owner", &owner)],
                &dropped,
                "Repair"
            )
            .expect("idempotence check succeeds")
            .is_none()
        );
        assert!(
            SchematicCommand::repair_symbol_instances(
                source,
                &[("owner", &owner)],
                &["owner".to_owned()],
                "Repair"
            )
            .is_err()
        );
    }

    /// Eeschema's save of a leaf placed twice in project `old`, annotated R1
    /// and R2 at one placement and R3 and R4 at the other, after the project
    /// was renamed `new` by renaming its files. Each path the repair adds
    /// takes the dropped record's reference: the result is the leaf as
    /// eeschema saves it in project `new`, every record renamed and kept.
    #[test]
    fn symbol_instance_repair_carries_a_dropped_records_reference() {
        let source = include_str!("../tests/fixtures/instance_repair/renamed_leaf.kicad_sch");
        let paths = [
            "/4e248827-0def-461b-af97-fa182d8a4130/24f983cc-504c-4e18-bfb8-690f4a305c3f".to_owned(),
            "/4e248827-0def-461b-af97-fa182d8a4130/9b6ba800-6b78-4f4d-9f50-4a619da31709".to_owned(),
        ];
        let command = SchematicCommand::repair_symbol_instances(
            source,
            &[("new", &paths)],
            &["old".to_owned()],
            "Repair",
        )
        .expect("repair prepares")
        .expect("the symbols need repairing");
        let (patched, _) =
            prepare_command(Path::new("leaf.kicad_sch"), source, &command).expect("applies");
        assert_eq!(
            patched,
            source.replace("(project \"old\"", "(project \"new\"")
        );
    }

    #[test]
    fn nested_sheet_pin_insert_and_inverse_restore_exact_source() {
        let source = r#"(kicad_sch
	(uuid "root")
	(sheet
		(at 10 20)
		(size 80 50)
		(uuid "sheet-a")
		(instances (project "demo" (path "/root" (page "2"))))
	)
)"#;
        let pin = crate::schematic::format_sheet_pin(
            "ENABLE",
            crate::schematic::SheetPinType::Input,
            90.0,
            25.4,
            180.0,
        );
        let command = SchematicCommand::insert_sheet_pin(
            source,
            ItemId::new("sheet-a").unwrap(),
            &pin,
            "Add sheet pin",
        )
        .expect("pin command prepares");
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(file.path(), source).expect("write fixture");

        let outcome = commit_command(file.path(), &command).expect("pin commits");
        let edited = std::fs::read_to_string(file.path()).unwrap();
        parse_sexp(&edited).expect("edited source parses");
        assert!(edited.contains("(pin \"ENABLE\" input"));
        assert!(edited.find("(pin \"ENABLE\"").unwrap() < edited.find("(instances").unwrap());
        commit_command(file.path(), &outcome.inverse).expect("pin inverse commits");
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), source);
    }

    #[test]
    fn before_footer_anchor_keeps_items_ahead_of_instance_tables() {
        let inserted = r#"(label "NEW" (at 5 5 0) (uuid "label-footer"))"#;
        let command =
            SchematicCommand::insert_item(SOURCE, inserted, ItemAnchor::BeforeFooter, "Add label")
                .expect("insert prepares");
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), SOURCE).expect("write fixture");

        commit_command(path.path(), &command).expect("insert commits");

        let result = std::fs::read_to_string(path.path()).expect("read result");
        assert!(
            result.find("label-footer").expect("label inserted")
                < result
                    .find("sheet_instances")
                    .expect("footer remains present")
        );
    }

    /// KiCad writes `(rule_area …)` with no UUID of its own; the UUID of its
    /// polyline is its identity. Without that a rule area could be neither
    /// inserted nor deleted through a command.
    #[test]
    fn rule_area_is_identified_by_its_polyline_uuid() {
        let inserted = "(rule_area\n  (polyline\n    (pts (xy 0 0) (xy 5 0) (xy 5 5))\n    (uuid \"rule-poly\")\n  )\n)";
        let command =
            SchematicCommand::insert_item(SOURCE, inserted, ItemAnchor::BeforeFooter, "Add area")
                .expect("a rule area insert prepares");
        assert_eq!(command.changes[0].id.as_str(), "rule-poly");
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), SOURCE).expect("write fixture");

        let outcome = commit_command(path.path(), &command).expect("insert commits");
        let result = std::fs::read_to_string(path.path()).expect("read result");
        assert!(result.contains("(rule_area"));
        commit_command(path.path(), &outcome.inverse).expect("the inverse deletes it again");
        assert_eq!(std::fs::read_to_string(path.path()).unwrap(), SOURCE);
    }

    /// Eeschema's save of a sheet with one rule area, whose only UUID is on
    /// its polyline: see `tests/fixtures/rule_area/README.md`. Deleting the
    /// rule area by that UUID removes exactly its block, and the inverse
    /// restores the sheet byte for byte.
    #[test]
    fn kicad_rule_area_deletes_by_its_polyline_uuid() {
        let source = include_str!("../tests/fixtures/rule_area/sparse.kicad_sch");
        let id = ItemId::new("19fd901d-1fef-4757-84ca-8613c1908b96").expect("item id");
        let command = SchematicCommand::delete_item(source, id, "Delete area")
            .expect("the rule area is found by its polyline UUID");
        let path = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(path.path(), source).expect("write fixture");

        let outcome = commit_command(path.path(), &command).expect("delete commits");
        let result = std::fs::read_to_string(path.path()).expect("read result");
        let start = source
            .find("\t(rule_area")
            .expect("fixture has a rule area");
        let end =
            start + source[start..].find("\n\t)\n").expect("rule area ends") + "\n\t)\n".len();
        let mut expected = source.to_owned();
        expected.replace_range(start..end, "");
        assert_eq!(result, expected);

        commit_command(path.path(), &outcome.inverse).expect("the inverse restores it");
        assert_eq!(std::fs::read_to_string(path.path()).unwrap(), source);
    }

    /// Only a rule area falls back to its polyline's UUID: any other item
    /// whose only UUID is nested inside it stays without an ID, and an
    /// insert of it is still refused.
    #[test]
    fn rule_area_fallback_is_only_for_rule_areas() {
        let item =
            "(graphic\n  (polyline\n    (pts (xy 0 0) (xy 5 0))\n    (uuid \"nested\")\n  )\n)";
        assert_eq!(block_id(item).expect("the item parses"), None);
        let refused =
            SchematicCommand::insert_item(SOURCE, item, ItemAnchor::BeforeFooter, "Add item")
                .expect_err("an item with no UUID of its own is refused");
        assert!(matches!(refused, SexpError::MissingNode(_)), "{refused:?}");
    }

    /// A rule area that carries its own `(uuid …)` keeps it; the polyline's
    /// UUID is only the fallback.
    #[test]
    fn rule_area_own_uuid_wins_over_its_polyline_uuid() {
        let item = "(rule_area\n  (polyline\n    (pts (xy 0 0) (xy 5 0) (xy 5 5))\n    (uuid \"rule-poly\")\n  )\n  (uuid \"rule-own\")\n)";
        let id = block_id(item)
            .expect("the item parses")
            .expect("the rule area has an ID");
        assert_eq!(id.as_str(), "rule-own");
    }

    /// An eeschema 10.0 save with one sheet, its instance and the footer.
    const HIERARCHY: &str = include_str!("../tests/fixtures/kicad10_repaired_hierarchy.kicad_sch");
    const HIERARCHY_SHEET: &str = "69438399-b031-4c68-b689-4f022e07126c";

    /// KiCad's CRLF save of an LF fixture. On Windows, `kicad-cli sch upgrade
    /// --force` writes every line of these fixtures with CRLF (checked
    /// 2026-12-14): 10.0.9 re-saves `instance_repair/leaf.kicad_sch` as exactly
    /// this form; 10.0.8 and 10.0.9 re-save `HIERARCHY` as this form with two
    /// changes of their own (the project name blanked outside its project,
    /// `(embedded_fonts no)` dropped).
    fn crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    fn bare_lf_count(text: &str) -> usize {
        text.match_indices('\n')
            .filter(|(index, _)| *index == 0 || text.as_bytes()[index - 1] != b'\r')
            .count()
    }

    /// `command`, prepared for `lf` and for its CRLF save, writes the same
    /// text in each file's line ending, and its inverse restores the CRLF file
    /// byte for byte.
    fn assert_writes_crlf_into_crlf(lf: &str, command: impl Fn(&str) -> SchematicCommand) {
        let path = Path::new("design.kicad_sch");
        let (lf_result, _) = prepare_command(path, lf, &command(lf)).expect("LF prepares");
        let source = crlf(lf);
        let (result, outcome) =
            prepare_command(path, &source, &command(&source)).expect("CRLF prepares");
        assert_eq!(bare_lf_count(&result), 0, "{result:?}");
        assert_eq!(result, crlf(&lf_result));
        let (restored, _) = prepare_command(path, &result, &outcome.inverse).expect("undo applies");
        assert_eq!(restored, source);
    }

    #[test]
    fn an_inserted_item_takes_the_files_line_ending_at_every_anchor() {
        assert_eq!(crate::writer::line_ending(&crlf(HIERARCHY)), Some("\r\n"));
        let wire = crate::schematic::format_wire_with_uuid(10.0, 10.0, 20.0, 10.0, "wire-new");
        for anchor in [
            ItemAnchor::Before(ItemId::new(HIERARCHY_SHEET).unwrap()),
            ItemAnchor::BeforeFooter,
            ItemAnchor::EndOfDocument,
        ] {
            assert_writes_crlf_into_crlf(HIERARCHY, |source| {
                // A formatter's leading and trailing line breaks, as callers pass them.
                SchematicCommand::insert_item(
                    source,
                    format!("\n\t{wire}\n"),
                    anchor.clone(),
                    "Add",
                )
                .unwrap()
            });
        }
    }

    #[test]
    fn a_sheet_pin_takes_the_files_line_ending() {
        let pin = crate::schematic::format_sheet_pin(
            "DATA",
            crate::schematic::SheetPinType::Input,
            50.0,
            60.0,
            180.0,
        );
        assert_writes_crlf_into_crlf(HIERARCHY, |source| {
            SchematicCommand::insert_sheet_pin(
                source,
                ItemId::new(HIERARCHY_SHEET).unwrap(),
                &pin,
                "Add pin",
            )
            .unwrap()
        });
    }

    #[test]
    fn symbol_instance_paths_take_the_files_line_ending() {
        let leaf = include_str!("../tests/fixtures/instance_repair/leaf.kicad_sch");
        assert_writes_crlf_into_crlf(leaf, |source| {
            SchematicCommand::ensure_symbol_instance_path(source, "demo", "/a/b", "Link")
                .unwrap()
                .expect("both symbols need the path")
        });
    }

    /// A replacement built with LF that restates a CRLF item is the item as
    /// it stands: nothing changes.
    #[test]
    fn an_lf_restatement_of_a_crlf_item_changes_nothing() {
        let source = crlf(HIERARCHY);
        let id = ItemId::new(HIERARCHY_SHEET).unwrap();
        let items = document_items(HIERARCHY).unwrap();
        let lf_block = require_item(&items, &id).unwrap().source.to_owned();
        let command = SchematicCommand::replace_item(&source, id, lf_block, "Restate").unwrap();

        let (result, outcome) =
            prepare_command(Path::new("design.kicad_sch"), &source, &command).unwrap();
        assert!(!outcome.changed);
        assert_eq!(result, source);
    }

    /// An item given with a raw line break inside a quoted string keeps it:
    /// it is part of the value. The lines around it take the file's ending.
    #[test]
    fn a_line_break_inside_a_string_stays_as_given() {
        let source = crlf(HIERARCHY);
        let path = Path::new("design.kicad_sch");
        let text = "(text \"first\nsecond\"\n\t\t(exclude_from_sim no)\n\t\t(at 10 10 0)\n\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n\t\t)\n\t\t(uuid \"text-new\")\n\t)";
        let command = SchematicCommand::insert_item(
            &source,
            format!("\n\t{text}\n"),
            ItemAnchor::BeforeFooter,
            "Add",
        )
        .unwrap();
        let (result, outcome) = prepare_command(path, &source, &command).unwrap();
        assert!(result.contains("(text \"first\nsecond\"\r\n\t\t(exclude_from_sim no)\r\n"));
        assert_eq!(bare_lf_count(&result), 1);
        assert_eq!(crate::writer::line_ending(&result), Some("\r\n"));
        let items = document_items(&result).unwrap();
        let id = ItemId::new("text-new").unwrap();
        let written = parse_sexp(require_item(&items, &id).unwrap().source).unwrap();
        assert_eq!(
            written.children().unwrap()[1].as_str(),
            Some("first\nsecond")
        );
        let (restored, _) = prepare_command(path, &result, &outcome.inverse).unwrap();
        assert_eq!(restored, source);
    }

    /// Replacing the only LF block of a mixed sheet leaves it all CRLF; undo
    /// still puts that block back with its LF lines.
    #[test]
    fn undo_restores_the_bytes_when_the_edit_changed_the_files_line_ending() {
        let path = Path::new("design.kicad_sch");
        let id = ItemId::new(HIERARCHY_SHEET).unwrap();
        let crlf_source = crlf(HIERARCHY);
        let items = document_items(&crlf_source).unwrap();
        let crlf_block = require_item(&items, &id).unwrap().source.to_owned();
        let source = crlf_source.replacen(&crlf_block, &crlf_block.replace("\r\n", "\n"), 1);
        assert_eq!(crate::writer::line_ending(&source), None);

        let one_line = crlf_block.replace("\r\n", " ");
        let command = SchematicCommand::replace_item(&source, id, one_line, "Flatten").unwrap();
        let (edited, outcome) = prepare_command(path, &source, &command).unwrap();
        assert_eq!(crate::writer::line_ending(&edited), Some("\r\n"));
        assert!(outcome.inverse.verbatim);
        let (restored, _) = prepare_command(path, &edited, &outcome.inverse).unwrap();
        assert_eq!(restored, source);
    }

    /// Undo of a deletion puts the item's line back with the line break it
    /// had: in a CRLF sheet, in a sheet where that line was the only LF one,
    /// and in a mixed sheet that stays mixed.
    #[test]
    fn undo_of_a_deletion_restores_the_lines_break() {
        let path = Path::new("design.kicad_sch");
        let id = ItemId::new(HIERARCHY_SHEET).unwrap();
        let crlf_source = crlf(HIERARCHY);
        let items = document_items(&crlf_source).unwrap();
        let crlf_block = require_item(&items, &id).unwrap().source.to_owned();
        let lf_line = crlf_source.replacen(
            &format!("{crlf_block}\r\n"),
            &format!("{}\n", crlf_block.replace("\r\n", "\n")),
            1,
        );
        assert_eq!(crate::writer::line_ending(&lf_line), None);
        for source in [crlf_source.clone(), lf_line, mixed_hierarchy()] {
            let command = SchematicCommand::delete_items(&source, [id.clone()], "Delete").unwrap();
            let (edited, outcome) = prepare_command(path, &source, &command).unwrap();
            assert!(!edited.contains(HIERARCHY_SHEET));
            let (restored, _) = prepare_command(path, &edited, &outcome.inverse).unwrap();
            assert_eq!(restored, source);
        }
    }

    #[test]
    fn a_line_break_other_than_lf_or_crlf_is_refused() {
        let wire = crate::schematic::format_wire_with_uuid(10.0, 10.0, 20.0, 10.0, "wire-new");
        let mut command =
            SchematicCommand::insert_item(HIERARCHY, wire, ItemAnchor::BeforeFooter, "Add")
                .unwrap();
        command.changes[0].line_break = Some("\n)(".to_owned());
        let path = Path::new("never-written.kicad_sch");
        let error = commit_command(path, &command).unwrap_err();
        assert!(matches!(error, SexpError::InvalidValue(_)), "{error:?}");
        let error = prepare_command(path, HIERARCHY, &command).unwrap_err();
        assert!(matches!(error, SexpError::InvalidValue(_)), "{error:?}");
    }

    /// A property value with line breaks is written escaped, on one line, and
    /// reads back whole.
    #[test]
    fn a_property_value_with_line_breaks_is_escaped() {
        let id = ItemId::new(HIERARCHY_SHEET).unwrap();
        let command =
            SchematicCommand::set_property(HIERARCHY, id.clone(), "Sheetname", "A\r\nB", "Rename")
                .unwrap();
        let (result, _) =
            prepare_command(Path::new("design.kicad_sch"), HIERARCHY, &command).unwrap();
        assert!(!result.contains('\r'));
        assert!(result.contains(r#"(property "Sheetname" "A\r\nB""#));
        let items = document_items(&result).unwrap();
        let sheet = parse_sexp(require_item(&items, &id).unwrap().source).unwrap();
        assert_eq!(sheet.property_value("Sheetname"), Some("A\r\nB"));
    }

    /// A sheet an older writer left with both line endings: its CRLF save with
    /// one LF line.
    fn mixed_hierarchy() -> String {
        let mixed = crlf(HIERARCHY).replacen("(paper \"A4\")\r\n", "(paper \"A4\")\n", 1);
        assert_eq!(crate::writer::line_ending(&mixed), None);
        mixed
    }

    /// A mixed sheet gets blocks as they are: an item restated as it stands is
    /// no change, and an edit and its undo touch nothing else, byte for byte.
    #[test]
    fn a_mixed_sheet_is_written_as_before() {
        let source = mixed_hierarchy();
        let path = Path::new("design.kicad_sch");
        let id = ItemId::new(HIERARCHY_SHEET).unwrap();
        let items = document_items(&source).unwrap();
        let block = require_item(&items, &id).unwrap().source.to_owned();

        let restated =
            SchematicCommand::replace_item(&source, id.clone(), block, "Restate").unwrap();
        let (result, outcome) = prepare_command(path, &source, &restated).unwrap();
        assert!(!outcome.changed);
        assert_eq!(result, source);

        let renamed =
            SchematicCommand::set_property(&source, id, "Sheetname", "Renamed", "Rename").unwrap();
        let wire = crate::schematic::format_wire_with_uuid(10.0, 10.0, 20.0, 10.0, "wire-new");
        let inserted = SchematicCommand::insert_item(
            &source,
            format!("\n\t{wire}\n"),
            ItemAnchor::BeforeFooter,
            "Add",
        )
        .unwrap();
        for command in [renamed, inserted] {
            let (edited, outcome) = prepare_command(path, &source, &command).unwrap();
            let (restored, _) = prepare_command(path, &edited, &outcome.inverse).unwrap();
            assert_eq!(restored, source);
        }
    }

    #[test]
    fn before_footer_inserts_before_kicad11_net_chains_and_preserves_them() {
        let source =
            include_str!("../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_sch");
        let path = Path::new("net_chains.kicad_sch");
        let chain1_start = source.find("(net_chain \"CHAIN_1\"").unwrap();
        let chain_end = source.find("(sheet_instances").unwrap();
        let original_chains = &source[chain1_start..chain_end];

        let wire = crate::schematic::format_wire_with_uuid(10.0, 10.0, 20.0, 10.0, "wire-chain");
        let inserted = SchematicCommand::insert_item(
            source,
            format!("\n\t{wire}\n"),
            ItemAnchor::BeforeFooter,
            "Add wire",
        )
        .unwrap();
        let (edited, _) = prepare_command(path, source, &inserted).unwrap();
        let wire_pos = edited.find("wire-chain").expect("inserted wire present");
        let edited_chain1 = edited.find("(net_chain \"CHAIN_1\"").unwrap();
        let edited_sheet_instances = edited.find("(sheet_instances").unwrap();
        assert!(
            wire_pos < edited_chain1,
            "new item must precede (net_chain ...)"
        );
        assert_eq!(
            &edited[edited_chain1..edited_sheet_instances],
            original_chains
        );

        let items = document_items(source).unwrap();
        let last_item_id = items
            .iter()
            .rev()
            .find_map(|item| item.id.clone())
            .expect("last UUID-owned item");
        let deleted =
            SchematicCommand::delete_items(source, vec![last_item_id], "Delete last item").unwrap();
        let (after_delete, outcome) = prepare_command(path, source, &deleted).unwrap();
        assert_eq!(
            outcome.inverse.changes[0].anchor,
            ItemAnchor::BeforeFooter,
            "deleting the last item before (net_chain ...) must anchor its inverse BeforeFooter"
        );
        let del_chain1 = after_delete.find("(net_chain \"CHAIN_1\"").unwrap();
        let del_sheet_instances = after_delete.find("(sheet_instances").unwrap();
        assert_eq!(
            &after_delete[del_chain1..del_sheet_instances],
            original_chains
        );

        // Derived variant where only `(net_chain ...)` blocks follow the last
        // UUID-owned item, so the delete-site footer check cannot rely on
        // `(sheet_instances ...)`.
        let sheet_instances_start = source.find("\t(sheet_instances").unwrap();
        let chain_only_footer = format!("{})\n", &source[..sheet_instances_start]);
        let footer_items = document_items(&chain_only_footer).unwrap();
        let footer_last_id = footer_items
            .iter()
            .rev()
            .find_map(|item| item.id.clone())
            .expect("last UUID-owned item before net_chain-only footer");
        let deleted_only = SchematicCommand::delete_items(
            &chain_only_footer,
            vec![footer_last_id],
            "Delete last item before net_chain footer",
        )
        .unwrap();
        let (after_delete_only, outcome_only) =
            prepare_command(path, &chain_only_footer, &deleted_only).unwrap();
        assert_eq!(
            outcome_only.inverse.changes[0].anchor,
            ItemAnchor::BeforeFooter,
            "deleting the last item when only (net_chain ...) follows must anchor BeforeFooter"
        );
        let (restored, _) =
            prepare_command(path, &after_delete_only, &outcome_only.inverse).unwrap();
        assert_eq!(restored, chain_only_footer);
    }
}
