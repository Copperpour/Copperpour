/// The live KiCad's address, from `KICAD_API_SOCKET`.
///
/// Also prints the log that `RUST_LOG` asks for. A test that runs the IPC client in its own
/// process has no server to do so, and `scripts/live-ipc-tests.sh` reads the commands there.
pub(crate) fn live_kicad_socket() -> String {
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    std::env::var("KICAD_API_SOCKET").expect("KICAD_API_SOCKET is required")
}
