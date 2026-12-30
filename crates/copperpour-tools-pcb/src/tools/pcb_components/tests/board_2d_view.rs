use base64::Engine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn copy_board_fixture(dir: &Path) -> PathBuf {
    let fixture = crate::test_support::fixture_path("board_outline_kicad10.kicad_pcb");
    let board = dir.join("board.kicad_pcb");
    std::fs::copy(&fixture, &board).unwrap();
    board
}

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn read_recorded_path(log: &Path) -> PathBuf {
    let raw = std::fs::read_to_string(log)
        .unwrap_or_else(|err| panic!("read recorded output path {}: {err}", log.display()));
    PathBuf::from(raw.trim())
}

fn assert_isolated_temp_path(out_path: &Path, project_dir: &Path) {
    assert!(
        !out_path.starts_with(project_dir),
        "temp render path {} must not be inside project directory {}",
        out_path.display(),
        project_dir.display()
    );
    let temp_root = std::env::temp_dir();
    assert!(
        out_path.starts_with(&temp_root),
        "temp render path {} must be under OS temp dir {}",
        out_path.display(),
        temp_root.display()
    );
}

fn assert_temp_cleaned_up(out_path: &Path) {
    assert!(
        !out_path.exists(),
        "temp render file {} should be removed",
        out_path.display()
    );
    let parent = out_path.parent().expect("temp render path has a parent");
    assert_ne!(
        parent,
        std::env::temp_dir().as_path(),
        "temp render file {} should live inside its own per-call subdirectory",
        out_path.display()
    );
    assert!(
        !parent.exists(),
        "per-call temp directory {} should be removed",
        parent.display()
    );
}

async fn served_view(cli: &Path, board: &Path, width: u32, height: u32) -> Value {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        kicad_cli: cli.display().to_string(),
        auto_load_toolsets: true,
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 2095,
            "method": "tools/call",
            "params": {
                "name": "get_board_2d_view",
                "arguments": {
                    "board": board.to_string_lossy(),
                    "width": width,
                    "height": height,
                }
            }
        }))
        .await
        .expect("tools/call succeeds")
        .result
        .expect("tools/call returns JSON-RPC result")
}

fn decode_png_block(result: &Value) -> Vec<u8> {
    assert_eq!(result["content"][1]["mimeType"], "image/png");
    let data = result["content"][1]["data"]
        .as_str()
        .expect("image block carries base64 data");
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("valid base64 image payload")
}

fn fake_success_cli(cli_dir: &Path, log: &Path, payload: &str) -> PathBuf {
    let log_str = log.display();
    crate::tools::cli::test_support::write_script(
        cli_dir,
        "fake-kicad-cli",
        &format!(
            "#!/bin/sh\n\
             out=\"\"\nprev=\"\"\n\
             for a in \"$@\"; do\n  \
               if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi\n  \
               prev=\"$a\"\n\
             done\n\
             printf '%s' \"$out\" > \"{log_str}\"\n\
             printf '%s' '{payload}' > \"$out\"\n\
             exit 0\n"
        ),
        &format!(
            "@echo off\r\n\
             set \"out=%~4\"\r\n\
             <nul set /p =%out%> \"{log_str}\"\r\n\
             <nul set /p ={payload}> \"%out%\"\r\n\
             exit /b 0\r\n"
        ),
    )
}

#[tokio::test]
async fn get_board_2d_view_uses_isolated_temp_file_and_cleans_up_on_success() {
    let project_dir = tempfile::tempdir().unwrap();
    let support_dir = tempfile::tempdir().unwrap();
    let board = copy_board_fixture(project_dir.path());
    let log = support_dir.path().join("output-path.txt");
    let cli = fake_success_cli(support_dir.path(), &log, "PNG-OK-BYTES");

    let result = served_view(&cli, &board, 800, 600).await;
    assert_ne!(result["isError"], true, "{result}");
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["width"], 800);
    assert_eq!(body["height"], 600);
    assert_eq!(
        body["sources"],
        json!({ "board": "saved_board", "render": "kicad_cli" })
    );
    assert_eq!(decode_png_block(&result), b"PNG-OK-BYTES");

    let out_path = read_recorded_path(&log);
    assert_isolated_temp_path(&out_path, project_dir.path());
    assert_temp_cleaned_up(&out_path);
    assert_eq!(dir_entries(project_dir.path()), vec!["board.kicad_pcb"]);
}

#[cfg(unix)]
#[tokio::test]
async fn get_board_2d_view_succeeds_in_read_only_project_directory() {
    use std::os::unix::fs::PermissionsExt;

    struct RestorePermissions(PathBuf);
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    let project_dir = tempfile::tempdir().unwrap();
    let support_dir = tempfile::tempdir().unwrap();
    let board = copy_board_fixture(project_dir.path());
    let log = support_dir.path().join("output-path.txt");
    let cli = fake_success_cli(support_dir.path(), &log, "PNG-READONLY");

    std::fs::set_permissions(project_dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = RestorePermissions(project_dir.path().to_path_buf());

    let result = served_view(&cli, &board, 400, 300).await;
    assert_ne!(result["isError"], true, "{result}");
    assert_eq!(decode_png_block(&result), b"PNG-READONLY");

    let out_path = read_recorded_path(&log);
    assert_isolated_temp_path(&out_path, project_dir.path());
    assert_temp_cleaned_up(&out_path);
    assert_eq!(dir_entries(project_dir.path()), vec!["board.kicad_pcb"]);
}

#[tokio::test]
async fn get_board_2d_view_cleans_up_temp_file_on_render_failure_and_leaves_project_dir_clean() {
    let project_dir = tempfile::tempdir().unwrap();
    let support_dir = tempfile::tempdir().unwrap();
    let board = copy_board_fixture(project_dir.path());
    let log = support_dir.path().join("output-path.txt");
    let log_str = log.display();
    let cli = crate::tools::cli::test_support::write_script(
        support_dir.path(),
        "fake-kicad-cli",
        &format!(
            "#!/bin/sh\n\
             out=\"\"\nprev=\"\"\n\
             for a in \"$@\"; do\n  \
               if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi\n  \
               prev=\"$a\"\n\
             done\n\
             printf '%s' \"$out\" > \"{log_str}\"\n\
             printf 'partial' > \"$out\"\n\
             echo 'render failed' >&2\n\
             exit 1\n"
        ),
        &format!(
            "@echo off\r\n\
             set \"out=%~4\"\r\n\
             <nul set /p =%out%> \"{log_str}\"\r\n\
             <nul set /p =partial> \"%out%\"\r\n\
             echo render failed 1>&2\r\n\
             exit /b 1\r\n"
        ),
    );

    let result = served_view(&cli, &board, 800, 600).await;
    assert_eq!(result["isError"], true, "{result}");

    let out_path = read_recorded_path(&log);
    assert_isolated_temp_path(&out_path, project_dir.path());
    assert_temp_cleaned_up(&out_path);
    assert_eq!(dir_entries(project_dir.path()), vec!["board.kicad_pcb"]);
}

#[tokio::test]
async fn get_board_2d_view_cleans_up_temp_dir_on_read_failure() {
    let project_dir = tempfile::tempdir().unwrap();
    let support_dir = tempfile::tempdir().unwrap();
    let board = copy_board_fixture(project_dir.path());
    let log = support_dir.path().join("output-path.txt");
    let log_str = log.display();
    let cli = crate::tools::cli::test_support::write_script(
        support_dir.path(),
        "fake-kicad-cli",
        &format!(
            "#!/bin/sh\n\
             out=\"\"\nprev=\"\"\n\
             for a in \"$@\"; do\n  \
               if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi\n  \
               prev=\"$a\"\n\
             done\n\
             printf '%s' \"$out\" > \"{log_str}\"\n\
             exit 0\n"
        ),
        &format!(
            "@echo off\r\n\
             set \"out=%~4\"\r\n\
             <nul set /p =%out%> \"{log_str}\"\r\n\
             exit /b 0\r\n"
        ),
    );

    let result = served_view(&cli, &board, 800, 600).await;
    assert_eq!(result["isError"], true, "{result}");

    let out_path = read_recorded_path(&log);
    assert_isolated_temp_path(&out_path, project_dir.path());
    assert_temp_cleaned_up(&out_path);
    assert_eq!(dir_entries(project_dir.path()), vec!["board.kicad_pcb"]);
}

#[tokio::test]
async fn get_board_2d_view_concurrent_calls_use_distinct_temp_paths_and_do_not_clobber() {
    let project_dir = tempfile::tempdir().unwrap();
    let sync_dir = tempfile::tempdir().unwrap();
    let board = copy_board_fixture(project_dir.path());
    let sync_str = sync_dir.path().display();

    // Both calls write their output file and signal readiness before polling
    // (bounded to 5 seconds) for the peer, forcing overlap on the same board.
    let cli = crate::tools::cli::test_support::write_script(
        sync_dir.path(),
        "fake-kicad-cli",
        &format!(
            "#!/bin/sh\n\
             out=\"\"\nwidth=\"\"\nprev=\"\"\n\
             for a in \"$@\"; do\n  \
               if [ \"$prev\" = \"--output\" ]; then out=\"$a\"; fi\n  \
               if [ \"$prev\" = \"--width\" ]; then width=\"$a\"; fi\n  \
               prev=\"$a\"\n\
             done\n\
             printf '%s' \"$out\" > \"{sync_str}/out-$width.txt\"\n\
             printf 'PNG-%s' \"$width\" > \"$out\"\n\
             printf 'ready' > \"{sync_str}/ready-$width\"\n\
             if [ \"$width\" = \"300\" ]; then other=500; else other=300; fi\n\
             i=0\n\
             while [ ! -f \"{sync_str}/ready-$other\" ] && [ $i -lt 50 ]; do\n  \
               sleep 0.1\n  \
               i=$((i + 1))\n\
             done\n\
             if [ ! -f \"{sync_str}/ready-$other\" ]; then\n  \
               echo \"timed out waiting for peer $other\" >&2\n  \
               exit 1\n\
             fi\n\
             exit 0\n"
        ),
        &format!(
            "@echo off\r\n\
             set \"out=%~4\"\r\n\
             set \"width=%~6\"\r\n\
             <nul set /p =%out%> \"{sync_str}\\out-%width%.txt\"\r\n\
             <nul set /p =PNG-%width%> \"%out%\"\r\n\
             <nul set /p =ready> \"{sync_str}\\ready-%width%\"\r\n\
             if \"%width%\"==\"300\" (set \"other=500\") else (set \"other=300\")\r\n\
             for /L %%i in (1,1,10) do (\r\n  \
               if exist \"{sync_str}\\ready-%other%\" exit /b 0\r\n  \
               ping -n 2 127.0.0.1 >nul\r\n\
             )\r\n\
             if exist \"{sync_str}\\ready-%other%\" exit /b 0\r\n\
             echo timed out waiting for peer %other% 1>&2\r\n\
             exit /b 1\r\n"
        ),
    );

    let (res_300, res_500) = tokio::join!(
        served_view(&cli, &board, 300, 200),
        served_view(&cli, &board, 500, 200),
    );
    assert_ne!(res_300["isError"], true, "{res_300}");
    assert_ne!(res_500["isError"], true, "{res_500}");
    assert_eq!(decode_png_block(&res_300), b"PNG-300");
    assert_eq!(decode_png_block(&res_500), b"PNG-500");

    let out_300 = read_recorded_path(&sync_dir.path().join("out-300.txt"));
    let out_500 = read_recorded_path(&sync_dir.path().join("out-500.txt"));
    assert_ne!(
        out_300, out_500,
        "concurrent calls must use distinct output paths"
    );
    assert_ne!(
        out_300.parent(),
        out_500.parent(),
        "concurrent calls must use distinct temp subdirectories"
    );
    assert_isolated_temp_path(&out_300, project_dir.path());
    assert_isolated_temp_path(&out_500, project_dir.path());
    assert_temp_cleaned_up(&out_300);
    assert_temp_cleaned_up(&out_500);
    assert_eq!(dir_entries(project_dir.path()), vec!["board.kicad_pcb"]);
}

#[cfg(unix)]
#[tokio::test]
async fn render_pcb_png_rejects_non_utf8_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let non_utf8_out = Path::new(OsStr::from_bytes(b"/tmp/non-utf8-\xff/render.png"));
    let non_utf8_pcb = Path::new(OsStr::from_bytes(b"/tmp/non-utf8-\xff/board.kicad_pcb"));
    let valid_pcb = Path::new("/tmp/board.kicad_pcb");
    let valid_out = Path::new("/tmp/render.png");

    let out_err = crate::tools::cli::render_pcb_png("kicad-cli", valid_pcb, non_utf8_out, 800, 600)
        .await
        .expect_err("non-UTF-8 output path must return an error, not panic");
    assert!(out_err.to_string().contains("not UTF-8"), "{out_err:#}");

    let pcb_err = crate::tools::cli::render_pcb_png("kicad-cli", non_utf8_pcb, valid_out, 800, 600)
        .await
        .expect_err("non-UTF-8 board path must return an error, not panic");
    assert!(pcb_err.to_string().contains("not UTF-8"), "{pcb_err:#}");
}
