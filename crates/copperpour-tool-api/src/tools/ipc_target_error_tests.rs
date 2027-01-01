use super::*;

#[test]
fn ipc_document_target_failures_keep_distinct_structured_kinds() {
    let cases = [
        (
            copperpour_ipc::BoardTargetError::NoOpenDocuments {
                requested: "target.kicad_pcb".to_string(),
            },
            "wrong_document",
        ),
        (
            copperpour_ipc::BoardTargetError::WrongDocument {
                requested: "target.kicad_pcb".to_string(),
                open_documents: vec!["other.kicad_pcb".to_string()],
            },
            "wrong_document",
        ),
        (
            copperpour_ipc::BoardTargetError::AmbiguousDocument {
                requested: "target.kicad_pcb".to_string(),
                candidates: vec!["target.kicad_pcb".to_string(); 2],
            },
            "ambiguous_target",
        ),
        (
            copperpour_ipc::BoardTargetError::StaleDocument {
                requested: "target.kicad_pcb".to_string(),
                previously_bound: "target.kicad_pcb".to_string(),
                open_documents: vec!["other.kicad_pcb".to_string()],
            },
            "stale_target",
        ),
        (
            copperpour_ipc::BoardTargetError::UnresolvedDocumentIdentities {
                requested: "target.kicad_pcb".to_string(),
                reasons: vec!["unidentified document".to_string()],
            },
            "ambiguous_open_board",
        ),
        (
            copperpour_ipc::BoardTargetError::UnresolvedTransport {
                reason: copperpour_ipc::UnreachableReason::AccessDenied,
                message: "Permission denied".into(),
            },
            "editor_unavailable",
        ),
    ];

    for (error, expected_kind) in cases {
        let result = ipc_target_error_result(&error);
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some(expected_kind)
        );
    }
}
