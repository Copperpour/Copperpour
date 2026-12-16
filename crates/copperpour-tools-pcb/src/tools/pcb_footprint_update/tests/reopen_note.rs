use super::*;

const PQFN8_ID: &str = "Package_DFN_QFN:PQFN-8-EP_6x5mm_P1.27mm_Generic";
const PQFN8: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod");

/// #949: of the stock footprints KiCad 10.0.8 placed (`issue_300_ipc.README.md`),
/// the three whose library `fp_poly` repeats its first point (the exposed-pad
/// outlines of U5 to U7) are the ones a refresh sends with an open polygon.
/// U8 is left out: its keepout zone is refused before anything is built.
#[test]
fn a_refresh_marks_the_footprints_it_sends_with_a_repeated_closing_point() {
    let marked: Vec<&str> = ISSUE_300_LIBRARIES
        .iter()
        .zip(ISSUE_300_CAPTURES)
        .take(7)
        .filter(|((_, _, source), (reference, _))| {
            let (_, updated, _) = issue_300_refresh_of(issue_300_capture(reference), source);
            builders::footprint_holds_open_polygon(&updated)
        })
        .map(|(_, (reference, _))| reference)
        .collect();
    assert_eq!(marked, ["U5", "U6", "U7"]);
}

/// #949: only an applied refresh of a footprint it sent with such a polygon
/// carries the note that the PCB Editor's DRC sees it after a save and
/// reopen; the dry run of the same plan, and an apply without one, do not.
#[test]
fn only_an_applied_refresh_notes_a_repeated_closing_point() {
    let board = Path::new("board.kicad_pcb");
    let plan = plan_on(&kicad(10, 0, 8), PQFN8_ID, PQFN8);
    assert_eq!(plan.status, PlanStatus::Ready, "{:?}", plan.diagnostics);
    assert!(plan.changes[0].sends_open_polygon);

    let dry_run = result_json(&plan_response(&plan, Reply::Preview, board));
    assert_eq!(dry_run["diagnostics"], json!([]), "{dry_run}");

    let applied = result_json(&plan_response(&plan, Reply::Applied, board));
    assert_eq!(
        applied["diagnostics"],
        json!([{
            "code": "lib_footprint_mismatch_until_reopen",
            "message": super::super::reopen_for_drc_message(1),
            "reference": "U1",
        }]),
        "{applied}"
    );

    let without = plan_on(&kicad(10, 0, 8), ISSUE_283_DIP8_ID, ISSUE_283_DIP8);
    assert_eq!(
        without.status,
        PlanStatus::Ready,
        "{:?}",
        without.diagnostics
    );
    assert!(!without.changes[0].sends_open_polygon);
    let applied = result_json(&plan_response(&without, Reply::Applied, board));
    assert_eq!(applied["diagnostics"], json!([]), "{applied}");
}

/// #949: a refresh whose commit KiCad acknowledged but whose readback failed
/// still sent the footprints, so its uncertain reply carries the same note,
/// as the sync's does. One whose commit was not acknowledged carries none.
#[test]
fn an_uncertain_refresh_after_its_commit_notes_a_repeated_closing_point() {
    let board = Path::new("board.kicad_pcb");
    let plan = plan_on(&kicad(10, 0, 8), PQFN8_ID, PQFN8);
    assert_eq!(plan.status, PlanStatus::Ready, "{:?}", plan.diagnostics);
    let uncertain = |commit_acknowledged| {
        let result = super::super::unverified_refresh(
            super::super::uncertain_after_commit(
                board,
                "the board could not be read back after the commit".to_string(),
            ),
            board,
            &plan,
            true,
            commit_acknowledged,
            &[],
        );
        assert!(result.is_error);
        result_json(&result)
    };

    let acknowledged = uncertain(true);
    assert_eq!(acknowledged["error"]["kind"], "mutation_outcome_uncertain");
    assert_eq!(
        acknowledged["diagnostics"],
        json!([{
            "code": "lib_footprint_mismatch_until_reopen",
            "message": super::super::reopen_for_drc_message(1),
            "reference": "U1",
        }]),
        "{acknowledged}"
    );
    let unacknowledged = uncertain(false);
    assert_eq!(unacknowledged["diagnostics"], json!([]), "{unacknowledged}");
}
