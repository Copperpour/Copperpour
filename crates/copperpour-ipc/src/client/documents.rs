//! Open documents, editor state, selection and board/document queries.

use super::*;

pub(super) fn board_document_path(
    document: &kiapi::common::types::DocumentSpecifier,
) -> Option<PathBuf> {
    use kiapi::common::types::document_specifier::Identifier;

    let Identifier::BoardFilename(filename) = document.identifier.as_ref()? else {
        return None;
    };
    let path = PathBuf::from(filename);
    if path.is_absolute() {
        return Some(path);
    }
    document
        .project
        .as_ref()
        .filter(|project| !project.path.is_empty())
        .map(|project| PathBuf::from(&project.path).join(&path))
        .or(Some(path))
}

/// The name KiCad writes in a board's `(paper …)` for a page size: the
/// `PAGE_SIZE_TYPE` its API converts from (`common/api/api_enums.cpp` and
/// `include/page_info.h` at 11.0.0-rc1).
fn paper_token(size: kiapi::common::types::PageSize) -> Option<&'static str> {
    use kiapi::common::types::PageSize;

    Some(match size {
        PageSize::PsUnknown => return None,
        PageSize::PsA5 => "A5",
        PageSize::PsA4 => "A4",
        PageSize::PsA3 => "A3",
        PageSize::PsA2 => "A2",
        PageSize::PsA1 => "A1",
        PageSize::PsA0 => "A0",
        PageSize::PsAnsiA => "A",
        PageSize::PsAnsiB => "B",
        PageSize::PsAnsiC => "C",
        PageSize::PsAnsiD => "D",
        PageSize::PsAnsiE => "E",
        PageSize::PsGerber => "GERBER",
        PageSize::PsUsLetter => "USLetter",
        PageSize::PsUsLegal => "USLegal",
        PageSize::PsUsLedger => "USLedger",
        PageSize::PsUser => "User",
    })
}

fn editor_document_from_specifier(
    expected: IpcEditorKind,
    document: kiapi::common::types::DocumentSpecifier,
) -> Result<IpcEditorDocument> {
    use kiapi::common::types::document_specifier::Identifier;

    let expected_type = match expected {
        IpcEditorKind::Schematic => kiapi::common::types::DocumentType::DoctypeSchematic,
        IpcEditorKind::Pcb => kiapi::common::types::DocumentType::DoctypePcb,
    };
    if document.r#type != expected_type as i32 {
        return Err(anyhow::Error::new(IpcDocumentObservationError {
            editor: expected,
            reason: format!(
                "requested {}, observed {}",
                expected_type.as_str_name(),
                kiapi::common::types::DocumentType::try_from(document.r#type)
                    .map(|kind| kind.as_str_name().to_string())
                    .unwrap_or_else(|_| document.r#type.to_string())
            ),
        }));
    }

    let project = document.project.as_ref().map(|project| IpcProjectIdentity {
        name: project.name.clone(),
        path: project.path.clone(),
    });
    let (document_path, sheet_instance_path) = match (expected, document.identifier.as_ref()) {
        (IpcEditorKind::Pcb, Some(Identifier::BoardFilename(filename))) if !filename.is_empty() => {
            (
                board_document_path(&document).map(|path| path.display().to_string()),
                None,
            )
        }
        (IpcEditorKind::Schematic, Some(Identifier::SheetPath(path)))
            if !path.path.is_empty() && path.path.iter().all(|id| !id.value.is_empty()) =>
        {
            (
                None,
                Some(IpcSheetInstancePath {
                    kiids: path.path.iter().map(|id| id.value.clone()).collect(),
                    human_readable: path.path_human_readable.clone(),
                }),
            )
        }
        // KiCad 10.x's schematic shape: the sheet's file name where a board's
        // would go, and no project. Unsupported, not malformed (#771).
        (IpcEditorKind::Schematic, Some(Identifier::BoardFilename(filename)))
            if !filename.is_empty()
                && project
                    .as_ref()
                    .is_none_or(|project| project.name.is_empty() && project.path.is_empty()) =>
        {
            return Err(anyhow::Error::new(IpcEditorIdentityUnsupported {
                editor: expected,
                kicad_version: None,
            }));
        }
        _ => {
            return Err(anyhow::Error::new(IpcDocumentObservationError {
                editor: expected,
                reason: "missing or empty document identifier".to_string(),
            }));
        }
    };

    Ok(IpcEditorDocument {
        editor: expected,
        project,
        document_path,
        sheet_instance_path,
    })
}

fn selection_document_identity_matches(
    requested: &IpcEditorDocument,
    observed: &IpcEditorDocument,
) -> bool {
    if requested.editor != observed.editor || requested.project != observed.project {
        return false;
    }
    match requested.editor {
        IpcEditorKind::Pcb => {
            requested.document_path.is_some()
                && requested.document_path == observed.document_path
                && requested.sheet_instance_path.is_none()
        }
        IpcEditorKind::Schematic => {
            requested.document_path.is_none()
                && requested
                    .sheet_instance_path
                    .as_ref()
                    .is_some_and(|requested_path| {
                        observed
                            .sheet_instance_path
                            .as_ref()
                            .is_some_and(|observed_path| {
                                requested_path.kiids == observed_path.kiids
                            })
                    })
        }
    }
}

fn selection_target_error(
    kind: IpcSelectionObservationErrorKind,
    requested: &IpcEditorDocument,
    candidates: Vec<String>,
    reason: &str,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionObservationError {
        kind,
        editor: requested.editor,
        requested: editor_document_label(requested),
        candidates,
        reason: reason.to_string(),
    })
}

fn editor_document_label(document: &IpcEditorDocument) -> String {
    let project = document
        .project
        .as_ref()
        .map(|project| format!("{} at {}", project.name, project.path))
        .unwrap_or_else(|| "standalone project".to_string());
    match document.editor {
        IpcEditorKind::Pcb => format!(
            "PCB {} in {project}",
            document
                .document_path
                .as_deref()
                .unwrap_or("<missing path>")
        ),
        IpcEditorKind::Schematic => format!(
            "schematic sheet {} in {project}",
            document
                .sheet_instance_path
                .as_ref()
                .map(|path| {
                    if path.human_readable.is_empty() {
                        path.kiids.join("/")
                    } else {
                        path.human_readable.clone()
                    }
                })
                .unwrap_or_else(|| "<missing instance path>".to_string())
        ),
    }
}

fn document_specifier_label(document: &kiapi::common::types::DocumentSpecifier) -> String {
    let editor = match kiapi::common::types::DocumentType::try_from(document.r#type) {
        Ok(kiapi::common::types::DocumentType::DoctypeSchematic) => IpcEditorKind::Schematic,
        _ => IpcEditorKind::Pcb,
    };
    editor_document_from_specifier(editor, document.clone())
        .map(|document| editor_document_label(&document))
        .unwrap_or_else(|_| "malformed live document".to_string())
}

fn decode_selected_object(
    editor: IpcEditorKind,
    item: &prost_types::Any,
) -> Result<IpcSelectedObject> {
    use kiapi::schematic::types as sch;

    let protocol_type = crate::builders::any_type_name(item);
    macro_rules! selected {
        ($message:ty, $kind:literal, $id:expr) => {{
            let decoded: $message = unpack_any(item).map_err(|error| {
                malformed_selected_object(editor, protocol_type, format!("decode failed: {error}"))
            })?;
            selected_object_from_id(editor, protocol_type, $kind, $id(&decoded))
        }};
        ($message:ty, $kind:literal) => {
            selected!($message, $kind, |value: &$message| value.id.clone())
        };
    }

    match protocol_type {
        "kiapi.board.types.FootprintInstance" => selected!(
            kiapi::board::types::FootprintInstance,
            "pcb_footprint",
            |value: &kiapi::board::types::FootprintInstance| value.id.clone()
        ),
        "kiapi.board.types.Pad" => selected!(
            kiapi::board::types::Pad,
            "pcb_pad",
            |value: &kiapi::board::types::Pad| value.id.clone()
        ),
        "kiapi.board.types.BoardGraphicShape" => selected!(
            kiapi::board::types::BoardGraphicShape,
            "pcb_shape",
            |value: &kiapi::board::types::BoardGraphicShape| value.id.clone()
        ),
        "kiapi.board.types.BoardText" => selected!(
            kiapi::board::types::BoardText,
            "pcb_text",
            |value: &kiapi::board::types::BoardText| value.id.clone()
        ),
        "kiapi.board.types.BoardTextBox" => selected!(
            kiapi::board::types::BoardTextBox,
            "pcb_text_box",
            |value: &kiapi::board::types::BoardTextBox| value.id.clone()
        ),
        "kiapi.board.types.Track" => selected!(
            kiapi::board::types::Track,
            "pcb_trace",
            |value: &kiapi::board::types::Track| value.id.clone()
        ),
        "kiapi.board.types.Via" => selected!(
            kiapi::board::types::Via,
            "pcb_via",
            |value: &kiapi::board::types::Via| value.id.clone()
        ),
        "kiapi.board.types.Arc" => selected!(
            kiapi::board::types::Arc,
            "pcb_arc",
            |value: &kiapi::board::types::Arc| value.id.clone()
        ),
        "kiapi.board.types.Dimension" => selected!(
            kiapi::board::types::Dimension,
            "pcb_dimension",
            |value: &kiapi::board::types::Dimension| value.id.clone()
        ),
        "kiapi.board.types.Zone" => selected!(
            kiapi::board::types::Zone,
            "pcb_zone",
            |value: &kiapi::board::types::Zone| value.id.clone()
        ),
        "kiapi.board.types.Group" => selected!(
            kiapi::board::types::Group,
            "pcb_group",
            |value: &kiapi::board::types::Group| value.id.clone()
        ),
        "kiapi.board.types.Field" => selected!(
            kiapi::board::types::Field,
            "pcb_field",
            |value: &kiapi::board::types::Field| value
                .text
                .as_ref()
                .and_then(|text| text.id.clone())
        ),
        "kiapi.board.types.Barcode" => selected!(
            kiapi::board::types::Barcode,
            "pcb_barcode",
            |value: &kiapi::board::types::Barcode| value.id.clone()
        ),
        "kiapi.board.types.ReferenceImage" => selected!(
            kiapi::board::types::ReferenceImage,
            "pcb_reference_image",
            |value: &kiapi::board::types::ReferenceImage| value.id.clone()
        ),
        "kiapi.board.types.ReferencePoint" => selected!(
            kiapi::board::types::ReferencePoint,
            "pcb_reference_point",
            |value: &kiapi::board::types::ReferencePoint| value.id.clone()
        ),
        "kiapi.board.types.Table" => selected!(
            kiapi::board::types::Table,
            "pcb_table",
            |value: &kiapi::board::types::Table| value.id.clone()
        ),
        "kiapi.board.types.TableCell" => selected!(
            kiapi::board::types::TableCell,
            "pcb_table_cell",
            |value: &kiapi::board::types::TableCell| value
                .text_box
                .as_ref()
                .and_then(|text_box| text_box.id.clone())
        ),
        "kiapi.schematic.types.Line" => selected!(
            kiapi::schematic::types::Line,
            "schematic_line",
            |value: &kiapi::schematic::types::Line| value.id.clone()
        ),
        "kiapi.schematic.types.LocalLabel" => selected!(
            kiapi::schematic::types::LocalLabel,
            "schematic_label",
            |value: &kiapi::schematic::types::LocalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.GlobalLabel" => selected!(
            kiapi::schematic::types::GlobalLabel,
            "schematic_global_label",
            |value: &kiapi::schematic::types::GlobalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.HierarchicalLabel" => selected!(
            kiapi::schematic::types::HierarchicalLabel,
            "schematic_hierarchical_label",
            |value: &kiapi::schematic::types::HierarchicalLabel| value.id.clone()
        ),
        "kiapi.schematic.types.DirectiveLabel" => selected!(
            kiapi::schematic::types::DirectiveLabel,
            "schematic_directive_label",
            |value: &kiapi::schematic::types::DirectiveLabel| value.id.clone()
        ),
        // KiCad 11 sends these; a `SchematicField` or `ErcMarker` has no KIID to report.
        "kiapi.schematic.types.SchematicLine" => selected!(sch::SchematicLine, "schematic_line"),
        "kiapi.schematic.types.SchematicSymbolInstance" => {
            selected!(sch::SchematicSymbolInstance, "schematic_symbol")
        }
        "kiapi.schematic.types.SchematicPin" => selected!(sch::SchematicPin, "schematic_pin"),
        "kiapi.schematic.types.SheetSymbol" => selected!(sch::SheetSymbol, "schematic_sheet"),
        "kiapi.schematic.types.SheetPin" => selected!(sch::SheetPin, "schematic_sheet_pin"),
        "kiapi.schematic.types.Junction" => selected!(sch::Junction, "schematic_junction"),
        "kiapi.schematic.types.NoConnectMarker" => {
            selected!(sch::NoConnectMarker, "schematic_no_connect")
        }
        "kiapi.schematic.types.BusEntry" => selected!(sch::BusEntry, "schematic_bus_entry"),
        "kiapi.schematic.types.SchematicText" => selected!(sch::SchematicText, "schematic_text"),
        "kiapi.schematic.types.SchematicTextBox" => {
            selected!(sch::SchematicTextBox, "schematic_text_box")
        }
        "kiapi.schematic.types.SchematicTable" => selected!(sch::SchematicTable, "schematic_table"),
        "kiapi.schematic.types.SchematicTableCell" => selected!(
            sch::SchematicTableCell,
            "schematic_table_cell",
            |value: &sch::SchematicTableCell| value
                .text_box
                .as_ref()
                .and_then(|text_box| text_box.id.clone())
        ),
        "kiapi.schematic.types.SchematicGraphicShape" => {
            selected!(sch::SchematicGraphicShape, "schematic_shape")
        }
        "kiapi.schematic.types.SchematicImage" => selected!(sch::SchematicImage, "schematic_image"),
        "kiapi.schematic.types.SchematicRuleArea" => {
            selected!(sch::SchematicRuleArea, "schematic_rule_area")
        }
        "kiapi.schematic.types.Group" => selected!(sch::Group, "schematic_group"),
        _ => Err(anyhow::Error::new(IpcSelectionObservationError {
            kind: IpcSelectionObservationErrorKind::UnsupportedObjectType,
            editor,
            requested: protocol_type.to_string(),
            candidates: Vec::new(),
            reason: "the bundled stable KiCad protocol cannot decode this selected object type"
                .to_string(),
        })),
    }
}

fn selected_object_from_id(
    editor: IpcEditorKind,
    protocol_type: &str,
    object_type: &str,
    id: Option<kiapi::common::types::Kiid>,
) -> Result<IpcSelectedObject> {
    let Some(id) = id.filter(|id| !id.value.is_empty()) else {
        return Err(malformed_selected_object(
            editor,
            protocol_type,
            "selected object has no stable KIID".to_string(),
        ));
    };
    Ok(IpcSelectedObject {
        kiid: id.value,
        object_type: object_type.to_string(),
        protocol_type: protocol_type.to_string(),
    })
}

fn malformed_selected_object(
    editor: IpcEditorKind,
    protocol_type: &str,
    reason: String,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionObservationError {
        kind: IpcSelectionObservationErrorKind::MalformedSelectedObject,
        editor,
        requested: protocol_type.to_string(),
        candidates: Vec::new(),
        reason,
    })
}

/// Whether KiCad returned a selection holding an item Copperpour cannot decode.
fn is_undecodable_selection(error: &anyhow::Error) -> bool {
    IpcSelectionObservationError::from_error(error).is_some_and(|selection| {
        matches!(
            selection.kind,
            IpcSelectionObservationErrorKind::UnsupportedObjectType
                | IpcSelectionObservationErrorKind::MalformedSelectedObject
        )
    })
}

fn selection_kiids(observation: &IpcSelectionObservation) -> Vec<String> {
    let mut kiids = observation
        .selected_objects
        .iter()
        .map(|object| object.kiid.clone())
        .collect::<Vec<_>>();
    kiids.sort();
    kiids
}

fn selection_mutation_error(
    operation: IpcSelectionMutation,
    requested_kiids: &[String],
    before_kiids: Vec<String>,
    after_kiids: Vec<String>,
    kind: IpcSelectionMutationErrorKind,
    reason: &str,
) -> anyhow::Error {
    anyhow::Error::new(IpcSelectionMutationError {
        kind,
        operation,
        requested_kiids: requested_kiids.to_vec(),
        before_kiids,
        after_kiids,
        reason: reason.to_string(),
    })
}

fn editor_capabilities(
    editor: IpcEditorKind,
    version: &IpcKiCadVersion,
    addressable: bool,
) -> IpcEditorCapabilities {
    let available = |source: &str| IpcCapability {
        availability: IpcCapabilityAvailability::Available,
        evidence_source: source.to_string(),
        reason: None,
    };
    let unsupported = |source: &str, reason: &str| IpcCapability {
        availability: IpcCapabilityAvailability::Unsupported,
        evidence_source: source.to_string(),
        reason: Some(reason.to_string()),
    };

    let documents = if addressable {
        available("kicad_ipc_runtime_probe")
    } else {
        unsupported(
            "kicad_ipc_runtime_probe",
            "the configured endpoint did not handle this editor's document query",
        )
    };
    let selection = if addressable && version.major >= 10 {
        available("kicad_version_and_typed_protocol")
    } else {
        unsupported(
            "kicad_version_and_typed_protocol",
            "selection requires an addressable KiCad 10-or-newer editor endpoint",
        )
    };
    let no_active_context = unsupported(
        "copperpour_bundled_kicad_protocol",
        "no stable typed active-frame, active-document, or active-sheet query is available",
    );
    let no_activation = unsupported(
        "copperpour_bundled_kicad_protocol",
        match editor {
            IpcEditorKind::Schematic => {
                "no stable typed exact schematic/sheet activation command is available"
            }
            IpcEditorKind::Pcb => "no stable typed exact PCB activation command is available",
        },
    );
    let no_reveal = unsupported(
        "copperpour_bundled_kicad_protocol",
        "selection is typed, but reveal/center/fit has no stable typed command",
    );
    let cross_probe = if addressable && version.major >= 10 {
        available("copperpour_saved_structure_and_typed_live_context")
    } else {
        unsupported(
            "copperpour_saved_structure_and_typed_live_context",
            "cross-probe resolution requires an addressable KiCad 10-or-newer editor endpoint",
        )
    };

    IpcEditorCapabilities {
        observe_documents: documents,
        observe_active_context: no_active_context,
        read_selection: selection.clone(),
        mutate_selection: selection,
        activate_document: no_activation.clone(),
        activate_sheet: no_activation,
        reveal_object: no_reveal.clone(),
        center_object: no_reveal.clone(),
        fit_view: no_reveal,
        cross_probe,
    }
}

fn board_document_label(document: &kiapi::common::types::DocumentSpecifier) -> String {
    board_document_identity(document)
        .map(|path| display_path(&path))
        .unwrap_or_else(|reason| format!("<unidentified PCB document: {reason}>"))
}

fn board_document_labels(documents: &[kiapi::common::types::DocumentSpecifier]) -> Vec<String> {
    documents.iter().map(board_document_label).collect()
}

/// Resolve exactly one requested board while retaining #407's safety rule:
/// absence is only proven when every reported document identity is readable.
fn select_requested_board(
    documents: &[kiapi::common::types::DocumentSpecifier],
    requested: &Path,
) -> std::result::Result<kiapi::common::types::DocumentSpecifier, BoardTargetError> {
    let requested_label = display_path(requested);
    if documents.is_empty() {
        return Err(BoardTargetError::NoOpenDocuments {
            requested: requested_label,
        });
    }

    let requested_identity = comparable_identity(requested).map_err(|reason| {
        BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label.clone(),
            reasons: vec![format!(
                "requested path {reason}, so it cannot be compared with KiCad's documents"
            )],
        }
    })?;
    let identities = documents
        .iter()
        .map(board_document_identity)
        .collect::<Vec<_>>();
    let matched = identities
        .iter()
        .enumerate()
        .filter(|(_, identity)| {
            identity
                .as_ref()
                .is_ok_and(|path| *path == requested_identity)
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();

    match matched.as_slice() {
        [index] => return Ok(documents[*index].clone()),
        [] => {}
        _ => {
            return Err(BoardTargetError::AmbiguousDocument {
                requested: requested_label,
                candidates: matched
                    .iter()
                    .map(|index| board_document_label(&documents[*index]))
                    .collect(),
            });
        }
    }

    let unresolved = identities
        .iter()
        .filter_map(|identity| identity.as_ref().err().cloned())
        .collect::<Vec<_>>();
    if !unresolved.is_empty() {
        return Err(BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label,
            reasons: unresolved,
        });
    }

    let open = identities
        .iter()
        .filter_map(|identity| identity.as_ref().ok())
        .collect::<Vec<_>>();
    if let Some(duplicated) = first_duplicate(&open) {
        return Err(BoardTargetError::UnresolvedDocumentIdentities {
            requested: requested_label,
            reasons: vec![format!(
                "KiCad reports '{}' open more than once",
                display_path(duplicated)
            )],
        });
    }

    Err(BoardTargetError::WrongDocument {
        requested: requested_label,
        open_documents: open.iter().map(|path| display_path(path)).collect(),
    })
}

/// One open PCB document as a path that can be compared with a requested
/// board, or the reason it cannot be.
///
/// The reason is returned rather than logged because it is the whole point: an
/// identity that cannot be compared has to reach the decision, or absence gets
/// concluded from a list that was never read (#426).
///
/// KiCad's own contract is a bare filename plus the project directory —
/// `board_filename` is documented as "a PCB with a given filename, e.g.
/// `board.kicad_pcb`", with `ProjectSpecifier.path` supplying the directory —
/// so a bare name *with* a project path is the ordinary case, and a bare name
/// *without* one is a record Copperpour cannot place on disk.
fn board_document_identity(
    document: &kiapi::common::types::DocumentSpecifier,
) -> std::result::Result<PathBuf, String> {
    use kiapi::common::types::document_specifier::Identifier;

    let filename = match document.identifier.as_ref() {
        Some(Identifier::BoardFilename(filename)) => filename,
        Some(Identifier::LibId(_)) => {
            return Err("a PCB document identified by a library id".to_string());
        }
        Some(Identifier::SheetPath(_)) => {
            return Err("a PCB document identified by a sheet path".to_string());
        }
        None => return Err("a PCB document that reports no identifier".to_string()),
    };
    if filename.trim().is_empty() {
        return Err("a PCB document with an empty board filename".to_string());
    }

    let path = PathBuf::from(filename);
    let absolute = if path.is_absolute() {
        path
    } else {
        match document.project.as_ref().map(|project| &project.path) {
            Some(project_path) if Path::new(project_path).is_absolute() => {
                Path::new(project_path).join(&path)
            }
            _ => {
                return Err(format!(
                    "the bare filename '{filename}' with no project directory"
                ));
            }
        }
    };
    comparable_identity(&absolute).map_err(|reason| format!("'{filename}' {reason}"))
}

/// An absolute path reduced to the form two paths can be compared in, or the
/// reason the filesystem could not say.
///
/// A path that does not exist is still comparable — it is normalized
/// lexically, so a board deleted out from under an open editor still compares
/// equal to itself. Any *other* failure (a permission denied on a parent
/// directory, a symlink loop) means the two paths might name one file and
/// might not, which is exactly the case that must fail closed rather than
/// resolve to "different".
fn comparable_identity(path: &Path) -> std::result::Result<PathBuf, String> {
    match path.canonicalize() {
        Ok(resolved) => Ok(resolved),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(lexically_normalized(path))
        }
        Err(error) => Err(format!("cannot be resolved on this filesystem: {error}")),
    }
}

/// `.` and `..` removed without touching the filesystem. Only used for paths
/// that do not exist, where `canonicalize` cannot do it.
fn lexically_normalized(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(Component::ParentDir);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The first identity that appears twice, if any. KiCad opening one board
/// twice is not a list Copperpour models, so it is not one absence can be read
/// from either.
fn first_duplicate<'a>(paths: &[&'a PathBuf]) -> Option<&'a PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths.iter().copied().find(|path| !seen.insert(*path))
}

impl KiCadIpcClient {
    /// Observe the running KiCad version through the typed IPC command.
    pub fn get_kicad_version(&self) -> Result<IpcKiCadVersion> {
        self.get_kicad_version_before(None)
    }

    /// Observe a typed version reply within the caller's read-only probe budget.
    pub fn get_kicad_version_before(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<IpcKiCadVersion> {
        let command = kiapi::common::commands::GetVersion {};
        let response = unpack_health_response::<kiapi::common::commands::GetVersionResponse>(
            self.send_command_with_deadline(
                &command,
                "kiapi.common.commands.GetVersion",
                COMMAND_RECV_TIMEOUT,
                deadline,
            )?,
            "GetVersion",
            "kiapi.common.commands.GetVersionResponse",
            deadline,
        )?;
        let version = match response.version {
            Some(version) => version,
            None if deadline.is_some() => return Err(HealthProbePayloadError.into()),
            None => anyhow::bail!("GetVersion response did not contain a KiCad version"),
        };
        Ok(IpcKiCadVersion {
            major: version.major,
            minor: version.minor,
            patch: version.patch,
            full_version: version.full_version,
        })
    }

    /// Query open documents for one explicit editor type.
    pub fn get_open_documents_for(
        &self,
        editor: IpcEditorKind,
    ) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        self.get_open_documents_before(editor, None)
    }

    /// Observe available documents within the caller's read-only probe budget.
    pub fn get_open_documents_before(
        &self,
        editor: IpcEditorKind,
        deadline: Option<std::time::Instant>,
    ) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        let document_type = match editor {
            IpcEditorKind::Schematic => kiapi::common::types::DocumentType::DoctypeSchematic,
            IpcEditorKind::Pcb => kiapi::common::types::DocumentType::DoctypePcb,
        };
        let command = kiapi::common::commands::GetOpenDocuments {
            r#type: document_type as i32,
        };
        let response = unpack_health_response::<kiapi::common::commands::GetOpenDocumentsResponse>(
            self.send_command_with_deadline(
                &command,
                "kiapi.common.commands.GetOpenDocuments",
                self.command_recv_timeout(),
                deadline,
            )?,
            "GetOpenDocuments",
            "kiapi.common.commands.GetOpenDocumentsResponse",
            deadline,
        )?;
        if deadline.is_some() {
            for document in &response.documents {
                editor_document_from_specifier(editor, document.clone())
                    .context(HealthProbePayloadError)?;
            }
        }
        Ok(response.documents)
    }

    /// Observe the editor/document surface exposed by the configured endpoint.
    ///
    /// KiCad 10 does not expose a stable typed query for the foreground frame,
    /// active document, or active schematic sheet. Those facts remain null and
    /// the capability matrix states why; open-document order is never treated
    /// as active state.
    pub fn observe_editor_state(&self) -> Result<IpcEditorStateObservation> {
        let version = self.get_kicad_version()?;
        let editors = [IpcEditorKind::Schematic, IpcEditorKind::Pcb]
            .into_iter()
            .map(|editor| self.observe_editor(editor, &version))
            .collect::<Result<Vec<_>>>()?;
        Ok(IpcEditorStateObservation {
            kicad_version: version,
            evidence_source: "kicad_ipc".to_string(),
            editors,
            active_editor: None,
            active_document: None,
            active_sheet_instance: None,
            limitations: vec![
                "The configured IPC endpoint cannot enumerate every running KiCad frame or endpoint."
                    .to_string(),
                "KiCad 10 exposes no stable typed foreground-frame, active-document, or active-sheet query; open-document order is not active-state evidence."
                    .to_string(),
            ],
        })
    }

    /// Read the selection for one exact live editor/document/sheet context.
    ///
    /// The requested identity is matched against `GetOpenDocuments` before
    /// and after `GetSelection`. KiCad's `SelectionResponse` has no response
    /// header, so this bounded document readback is the freshness boundary:
    /// a disappeared or retargeted document is never reported as a valid
    /// selection from the caller's context.
    pub fn observe_selection(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<IpcSelectionObservation> {
        let before = self.resolve_selection_document(requested)?;
        let command = kiapi::common::commands::GetSelection {
            header: Some(header_for(before.clone())),
            types: Vec::new(),
        };
        let response = unpack_required::<kiapi::common::commands::SelectionResponse>(
            self.send_command(&command, "kiapi.common.commands.GetSelection")?,
            "GetSelection",
        )?;
        let selected_objects = response
            .items
            .iter()
            .map(|item| decode_selected_object(requested.editor, item))
            .collect::<Result<Vec<_>>>()?;

        let after = self
            .resolve_selection_document(requested)
            .map_err(|error| {
                let (candidates, reason) = IpcSelectionObservationError::from_error(&error)
                    .map(|selection| (selection.candidates.clone(), selection.reason.clone()))
                    .unwrap_or_else(|| (Vec::new(), error.to_string()));
                anyhow::Error::new(IpcSelectionObservationError {
                    kind: IpcSelectionObservationErrorKind::StaleEditorState,
                    editor: requested.editor,
                    requested: editor_document_label(requested),
                    candidates,
                    reason: format!("document context changed during selection readback: {reason}"),
                })
            })?;
        if before != after {
            return Err(anyhow::Error::new(IpcSelectionObservationError {
                kind: IpcSelectionObservationErrorKind::StaleEditorState,
                editor: requested.editor,
                requested: editor_document_label(requested),
                candidates: vec![document_specifier_label(&after)],
                reason: "document identity changed during selection readback".to_string(),
            }));
        }

        Ok(IpcSelectionObservation {
            project: requested.project.clone(),
            document: requested.clone(),
            editor: requested.editor,
            sheet_instance_path: requested.sheet_instance_path.clone(),
            selected_objects,
            evidence_source: "kicad_ipc_get_selection_with_document_readback".to_string(),
        })
    }

    /// Mutate one exact editor selection and prove the complete resulting set
    /// through a fresh typed `GetSelection` observation.
    ///
    /// Once the command was or may have been sent, a failure to prove its
    /// result is [`IpcSelectionMutationErrorKind::OutcomeUncertain`].
    pub fn mutate_selection(
        &self,
        requested: &IpcEditorDocument,
        operation: IpcSelectionMutation,
        requested_kiids: &[String],
    ) -> Result<IpcSelectionMutationResult> {
        let mut unique = BTreeSet::new();
        if requested_kiids.iter().any(|kiid| kiid.is_empty()) {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                Vec::new(),
                Vec::new(),
                IpcSelectionMutationErrorKind::InvalidRequest,
                "selection KIIDs must not be empty",
            ));
        }
        if requested_kiids.iter().any(|kiid| !unique.insert(kiid)) {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                Vec::new(),
                Vec::new(),
                IpcSelectionMutationErrorKind::InvalidRequest,
                "selection mutation contains a duplicate KIID",
            ));
        }
        match operation {
            IpcSelectionMutation::Clear if !requested_kiids.is_empty() => {
                return Err(selection_mutation_error(
                    operation,
                    requested_kiids,
                    Vec::new(),
                    Vec::new(),
                    IpcSelectionMutationErrorKind::InvalidRequest,
                    "clear selection does not accept object KIIDs",
                ));
            }
            IpcSelectionMutation::Add | IpcSelectionMutation::Remove
                if requested_kiids.is_empty() =>
            {
                return Err(selection_mutation_error(
                    operation,
                    requested_kiids,
                    Vec::new(),
                    Vec::new(),
                    IpcSelectionMutationErrorKind::InvalidRequest,
                    "add and remove selection require at least one object KIID",
                ));
            }
            _ => {}
        }

        let before = match self.observe_selection(requested) {
            Ok(before) => Some(before),
            // An empty readback proves a clear, whatever was selected before.
            Err(error)
                if operation == IpcSelectionMutation::Clear && is_undecodable_selection(&error) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let before_kiids = before.as_ref().map(selection_kiids).unwrap_or_default();
        let uncertain = |reason: String| {
            selection_mutation_error(
                operation,
                requested_kiids,
                before_kiids.clone(),
                Vec::new(),
                IpcSelectionMutationErrorKind::OutcomeUncertain,
                &reason,
            )
        };
        let document = self.resolve_selection_document(requested)?;
        let items = kiids(requested_kiids);
        let sent = match operation {
            IpcSelectionMutation::Clear => self.send_command(
                &kiapi::common::commands::ClearSelection {
                    header: Some(header_for(document)),
                },
                "kiapi.common.commands.ClearSelection",
            ),
            IpcSelectionMutation::Add => self.send_command(
                &kiapi::common::commands::AddToSelection {
                    header: Some(header_for(document)),
                    items,
                },
                "kiapi.common.commands.AddToSelection",
            ),
            IpcSelectionMutation::Remove => self.send_command(
                &kiapi::common::commands::RemoveFromSelection {
                    header: Some(header_for(document)),
                    items,
                },
                "kiapi.common.commands.RemoveFromSelection",
            ),
        };
        let response = sent.map_err(|error| {
            // A blocked command was never sent; a lost answer may hide a change.
            match error.downcast_ref::<IpcOutcomeUnknown>() {
                Some(unknown) if !error.is::<CommitBlocked>() => uncertain(format!(
                    "KiCad's answer to {} was lost: {}",
                    unknown.command, unknown.reason
                )),
                _ => error,
            }
        })?;
        let _: kiapi::common::commands::SelectionResponse =
            unpack_required(response, "selection mutation").map_err(|error| {
                uncertain(format!(
                    "KiCad accepted the change, but its answer is unusable: {error:#}"
                ))
            })?;
        let after = self.observe_selection(requested).map_err(|error| {
            uncertain(format!(
                "KiCad accepted the change, but reading the selection back failed: {}",
                IpcOutcomeUnknown::format_read_error(&error)
            ))
        })?;

        let after_kiids = selection_kiids(&after);
        let mut expected = before_kiids.iter().cloned().collect::<BTreeSet<_>>();
        match operation {
            IpcSelectionMutation::Clear => expected.clear(),
            IpcSelectionMutation::Add => expected.extend(requested_kiids.iter().cloned()),
            IpcSelectionMutation::Remove => {
                for kiid in requested_kiids {
                    expected.remove(kiid);
                }
            }
        }
        let expected_kiids = expected.into_iter().collect::<Vec<_>>();
        if expected_kiids != after_kiids {
            return Err(selection_mutation_error(
                operation,
                requested_kiids,
                before_kiids,
                after_kiids,
                IpcSelectionMutationErrorKind::ReadbackMismatch,
                if before.is_some() {
                    "post-operation GetSelection did not match the requested exact set transition"
                } else {
                    "objects are still selected; the selection before the clear could not be read"
                },
            ));
        }

        Ok(IpcSelectionMutationResult {
            operation,
            requested_kiids: requested_kiids.to_vec(),
            before,
            after,
            evidence_source: "kicad_ipc_selection_mutation_with_get_selection_readback".to_string(),
        })
    }

    /// Prove that one exact editor/document/sheet identity is currently open.
    ///
    /// This is the read-only context gate used by semantic target resolution;
    /// it shares the same no-fallback matching rules as selection observation
    /// without issuing a selection query.
    pub fn observe_exact_open_document(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<IpcEditorDocument> {
        let document = self.resolve_selection_document(requested)?;
        editor_document_from_specifier(requested.editor, document)
    }

    fn resolve_selection_document(
        &self,
        requested: &IpcEditorDocument,
    ) -> Result<kiapi::common::types::DocumentSpecifier> {
        let raw_documents = self.get_open_documents_for(requested.editor)?;
        let mut documents = Vec::with_capacity(raw_documents.len());
        for raw in raw_documents {
            let observed = match editor_document_from_specifier(requested.editor, raw.clone()) {
                Ok(observed) => observed,
                Err(error) => {
                    if let Some(identity) = IpcEditorIdentityUnsupported::from_error(&error) {
                        // Best effort: a standalone KiCad 10 schematic editor
                        // does not answer GetVersion.
                        return Err(anyhow::Error::new(IpcEditorIdentityUnsupported {
                            kicad_version: self
                                .get_kicad_version()
                                .ok()
                                .map(|version| version.full_version),
                            ..identity.clone()
                        }));
                    }
                    return Err(error);
                }
            };
            documents.push((raw, observed));
        }

        let candidate_labels = documents
            .iter()
            .map(|(_, document)| editor_document_label(document))
            .collect::<Vec<_>>();
        let same_project = documents
            .iter()
            .filter(|(_, document)| document.project == requested.project)
            .collect::<Vec<_>>();
        if same_project.is_empty() && !documents.is_empty() {
            return Err(selection_target_error(
                IpcSelectionObservationErrorKind::WrongProject,
                requested,
                candidate_labels,
                "no open document belongs to the requested project",
            ));
        }

        let exact = same_project
            .into_iter()
            .filter(|(_, document)| selection_document_identity_matches(requested, document))
            .collect::<Vec<_>>();
        if exact.is_empty() {
            let kind = match requested.editor {
                IpcEditorKind::Schematic => IpcSelectionObservationErrorKind::WrongSheetInstance,
                IpcEditorKind::Pcb => IpcSelectionObservationErrorKind::WrongDocument,
            };
            return Err(selection_target_error(
                kind,
                requested,
                candidate_labels,
                "the exact requested document or sheet instance is not open",
            ));
        }
        if exact.len() != 1 {
            return Err(selection_target_error(
                IpcSelectionObservationErrorKind::AmbiguousDocument,
                requested,
                exact
                    .iter()
                    .map(|(_, document)| editor_document_label(document))
                    .collect(),
                "KiCad returned duplicate exact document identities",
            ));
        }
        Ok(exact[0].0.clone())
    }

    fn observe_editor(
        &self,
        editor: IpcEditorKind,
        version: &IpcKiCadVersion,
    ) -> Result<IpcEditorObservation> {
        let documents = match self.get_open_documents_for(editor) {
            Ok(documents) => documents,
            Err(error) => {
                if let Some(status) = ApiStatusError::from_error(&error)
                    && status.is_unsupported()
                {
                    return Ok(IpcEditorObservation {
                        editor,
                        addressable: false,
                        documents: Vec::new(),
                        capabilities: editor_capabilities(editor, version, false),
                        unavailable_reason: Some(format!(
                            "GetOpenDocuments is {} on this endpoint",
                            status.code_name
                        )),
                    });
                }
                return Err(error);
            }
        };

        let mut observed = Vec::with_capacity(documents.len());
        let mut unsupported = None;
        for document in documents {
            match editor_document_from_specifier(editor, document) {
                Ok(document) => observed.push(document),
                Err(error) => match IpcEditorIdentityUnsupported::from_error(&error) {
                    Some(identity) => unsupported = Some(identity.clone()),
                    // A malformed identity stays a refusal of the whole
                    // observation, whatever else the editor reported.
                    None => return Err(error),
                },
            }
        }
        if let Some(mut identity) = unsupported {
            identity.kicad_version = Some(version.full_version.clone());
            let reason = identity.to_string();
            let mut capabilities = editor_capabilities(editor, version, false);
            for capability in [
                &mut capabilities.observe_documents,
                &mut capabilities.read_selection,
                &mut capabilities.mutate_selection,
                &mut capabilities.cross_probe,
            ] {
                capability.reason = Some(reason.clone());
            }
            return Ok(IpcEditorObservation {
                editor,
                addressable: false,
                documents: Vec::new(),
                capabilities,
                unavailable_reason: Some(reason),
            });
        }
        Ok(IpcEditorObservation {
            editor,
            addressable: true,
            documents: observed,
            capabilities: editor_capabilities(editor, version, true),
            unavailable_reason: None,
        })
    }

    /// Get the list of open documents (boards).
    pub fn get_open_documents(&self) -> Result<Vec<kiapi::common::types::DocumentSpecifier>> {
        self.get_open_documents_for(IpcEditorKind::Pcb)
    }

    /// Resolve the filenames of every open PCB document, including relative
    /// document identifiers whose project specifier supplies the directory.
    pub fn get_open_board_paths(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .get_open_documents()?
            .iter()
            .filter_map(board_document_path)
            .collect())
    }

    /// Get the uniquely targeted PCB document for generic board helpers.
    ///
    /// Once [`Self::find_open_board`] binds a requested board, this re-observes
    /// the open-document set and carries the same typed target forward. It
    /// never substitutes the first board in KiCad's list.
    pub(super) fn get_board_document(&self) -> Result<kiapi::common::types::DocumentSpecifier> {
        let docs = self.get_open_documents()?;
        let bound = self
            .bound_board
            .lock()
            .map_err(|_| anyhow::anyhow!("bound board target lock is poisoned"))?
            .clone();

        if let Some(bound) = bound {
            return match select_requested_board(&docs, &bound.requested) {
                Ok(document) => {
                    self.bind_board(bound.requested, document.clone())?;
                    Ok(document)
                }
                Err(
                    error @ (BoardTargetError::AmbiguousDocument { .. }
                    | BoardTargetError::UnresolvedDocumentIdentities { .. }),
                ) => Err(anyhow::Error::new(error)),
                Err(_) => Err(anyhow::Error::new(BoardTargetError::StaleDocument {
                    requested: display_path(&bound.requested),
                    previously_bound: board_document_label(&bound.document),
                    open_documents: board_document_labels(&docs),
                })),
            };
        }

        match docs.as_slice() {
            [] => Err(anyhow::Error::new(BoardTargetError::NoOpenDocuments {
                requested: "<unspecified>".to_string(),
            })),
            [document] => {
                let path = board_document_identity(document).map_err(|reason| {
                    anyhow::Error::new(BoardTargetError::UnresolvedDocumentIdentities {
                        requested: "<unspecified>".to_string(),
                        reasons: vec![reason],
                    })
                })?;
                self.bind_board(path, document.clone())?;
                Ok(document.clone())
            }
            _ => Err(anyhow::Error::new(BoardTargetError::AmbiguousDocument {
                requested: "<unspecified>".to_string(),
                candidates: board_document_labels(&docs),
            })),
        }
    }

    /// Find the open document matching `requested`, so a path-bearing MCP
    /// request operates on the board it names — not whichever board happens
    /// to be first in KiCad's open-document list. Live verification caught
    /// exactly this: with the user's own project focused and the target
    /// board open behind it, first-document targeting either fails or, worse,
    /// would mutate the wrong board.
    pub fn find_open_board(
        &self,
        requested: &Path,
    ) -> Result<kiapi::common::types::DocumentSpecifier> {
        let docs = self.get_open_documents()?;
        let document = select_requested_board(&docs, requested).map_err(anyhow::Error::new)?;
        self.bind_board(requested.to_path_buf(), document.clone())?;
        Ok(document)
    }

    fn bind_board(
        &self,
        requested: PathBuf,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<()> {
        let mut bound = self
            .bound_board
            .lock()
            .map_err(|_| anyhow::anyhow!("bound board target lock is poisoned"))?;
        if let Some(previous) = bound.as_ref()
            && previous.document != document
        {
            return Err(anyhow::Error::new(BoardTargetError::StaleDocument {
                requested: display_path(&requested),
                previously_bound: board_document_label(&previous.document),
                open_documents: vec![board_document_label(&document)],
            }));
        }
        *bound = Some(BoundBoardTarget {
            requested,
            document,
        });
        Ok(())
    }

    /// Fail closed unless the requested board is open in the IPC session.
    pub fn ensure_board_is_active(&self, requested: &Path) -> Result<()> {
        self.find_open_board(requested).map(|_| ())
    }
    /// Serialize the first open PCB through KiCad itself.
    ///
    /// This is a read-only IPC snapshot. It deliberately does not read the
    /// on-disk file, which may lag behind unsaved editor state.
    pub fn save_document_to_string(&self) -> Result<String> {
        self.save_document_to_string_in(self.get_board_document()?)
    }

    /// As [`Self::save_document_to_string`], targeting one proven-open board.
    pub fn save_document_to_string_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<String> {
        let command = kiapi::common::commands::SaveDocumentToString {
            document: Some(document),
        };
        let response = unpack_required::<kiapi::common::commands::SavedDocumentResponse>(
            self.send_command(&command, "kiapi.common.commands.SaveDocumentToString")?,
            "SaveDocumentToString",
        )?;
        if response.contents.is_empty() {
            anyhow::bail!("KiCad returned an empty PCB snapshot");
        }
        Ok(response.contents)
    }
    /// Read the board's graphics — shapes, text, textboxes, and dimensions —
    /// from a specific open document.
    ///
    /// Reference images are not included: KiCad 10's `ReferenceImage` message
    /// is an empty placeholder, so the API cannot name one, let alone identify
    /// it for deletion.
    pub fn get_board_graphics_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcGraphic>> {
        use kiapi::board::types as board;
        use kiapi::common::types::KiCadObjectType as Kot;

        let items = self.get_items_of_types_in(
            document,
            &[
                Kot::KotPcbShape,
                Kot::KotPcbText,
                Kot::KotPcbTextbox,
                Kot::KotPcbDimension,
            ],
        )?;

        let mut graphics = Vec::new();
        for item in &items {
            let graphic = if let Some(shape) =
                decode_as::<board::BoardGraphicShape>(item, "kiapi.board.types.BoardGraphicShape")
            {
                let (kind, origin) = shape_kind_and_origin(shape.shape.as_ref());
                IpcGraphic {
                    uuid: kiid_value(shape.id),
                    kind: kind.to_string(),
                    layer: layer_enum_to_name(shape.layer).to_string(),
                    origin,
                }
            } else if let Some(text) =
                decode_as::<board::BoardText>(item, "kiapi.board.types.BoardText")
            {
                IpcGraphic {
                    uuid: kiid_value(text.id),
                    kind: "text".to_string(),
                    layer: layer_enum_to_name(text.layer).to_string(),
                    origin: text.text.and_then(|t| t.position).map(point_in_mm),
                }
            } else if let Some(textbox) =
                decode_as::<board::BoardTextBox>(item, "kiapi.board.types.BoardTextBox")
            {
                IpcGraphic {
                    uuid: kiid_value(textbox.id),
                    kind: "textbox".to_string(),
                    layer: layer_enum_to_name(textbox.layer).to_string(),
                    origin: textbox.textbox.and_then(|t| t.top_left).map(point_in_mm),
                }
            } else if let Some(dimension) =
                decode_as::<board::Dimension>(item, "kiapi.board.types.Dimension")
            {
                IpcGraphic {
                    uuid: kiid_value(dimension.id),
                    kind: "dimension".to_string(),
                    layer: layer_enum_to_name(dimension.layer).to_string(),
                    origin: dimension.text.and_then(|t| t.position).map(point_in_mm),
                }
            } else {
                continue;
            };
            graphics.push(graphic);
        }
        Ok(graphics)
    }

    /// Read the title block of a specific open document.
    pub fn get_title_block_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<TitleBlock> {
        let cmd = kiapi::common::commands::GetTitleBlockInfo {
            document: Some(document),
        };
        let response = self.send_command(&cmd, "kiapi.common.commands.GetTitleBlockInfo")?;
        let info: kiapi::common::types::TitleBlockInfo =
            unpack_required(response, "GetTitleBlockInfo")?;
        Ok(TitleBlock {
            title: info.title,
            date: info.date,
            revision: info.revision,
            company: info.company,
            comments: [
                info.comment1,
                info.comment2,
                info.comment3,
                info.comment4,
                info.comment5,
                info.comment6,
                info.comment7,
                info.comment8,
                info.comment9,
            ],
        })
    }

    /// Read the page settings of a specific open document.
    ///
    /// KiCad answers `GetPageSettings` from KiCad 11 on, and `AS_UNHANDLED`
    /// before that.
    pub fn get_page_settings_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcPageSettings> {
        use kiapi::common::types::PageOrientation;

        let cmd = kiapi::common::commands::GetPageSettings {
            document: Some(document),
        };
        let response = self.send_command(&cmd, "kiapi.common.commands.GetPageSettings")?;
        let settings: kiapi::common::types::PageSettings =
            unpack_required(response, "GetPageSettings")?;
        let paper = paper_token(settings.page_size()).with_context(|| {
            format!(
                "KiCad's GetPageSettings reply names no known page size ({})",
                settings.page_size
            )
        })?;
        let portrait = match settings.orientation() {
            PageOrientation::PoPortrait => true,
            PageOrientation::PoLandscape => false,
            PageOrientation::PoUnknown => anyhow::bail!(
                "KiCad's GetPageSettings reply names no known orientation ({})",
                settings.orientation
            ),
        };
        Ok(IpcPageSettings {
            paper,
            user_size: settings.user_page_size.map(point_in_mm),
            portrait,
        })
    }

    /// Have KiCad's own exporter write the open board as a Specctra DSN to
    /// `output`, an absolute path KiCad can write.
    ///
    /// KiCad runs this job from KiCad 11 on, and answers `AS_UNHANDLED` before
    /// that. The editor exports the board it holds, unsaved edits included. A
    /// headless `kicad-cli api-server` exports the file it first loaded for a
    /// job instead, so this refuses there; KiCad tells the two apart by
    /// answering no appearance settings without an editor.
    pub fn export_specctra_dsn_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        output: &str,
    ) -> Result<()> {
        use kiapi::common::types::{JobStatus, RunJobResponse, RunJobSettings};

        if let Err(error) = self.send_command(
            &kiapi::board::commands::GetBoardEditorAppearanceSettings {},
            "kiapi.board.commands.GetBoardEditorAppearanceSettings",
        ) {
            let headless = ApiStatusError::from_error(&error).is_some_and(|status| {
                status.code == kiapi::common::ApiStatusCode::AsUnimplemented as i32
            });
            anyhow::ensure!(
                !headless,
                "this KiCad runs without the PCB Editor, and then exports a saved board file \
                 instead of the open board"
            );
            return Err(error);
        }
        let cmd = kiapi::board::jobs::RunBoardJobExportSpecctraDsn {
            job_settings: Some(RunJobSettings {
                document: Some(document),
                output_path: output.to_string(),
            }),
        };
        let response = self.send_command(&cmd, "kiapi.board.jobs.RunBoardJobExportSpecctraDsn")?;
        let job: RunJobResponse = unpack_required(response, "RunBoardJobExportSpecctraDsn")
            .map_err(|error| {
                anyhow::Error::new(MalformedReply).context(IpcOutcomeUnknown {
                    command: "kiapi.board.jobs.RunBoardJobExportSpecctraDsn".to_string(),
                    reason: format!("{error:#}"),
                })
            })?;
        // A job that failed is still answered with an `AS_OK` envelope.
        anyhow::ensure!(
            job.status() == JobStatus::JsSuccess,
            "KiCad's Specctra export job ended with {}: {}",
            job.status().as_str_name(),
            job.message.trim()
        );
        Ok(())
    }

    /// Replace every field of a specific open document's title block.
    ///
    /// The PCB editor handles `SetTitleBlockInfo` from KiCad 10.0.1 on and
    /// answers `AS_UNHANDLED` before that. It marks the board modified, does
    /// not save it, and records no undo step.
    pub fn set_title_block_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        block: &TitleBlock,
    ) -> Result<()> {
        let [
            comment1,
            comment2,
            comment3,
            comment4,
            comment5,
            comment6,
            comment7,
            comment8,
            comment9,
        ] = block.comments.clone();
        let cmd = kiapi::common::commands::SetTitleBlockInfo {
            document: Some(document),
            title_block: Some(kiapi::common::types::TitleBlockInfo {
                title: block.title.clone(),
                date: block.date.clone(),
                revision: block.revision.clone(),
                company: block.company.clone(),
                comment1,
                comment2,
                comment3,
                comment4,
                comment5,
                comment6,
                comment7,
                comment8,
                comment9,
            }),
        };
        self.send_command(&cmd, "kiapi.common.commands.SetTitleBlockInfo")?;
        Ok(())
    }
    /// Get enabled layers.
    pub fn get_layers(&self) -> Result<Vec<IpcLayer>> {
        self.get_layers_in(self.get_board_document()?)
    }

    /// As [`Self::get_layers`], targeting a specific open document.
    pub fn get_layers_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<Vec<IpcLayer>> {
        Ok(self.get_enabled_layers_in(document)?.layers)
    }

    /// As [`Self::get_layers_in`], keeping the copper count KiCad reports
    /// beside the layer list instead of leaving callers to derive it.
    pub fn get_enabled_layers_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEnabledLayers> {
        let cmd = kiapi::board::commands::GetBoardEnabledLayers {
            board: Some(document),
        };
        let resp_any = self.send_command(&cmd, "kiapi.board.commands.GetBoardEnabledLayers")?;
        // No board has zero enabled layers — Edge.Cuts and the courtyards
        // cannot be disabled. An `AS_OK` with no body is KiCad declining to
        // answer, and returning it as an empty stackup would report that
        // non-answer as the board's live layer set.
        let Some(any) = resp_any else {
            anyhow::bail!("KiCad returned no enabled-layer set for the requested board");
        };
        let resp: kiapi::board::commands::BoardEnabledLayersResponse = unpack_any(&any)?;
        let layers = resp
            .layers
            .iter()
            .map(|&l| {
                let bl = kiapi::board::types::BoardLayer::try_from(l)
                    .unwrap_or(kiapi::board::types::BoardLayer::BlUndefined);
                IpcLayer {
                    name: bl
                        .as_str_name()
                        .trim_start_matches("BL_")
                        .replace('_', ".")
                        .to_string(),
                    id: l,
                    kind: String::new(),
                    display_name: None,
                }
            })
            .collect();
        Ok(IpcEnabledLayers {
            copper_layer_count: resp.copper_layer_count,
            layers,
        })
    }

    /// Set the enabled layers of an open board through `SetBoardEnabledLayers`:
    /// `copper_layer_count` copper layers and the non-copper ones in `layers`
    /// (KiCad ignores copper in that list).
    ///
    /// KiCad deletes the items on every layer this leaves out, with no undo
    /// step, so a caller that only adds layers passes every enabled one.
    pub fn set_enabled_layers_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        copper_layer_count: u32,
        layers: &[i32],
    ) -> Result<()> {
        let cmd = kiapi::board::commands::SetBoardEnabledLayers {
            board: Some(document),
            copper_layer_count,
            layers: layers.to_vec(),
        };
        self.send_command(&cmd, "kiapi.board.commands.SetBoardEnabledLayers")?;
        Ok(())
    }

    /// As [`Self::get_enabled_layers_in`], also resolving the name KiCad shows
    /// for each layer, within [`LAYER_NAME_BUDGET`].
    ///
    /// `GetBoardEnabledLayers` answers with layer ids only, and the name a user
    /// sees may be a rename held in the editor. `GetBoardLayerName` is the only
    /// command that knows it, and it takes one layer per call, so the round
    /// trips are KiCad's shape rather than a choice.
    pub fn get_enabled_layers_with_names_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcEnabledLayers> {
        self.get_enabled_layers_named_within(document, LAYER_NAME_BUDGET)
    }

    /// The same, with an explicit budget for the name lookups — for a caller
    /// on a tighter deadline than [`LAYER_NAME_BUDGET`], and for tests, which
    /// can exhaust it without waiting on a wedged KiCad.
    ///
    /// `budget` bounds the waiting, not merely the starting: the lookups stop
    /// once it is spent, and each one that does start waits at most what is
    /// left of it.
    pub fn get_enabled_layers_named_within(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        budget: std::time::Duration,
    ) -> Result<IpcEnabledLayers> {
        let mut enabled = self.get_enabled_layers_in(document.clone())?;
        let deadline = std::time::Instant::now() + budget;
        for (resolved, layer) in enabled.layers.iter_mut().enumerate() {
            // Every command opens its own socket, and each one of these is a
            // whole round trip, so at the default receive timeout a KiCad that
            // stops answering partway through a full stackup would hold this
            // read for a quarter of an hour. The names are a nicety — the
            // canonical name is always there — so they get a budget.
            //
            // The budget has to be the receive timeout too, not just the
            // gate on starting another lookup: a lookup begun a millisecond
            // before the deadline would otherwise wait out the default
            // 30 s on its own, and overrun the bound by three times over.
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                tracing::warn!(
                    named = resolved,
                    unnamed = enabled.layers.len() - resolved,
                    budget_secs = budget.as_secs_f64(),
                    "KiCad is answering layer-name lookups too slowly; reporting the canonical \
                     name for the rest"
                );
                break;
            }
            match self.get_board_layer_name_within(document.clone(), layer.id, remaining) {
                Ok(name) => layer.display_name = Some(name),
                // A KiCad that declines one layer's name has still answered,
                // and the enabled set it gave is good. Leaving `display_name`
                // unset says so, and beats failing a whole live read over one
                // cosmetic lookup — callers fall back to the canonical name.
                Err(error) if !crate::is_transport_unreachable(&error) => {
                    tracing::warn!(
                        layer = layer.id,
                        error = %error,
                        "KiCad did not name this board layer; reporting its canonical name"
                    );
                }
                // A transport that died mid-loop is different in kind: the
                // editor may be gone, so the partial read must not be dressed
                // up as a complete live answer.
                Err(error) => return Err(error),
            }
        }
        Ok(enabled)
    }

    /// The name KiCad shows for one layer of an open board — the canonical
    /// spelling, or the user's rename of it.
    pub fn get_board_layer_name_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        layer: i32,
    ) -> Result<String> {
        self.get_board_layer_name_within(document, layer, COMMAND_RECV_TIMEOUT)
    }

    /// As [`Self::get_board_layer_name_in`], waiting at most `recv_timeout`
    /// for the reply — the remaining share of a caller's naming budget.
    fn get_board_layer_name_within(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        layer: i32,
        recv_timeout: std::time::Duration,
    ) -> Result<String> {
        let cmd = kiapi::board::commands::GetBoardLayerName {
            board: Some(document),
            layer,
        };
        let resp: kiapi::board::commands::BoardLayerNameResponse = unpack_required(
            self.send_command_within(&cmd, "kiapi.board.commands.GetBoardLayerName", recv_timeout)?,
            "GetBoardLayerName",
        )?;
        Ok(resp.name)
    }

    /// The requested board's physical stackup, top to bottom, through
    /// `GetBoardStackup`.
    ///
    /// KiCad serves the board's own stackup, or its default one when the board
    /// defines none, and the answer does not say which. KiCad 10 declares
    /// `UpdateBoardStackup` but does not implement it, so this is read-only.
    pub fn get_board_stackup_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<IpcBoardStackup> {
        let any = self.get_board_stackup_response_in(document)?;
        let resp: kiapi::board::commands::BoardStackupResponse = unpack_any(&any)?;
        let stackup = resp
            .stackup
            .context("KiCad's BoardStackupResponse carries no stackup")?;
        Ok(stackup_from_proto(&stackup))
    }

    /// KiCad's `GetBoardStackup` answer for the requested board as KiCad sent
    /// it, checked to be a `BoardStackupResponse` and not decoded, as
    /// [`Self::get_items_in`] returns items. A capture of KiCad's own message
    /// is taken from this.
    pub fn get_board_stackup_response_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<prost_types::Any> {
        let cmd = kiapi::board::commands::GetBoardStackup {
            board: Some(document),
        };
        let resp_any = self.send_command(&cmd, "kiapi.board.commands.GetBoardStackup")?;
        // Every board has copper, so an `AS_OK` with no body is KiCad declining
        // to answer, not a board without a stackup.
        let Some(any) = resp_any else {
            anyhow::bail!("KiCad returned no stackup for the requested board");
        };
        if !crate::builders::any_is(&any, "kiapi.board.commands.BoardStackupResponse") {
            anyhow::bail!(
                "KiCad answered GetBoardStackup with '{}', not a BoardStackupResponse",
                any.type_url
            );
        }
        Ok(any)
    }

    /// Run an arbitrary tool action in KiCAD (e.g. to trigger a refresh).
    pub fn run_action(&self, action: &str) -> Result<()> {
        let cmd = kiapi::common::commands::RunAction {
            action: action.to_string(),
        };
        self.send_command(&cmd, "kiapi.common.commands.RunAction")?;
        Ok(())
    }
}

#[cfg(test)]
mod document_path_tests {
    use super::*;

    /// An absolute project directory on the platform running the test.
    ///
    /// `Path::is_absolute` is what decides whether a project directory can
    /// place a bare board filename, and a POSIX-rooted path is *not* absolute
    /// on Windows — it is relative to the current drive. Keeping the rule
    /// strict is deliberate; the fixture has to speak the local dialect.
    fn project_dir() -> &'static str {
        if cfg!(windows) {
            r"C:\work\controller"
        } else {
            "/work/controller"
        }
    }

    fn expected_board() -> PathBuf {
        PathBuf::from(project_dir()).join("controller.kicad_pcb")
    }

    fn board_document(
        filename: &str,
        project_path: Option<&str>,
    ) -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    filename.to_string(),
                ),
            ),
            project: project_path.map(|path| kiapi::common::types::ProjectSpecifier {
                name: "controller".to_string(),
                path: path.to_string(),
            }),
        }
    }

    /// KiCad's documented form: a bare filename plus the project directory.
    #[test]
    fn relative_board_filename_is_resolved_against_project_path() {
        assert_eq!(
            board_document_path(&board_document("controller.kicad_pcb", Some(project_dir())))
                .unwrap(),
            expected_board()
        );
        assert_eq!(
            board_document_identity(&board_document("controller.kicad_pcb", Some(project_dir())))
                .unwrap(),
            expected_board()
        );
    }

    /// The record that used to be dropped. A bare filename with no project
    /// directory names no file on disk, and the old lookup skipped it and then
    /// reported the requested board absent — which is what let a file write
    /// proceed past evidence nobody had read.
    #[test]
    fn a_bare_filename_with_no_project_directory_is_not_an_identity() {
        let reason = board_document_identity(&board_document("controller.kicad_pcb", None))
            .expect_err("a bare filename places no file on disk");

        assert!(reason.contains("controller.kicad_pcb"), "{reason}");
        assert!(reason.contains("no project directory"), "{reason}");
    }

    #[test]
    fn a_relative_project_path_is_not_an_identity() {
        assert!(
            board_document_identity(&board_document("controller.kicad_pcb", Some("controller")))
                .is_err()
        );
    }

    #[test]
    fn an_empty_board_filename_is_not_an_identity() {
        assert!(board_document_identity(&board_document("", Some(project_dir()))).is_err());
        assert!(board_document_identity(&board_document("   ", Some(project_dir()))).is_err());
    }

    #[test]
    fn a_document_with_no_identifier_is_not_an_identity() {
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: None,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "controller".to_string(),
                path: project_dir().to_string(),
            }),
        };

        assert!(
            board_document_identity(&document)
                .expect_err("no identifier")
                .contains("no identifier")
        );
    }

    /// A PCB document identified as something other than a board filename is
    /// a shape Copperpour does not model. It is not a board that is absent.
    #[test]
    fn a_non_board_identifier_is_not_an_identity() {
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::SheetPath(
                    kiapi::common::types::SheetPath {
                        path: vec![],
                        path_human_readable: "/".to_string(),
                    },
                ),
            ),
            project: None,
        };

        assert!(board_document_identity(&document).is_err());
    }

    /// A board deleted out from under an open editor still has to compare
    /// equal to itself — `canonicalize` cannot resolve it, so the identity is
    /// normalized lexically instead.
    #[test]
    fn a_missing_path_is_still_comparable_to_itself() {
        assert_eq!(
            comparable_identity(&PathBuf::from(project_dir()).join("./gone.kicad_pcb")).unwrap(),
            comparable_identity(&PathBuf::from(project_dir()).join("sub/../gone.kicad_pcb"))
                .unwrap()
        );
        assert_ne!(
            comparable_identity(&PathBuf::from(project_dir()).join("gone.kicad_pcb")).unwrap(),
            comparable_identity(&PathBuf::from(project_dir()).join("other.kicad_pcb")).unwrap()
        );
    }

    /// Two paths through a symlink are one board. `canonicalize` is what makes
    /// them compare equal, and losing it would turn a board KiCad *has* open
    /// into one it does not.
    #[test]
    fn a_symlinked_path_resolves_to_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.kicad_pcb");
        std::fs::write(&real, "(kicad_pcb)").unwrap();
        let link = dir.path().join("link.kicad_pcb");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(&real, &link).unwrap();

        #[cfg(unix)]
        assert_eq!(
            comparable_identity(&real).unwrap(),
            comparable_identity(&link).unwrap()
        );
    }

    /// Every message that names an open board names it as a user can paste
    /// it back. On Windows `canonicalize` returns `\\?\C:\…`, which this
    /// rejects (#673); the match itself still runs on the resolved form.
    #[test]
    fn open_boards_are_named_without_the_verbatim_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let open = dir.path().join("open.kicad_pcb");
        std::fs::write(&open, "(kicad_pcb)").unwrap();
        let requested = dir.path().join("requested.kicad_pcb");
        let document = board_document(open.to_str().unwrap(), None);
        let resolved = open.canonicalize().unwrap();
        let assert_pasteable = |shown: &str| {
            assert!(!shown.starts_with(r"\\?\"), "{shown}");
            assert_eq!(Path::new(shown).canonicalize().unwrap(), resolved);
        };

        let Err(BoardTargetError::WrongDocument { open_documents, .. }) =
            select_requested_board(std::slice::from_ref(&document), &requested)
        else {
            panic!("a different open board is the wrong document");
        };
        assert_eq!(open_documents.len(), 1);
        assert_pasteable(&open_documents[0]);

        let twice = [document.clone(), document.clone()];
        let Err(BoardTargetError::AmbiguousDocument { candidates, .. }) =
            select_requested_board(&twice, &open)
        else {
            panic!("one board open twice is ambiguous");
        };
        assert_eq!(candidates.len(), 2);
        candidates.iter().for_each(|shown| assert_pasteable(shown));

        let Err(BoardTargetError::UnresolvedDocumentIdentities { reasons, .. }) =
            select_requested_board(&twice, &requested)
        else {
            panic!("a board open twice is not a list absence can be read from");
        };
        let [reason] = reasons.as_slice() else {
            panic!("{reasons:?}");
        };
        assert!(!reason.contains(r"\\?\"), "{reason}");
        assert!(reason.contains(&display_path(&resolved)), "{reason}");
    }

    #[test]
    fn first_duplicate_finds_a_repeated_identity() {
        let a = PathBuf::from(project_dir()).join("a.kicad_pcb");
        let b = PathBuf::from(project_dir()).join("b.kicad_pcb");

        assert_eq!(first_duplicate(&[&a, &b]), None);
        assert_eq!(first_duplicate(&[&a, &b, &a]), Some(&a));
    }
}
