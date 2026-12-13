//! Served order test support, shared with the core host's reporting tests.

use std::path::PathBuf;
#[cfg(feature = "jlcpcb")]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(feature = "jlcpcb")]
use std::sync::Arc;

#[cfg(feature = "jlcpcb")]
tokio::task_local! {
    /// Keeps a served order on loopback without adding its test URL to the schema.
    pub static ORDER_ENDPOINT: String;
}

/// A board that passes the order checks.
#[cfg(feature = "jlcpcb")]
pub const ORDER_BOARD: &str =
    include_str!("../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");

#[cfg(feature = "jlcpcb")]
/// Answers each request with `response` as written, or closes the
/// connection without one.
pub async fn endpoint_responding(
    response: Option<String>,
) -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<u8>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (counted, kept) = (count.clone(), last.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut request = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                let done = text.split_once("\r\n\r\n").is_some_and(|(head, _)| {
                    let length = head
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    request.len() >= head.len() + 4 + length
                });
                if done || n == 0 {
                    break;
                }
            }
            *kept.lock().unwrap() = request;
            let Some(response) = &response else {
                // The entire request arrived, but the connection closes
                // before any response: transmission is now uncertain.
                continue;
            };
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    (base, count, last)
}

/// A kicad-cli that writes one Gerber per requested layer and, when
/// `drill` is set, a drill file.
pub fn board_files_cli(dir: &std::path::Path, drill: bool) -> PathBuf {
    let (unix_drill, windows_drill) = if drill {
        (
            "printf 'M48\\n' > \"$6$(basename \"$7\" .kicad_pcb)-PTH.drl\"",
            "echo M48>\"%~6%~n7-PTH.drl\"",
        )
    } else {
        ("exit 1", "exit /b 1")
    };
    copperpour_tool_api::tools::cli::test_support::write_script(
        dir,
        "board-files-cli",
        &format!(
            "#!/bin/sh\ncase \"$3\" in\n\
             gerbers) stem=$(basename \"$8\" .kicad_pcb); IFS=,; i=0\n\
               for layer in $7; do i=$((i+1)); printf 'G04 %s*\\n' \"$layer\" > \"$5/$stem-$i.gbr\"; done ;;\n\
             drill) {unix_drill} ;;\n\
             esac\n"
        ),
        // cmd may split the layer list at its commas: gather every
        // argument between `--layers` and the board.
        &format!(
            "@echo off\r\n\
             if \"%~3\"==\"drill\" goto drill\r\n\
             if not \"%~3\"==\"gerbers\" exit /b 0\r\n\
             set \"out=%~5\"\r\n\
             shift\r\nshift\r\nshift\r\nshift\r\nshift\r\nshift\r\n\
             set \"layers=\"\r\n\
             :collect\r\n\
             if \"%~2\"==\"\" goto write\r\n\
             set \"layers=%layers%,%~1\"\r\n\
             shift\r\n\
             goto collect\r\n\
             :write\r\n\
             for %%L in (%layers%) do echo G04 %%L*>\"%out%\\%~n1-%%L.gbr\"\r\n\
             exit /b 0\r\n\
             :drill\r\n\
             {windows_drill}\r\n"
        ),
    )
}
