//! A KiCad double for the IPC client tests: an in-process NNG rep0 socket that
//! decodes each `ApiRequest` and answers with a canned `ApiResponse`.
//!
//! The guard owns the socket. The worker has no receive timeout, so it keeps
//! answering however long a loaded runner idles before the first request
//! (Copperpour/Copperpour#272); dropping the guard closes the socket, which
//! wakes the worker, and joins it. `copperpour-core` has the same guard as
//! `test_support::MockIpcServer`, which these tests cannot reach.

#![allow(dead_code)]

use copperpour_ipc::builders;
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct MockKicad {
    pub url: String,
    /// Read by `mock_kicad_test.rs`, which checks the guard itself.
    pub(crate) control: nng::Socket,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// Answers each request with `respond`. `None` plays a wedged KiCad: the
/// request is accepted and never answered, so the client waits out its own
/// receive timeout.
pub fn spawn_mock<F>(respond: F) -> MockKicad
where
    F: Fn(kiapi::common::ApiRequest) -> Option<kiapi::common::ApiResponse> + Send + 'static,
{
    // inproc:// needs no port, so there is no bind-a-TcpListener-then-relisten
    // window for another process to claim the port in.
    static NEXT_MOCK: AtomicUsize = AtomicUsize::new(0);
    let url = format!(
        "inproc://mock-kicad-{}",
        NEXT_MOCK.fetch_add(1, Ordering::Relaxed)
    );

    // Listen before returning: the client dials as soon as this returns, and
    // NNG's dial fails at once if nothing is bound yet.
    let socket = nng::Socket::new(nng::Protocol::Rep0).expect("mock rep socket");
    socket.listen(&url).expect("mock listen");

    let control = socket.clone();
    let worker = std::thread::spawn(move || {
        while let Ok(message) = socket.recv() {
            let Ok(request) = kiapi::common::ApiRequest::decode(message.as_slice()) else {
                break;
            };
            // Without a reply, the next `recv` drops the request unanswered.
            let Some(response) = respond(request) else {
                continue;
            };
            let output = nng::Message::from(response.encode_to_vec().as_slice());
            if socket.send(output).is_err() {
                break;
            }
        }
    });

    MockKicad {
        url,
        control,
        worker: Some(worker),
    }
}

impl Drop for MockKicad {
    fn drop(&mut self) {
        self.control.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// An `AS_OK` reply with no payload.
pub fn ok_response() -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message: None,
    }
}

/// An `AS_OK` reply carrying `inner`.
pub fn reply_with(inner: prost_types::Any) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        message: Some(inner),
        ..ok_response()
    }
}

/// The project directory the mock's open documents report.
///
/// KiCad identifies an open PCB by a *bare* `board_filename` plus its
/// `ProjectSpecifier.path` — the form its own proto documents ("a PCB with a
/// given filename, e.g. `board.kicad_pcb`"). A mock sending `project: None`
/// was reproducing a document form KiCad does not emit, and it was the one
/// form Copperpour cannot place on disk.
/// Absolute on the platform running the test: `Path::is_absolute` is what
/// lets a project directory place a bare board filename, and a POSIX-rooted
/// path is not absolute on Windows.
pub fn mock_project_dir() -> &'static str {
    if cfg!(windows) {
        r"C:\copperpour-mock-project"
    } else {
        "/copperpour-mock-project"
    }
}

/// An open PCB named `filename` in the mock's project.
pub fn doc_for(filename: &str) -> kiapi::common::types::DocumentSpecifier {
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        project: Some(kiapi::common::types::ProjectSpecifier {
            name: "copperpour-mock".to_string(),
            path: mock_project_dir().to_string(),
        }),
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::BoardFilename(
                filename.to_string(),
            ),
        ),
    }
}

/// A footprint field named `name` showing `text` at (`x_mm`, `y_mm`).
pub fn mk_field(name: &str, text: &str, x_mm: f64, y_mm: f64) -> kiapi::board::types::Field {
    kiapi::board::types::Field {
        name: name.to_string(),
        text: Some(kiapi::board::types::BoardText {
            text: Some(kiapi::common::types::Text {
                text: text.to_string(),
                position: Some(builders::vec2(x_mm, y_mm)),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}
