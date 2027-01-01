use super::*;

#[tokio::test]
async fn missing_and_empty_artifacts_are_not_successes() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.pdf");
    let error = verify_nonempty_file(&missing, "test PDF")
        .await
        .expect_err("missing file must fail");
    assert!(error.to_string().contains("did not create"));

    let empty = dir.path().join("empty.pdf");
    std::fs::write(&empty, []).unwrap();
    let error = verify_nonempty_file(&empty, "test PDF")
        .await
        .expect_err("empty file must fail");
    assert!(error.to_string().contains("empty file"));

    let real = dir.path().join("real.pdf");
    std::fs::write(&real, b"%PDF-test").unwrap();
    assert_eq!(verify_nonempty_file(&real, "test PDF").await.unwrap(), 9);
}

#[tokio::test]
async fn stale_destination_cannot_satisfy_a_new_export() {
    let dir = tempfile::tempdir().unwrap();
    let cli = test_support::noop_cli(dir.path());
    let schematic = dir.path().join("clock.kicad_sch");
    let destination = dir.path().join("clock.pdf");
    std::fs::write(&schematic, "placeholder").unwrap();
    std::fs::write(&destination, "stale-but-nonempty").unwrap();

    let error = export_schematic_pdf(
        cli.to_str().unwrap(),
        &schematic,
        &destination,
        &SchematicPdfOptions::default(),
    )
    .await
    .expect_err("the current invocation produced no artifact");

    assert!(error.to_string().contains("did not create"), "{error:#}");
    assert_eq!(
        std::fs::read_to_string(destination).unwrap(),
        "stale-but-nonempty",
        "a failed export must preserve the previous artifact"
    );
}

#[tokio::test]
async fn publishing_replaces_a_file_with_the_longest_name_and_leaves_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    // 255 bytes, the longest name common filesystems take.
    let destination = dir.path().join(format!("{}.svg", "a".repeat(251)));
    for content in ["first", "second"] {
        publish_verified_bytes(&destination, content.as_bytes(), "test")
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), content);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[cfg(windows)]
#[tokio::test]
async fn a_read_only_file_is_replaced_unless_another_program_holds_it() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;

    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("board.svg");
    std::fs::write(&destination, "previous").unwrap();
    let mut permissions = std::fs::metadata(&destination).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&destination, permissions).unwrap();

    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&destination)
        .unwrap();
    let error = publish_verified_bytes(&destination, b"new", "test")
        .await
        .unwrap_err();
    assert!(error.is::<OutputReplaceError>(), "{error:#}");
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), "previous");
    let read_only = std::fs::metadata(&destination).unwrap().permissions();
    assert!(read_only.readonly(), "a failed export must change nothing");
    drop(held);

    publish_verified_bytes(&destination, b"new", "test")
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), "new");
}

/// A client that disconnects drops the export at whatever step it waits on.
#[cfg(windows)]
#[test]
fn a_cancelled_export_leaves_a_read_only_file_read_only() {
    use std::future::Future;
    use std::os::windows::fs::OpenOptionsExt;
    use std::task::Poll;
    const FILE_SHARE_READ: u32 = 1;

    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged.svg");
    let destination = dir.path().join("board.svg");
    std::fs::write(&staged, "new").unwrap();
    std::fs::write(&destination, "previous").unwrap();
    let mut permissions = std::fs::metadata(&destination).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&destination, permissions.clone()).unwrap();
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&destination)
        .unwrap();

    let mut finished = false;
    for polls_allowed in 1..=20 {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        finished = runtime.block_on(async {
            let mut publish = std::pin::pin!(publish_verified_file(&staged, &destination, "test"));
            let mut polls = 0;
            std::future::poll_fn(|context| {
                polls += 1;
                match publish.as_mut().poll(context) {
                    Poll::Ready(result) => {
                        assert!(result.unwrap_err().is::<OutputReplaceError>());
                        Poll::Ready(true)
                    }
                    Poll::Pending if polls == polls_allowed => Poll::Ready(false),
                    Poll::Pending => Poll::Pending,
                }
            })
            .await
        });
        // Waits for a blocking step that already started.
        drop(runtime);
        let left = std::fs::metadata(&destination).unwrap().permissions();
        let still_read_only = left.readonly();
        std::fs::set_permissions(&destination, permissions.clone()).unwrap();
        assert!(still_read_only, "cancelled after {polls_allowed} polls");
        if finished {
            break;
        }
    }
    assert!(finished, "the export never ran to its end");
}

#[tokio::test]
async fn a_missing_svg_root_is_an_error_and_publishes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cli = test_support::noop_cli(dir.path());
    let schematic = dir.path().join("clock.kicad_sch");
    let out_dir = dir.path().join("out");
    let stale_stem = out_dir.join("clock.svg");
    let destination = out_dir.join("Board.svg");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(&schematic, "placeholder").unwrap();
    std::fs::write(&stale_stem, "stale-but-nonempty").unwrap();

    let error = export_schematic_svg(
        cli.to_str().unwrap(),
        &schematic,
        &destination,
        &SchematicSvgOptions::default(),
    )
    .await
    .expect_err("the current invocation produced no artifact");

    assert!(error.to_string().contains("did not create"), "{error:#}");
    assert!(
        !destination.exists(),
        "a failed export must publish nothing"
    );
    assert_eq!(
        std::fs::read_to_string(stale_stem).unwrap(),
        "stale-but-nonempty",
        "a stale stem file in the output directory must not satisfy or be touched by a failed export"
    );
}

#[tokio::test]
async fn a_directory_destination_is_refused_without_replacing_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let cli = test_support::schematic_only_cli(dir.path());
    let schematic = dir.path().join("clock.kicad_sch");
    let destination = dir.path().join("clock.pdf");
    std::fs::write(&schematic, "placeholder").unwrap();
    std::fs::create_dir_all(&destination).unwrap();
    let sentinel = destination.join("keep.txt");
    std::fs::write(&sentinel, "do-not-delete").unwrap();

    let error = export_schematic_pdf(
        cli.to_str().unwrap(),
        &schematic,
        &destination,
        &SchematicPdfOptions::default(),
    )
    .await
    .expect_err("a directory destination must be refused before publication");

    assert!(
        error
            .to_string()
            .contains("must name a file, not a directory"),
        "{error:#}"
    );
    assert!(
        destination.is_dir(),
        "existing directory at destination must survive"
    );
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        "do-not-delete",
        "directory contents must survive staging cleanup"
    );
}
