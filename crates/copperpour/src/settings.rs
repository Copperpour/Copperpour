pub(crate) mod backup;
#[cfg(feature = "jlcpcb")]
mod catalog;
pub(crate) mod client_setup;
mod detected;

use crate::config::{Config, ConfigLoadError};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        Html, IntoResponse, Response,
        sse::{Event, Sse},
    },
    routing::{get, post},
};
use copperpour_sexp::writer::{new_uuid, write_atomic_if_unchanged, write_new_atomic_verified};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    fs,
    future::IntoFuture,
    io::{self, ErrorKind, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    process::Command,
    sync::{mpsc, watch},
};
use tokio_stream::wrappers::ReceiverStream;

const SESSION_LENGTH: Duration = Duration::from_secs(30 * 60);
const DISCONNECT_GRACE: Duration = Duration::from_secs(2);

type Settings = BTreeMap<String, Box<RawValue>>;
type Fields = BTreeMap<String, Value>;

#[derive(Default)]
struct ClientState {
    active: usize,
    generation: u64,
}

#[derive(Clone)]
struct Session {
    path: PathBuf,
    host: String,
    token: String,
    clients: Arc<Mutex<ClientState>>,
    closed: watch::Sender<bool>,
    /// No `--config`: these are the settings the backup is for.
    backed_up: bool,
    restored: bool,
    #[cfg(feature = "jlcpcb")]
    catalog: Arc<catalog::Download>,
}

struct ClientGuard {
    session: Session,
}

impl Session {
    fn connect(&self) -> ClientGuard {
        let mut clients = self.clients.lock().unwrap();
        clients.active += 1;
        clients.generation += 1;
        ClientGuard {
            session: self.clone(),
        }
    }
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        let generation = {
            let mut clients = self.session.clients.lock().unwrap();
            clients.active -= 1;
            if clients.active > 0 || *self.session.closed.borrow() {
                return;
            }
            clients.generation
        };
        let session = self.session.clone();
        tokio::spawn(async move {
            tokio::time::sleep(DISCONNECT_GRACE).await;
            let clients = session.clients.lock().unwrap();
            if clients.active == 0 && clients.generation == generation {
                let _ = session.closed.send(true);
            }
        });
    }
}

#[derive(Serialize)]
struct Snapshot {
    fields: Fields,
    revision: String,
    path: String,
    /// The backup brought these settings back since Settings was last opened.
    restored: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changes {
    fields: Fields,
    revision: String,
}

pub async fn run(args: &[String]) -> Result<()> {
    let mut args = args.iter();
    let mut path = None;
    let mut no_browser = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-browser" if !no_browser => no_browser = true,
            "--config" if path.is_none() => {
                let value = args
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .context("--config requires a JSON file path")?;
                path = Some(PathBuf::from(value));
            }
            _ => bail!("Unexpected settings argument: {arg}"),
        }
    }

    let backed_up = path.is_none();
    let restored = backed_up && sync_backup(true);
    let path = std::path::absolute(path.unwrap_or_else(default_path))?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
        bail!("The settings page edits JSON files. Specify a .json path with --config.");
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let (closed, mut shutdown) = watch::channel(false);
    let session = Session {
        path,
        host: listener.local_addr()?.to_string(),
        token: new_uuid(),
        clients: Arc::new(Mutex::new(ClientState::default())),
        closed: closed.clone(),
        backed_up,
        restored,
        #[cfg(feature = "jlcpcb")]
        catalog: Arc::default(),
    };
    #[cfg(feature = "jlcpcb")]
    let catalog = session.catalog.clone();
    let url = format!("http://{}/#{}", session.host, session.token);
    if no_browser {
        // The user explicitly requested the session URL for manual opening.
        println!("{url}");
    }
    let browser_closed = closed.clone();
    let server = axum::serve(listener, router(session)).with_graceful_shutdown(async move {
        tokio::select! {
            _ = shutdown.wait_for(|&closed| closed) => {},
            Ok(()) = tokio::signal::ctrl_c() => { let _ = closed.send(true); },
            _ = tokio::time::sleep(SESSION_LENGTH) => { let _ = closed.send(true); },
        }
    });
    // Bound the process lifetime even if a client leaves a connection open.
    let server = tokio::time::timeout(
        SESSION_LENGTH + Duration::from_secs(5),
        server.into_future(),
    );
    tokio::pin!(server);
    let result = tokio::select! {
        result = &mut server => result,
        launch = open_browser(&url), if !no_browser => {
            if launch.is_err() {
                let _ = browser_closed.send(true);
            }
            let result = server.await;
            launch.context("Could not open the browser. Rerun with --no-browser to get a session URL.")?;
            result
        }
    };
    // The page that showed the download is gone. What it left is removed before the program ends.
    #[cfg(feature = "jlcpcb")]
    catalog.stop();
    match result {
        Ok(result) => result?,
        Err(_) => eprintln!("Copperpour Settings session expired."),
    }
    Ok(())
}

/// A failed backup never stops Settings from opening or saving.
fn sync_backup(for_settings: bool) -> bool {
    backup::sync(for_settings).unwrap_or_else(|error| {
        // Unlike `eprintln!`, this does not panic when stderr is closed.
        let _ = writeln!(io::stderr(), "Copperpour settings backup: {error:#}");
        false
    })
}

fn default_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| {
            let plugin = exe.parent()?.parent()?;
            plugin
                .join("plugin.json")
                .is_file()
                .then(|| plugin.join("settings.json"))
        })
        .unwrap_or_else(|| PathBuf::from("settings.json"))
}

async fn open_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    let mut opener = {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(target_os = "macos")]
    let mut opener = Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut opener = Command::new("xdg-open");

    // The opener can be the foreground browser. Let it outlive this settings session.
    let status = opener
        .arg(url)
        .env_remove("KICAD_API_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .context("Could not start browser opener")?;
    if !status.success() {
        bail!("Browser opener exited with {status}");
    }
    Ok(())
}

fn router(session: Session) -> Router {
    let router = Router::new();
    #[cfg(feature = "jlcpcb")]
    let router = router
        .route("/catalog", get(catalog::progress).delete(catalog::remove))
        .route(
            "/catalog/download",
            post(catalog::start).delete(catalog::cancel),
        );
    router
        .route(
            "/",
            get(|| async {
                Html(
                    include_str!("../assets/settings/index.html")
                        .replace("{version}", &crate::install::build_version_label()),
                )
            }),
        )
        .route(
            "/settings.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../assets/settings/settings.js"),
                )
            }),
        )
        .route(
            "/icon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../../packaging/resources/icon.png").as_slice(),
                )
            }),
        )
        .route("/events", get(events))
        .route("/detected", get(detected))
        .route("/client-setup", get(client_setup_status))
        .route("/client-setup/{client}/mcp", post(install_client_mcp))
        .route("/client-setup/{client}/reconnect", post(reconnect_client))
        .route("/client-setup/{client}/disconnect", post(disconnect_client))
        .route(
            "/client-setup/{client}/guidance",
            post(update_client_guidance),
        )
        .route("/update-check", post(check_update))
        .route("/settings", get(load).put(save).delete(close))
        .layer(axum::middleware::from_fn_with_state(
            session.clone(),
            protect,
        ))
        .with_state(session)
}

async fn protect(
    State(session): State<Session>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let headers = request.headers();
    if headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        != Some(&session.host)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !matches!(request.uri().path(), "/" | "/settings.js" | "/icon.png")
        && headers
            .get("x-settings-token")
            .and_then(|token| token.to_str().ok())
            != Some(&session.token)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().extend(HeaderMap::from_iter([
        (header::CACHE_CONTROL, "no-store".parse().unwrap()),
        (header::REFERRER_POLICY, "no-referrer".parse().unwrap()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap()),
        (
            header::CONTENT_SECURITY_POLICY,
            concat!(
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; ",
                "img-src 'self'; connect-src 'self'; frame-ancestors 'none'; ",
                "base-uri 'none'; form-action 'none'"
            )
            .parse()
            .unwrap(),
        ),
    ]));
    response
}

type SettingsError = (StatusCode, String);
type SettingsResult<T> = std::result::Result<T, SettingsError>;

fn file_error(error: impl std::fmt::Display) -> SettingsError {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn read(path: &Path) -> SettingsResult<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            fs::read_to_string(path).map(Some).map_err(file_error)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(file_error(error)),
        Ok(_) => Err(file_error("The settings path must be a regular file.")),
    }
}

/// The saved settings as a server would read them, or the defaults without a file.
fn load_config(path: &Path) -> SettingsResult<Config> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let error = match Config::load_from(path) {
        Ok(config) => return Ok(config),
        Err(error) => error,
    };
    // This error can quote a value, which may be secret, so it is not passed on.
    let reason = match error {
        ConfigLoadError::MalformedJson { .. } => {
            wrong_settings(&fs::read_to_string(path).map_err(file_error)?)
        }
        ConfigLoadError::InvalidSetting { .. } => {
            "startup_tools contains a name that is not a tool or toolset".to_owned()
        }
        error => return Err(file_error(error)),
    };
    let what_to_do = format!("Edit {}, then reload this page.", path.display());
    Err((
        StatusCode::UNPROCESSABLE_ENTITY,
        format!("{reason}. {what_to_do}"),
    ))
}

/// Which settings Copperpour cannot use and what they must be, without their values.
fn wrong_settings(source: &str) -> String {
    let settings: Map<String, Value> = match serde_json::from_str(source) {
        Ok(settings) => settings,
        Err(error) if error.is_data() => {
            return "The file must be a group of settings in braces".to_owned();
        }
        Err(error) => return format!("The file is not valid JSON at line {}", error.line()),
    };
    let defaults = json!(Config::default());
    let fits = |settings: Value| serde_json::from_value::<Config>(settings).is_ok();
    let mut wrong = Vec::new();
    for (name, value) in &settings {
        if fits(json!({ name: value })) {
            continue;
        }
        let before = wrong.len();
        let parts = value.as_object().filter(|_| defaults[name].is_object());
        for (part, value) in parts.into_iter().flatten() {
            if !fits(json!({ name: { part: value } })) {
                let must_be = must_be("", &defaults[name][part]);
                wrong.push(format!("{name}.{part} must be {must_be}"));
            }
        }
        if wrong.len() == before {
            wrong.push(format!("{name} must be {}", must_be(name, &defaults[name])));
        }
    }
    if wrong.is_empty() {
        return "The file lists a setting more than once".to_owned();
    }
    wrong.join("; ")
}

fn must_be(name: &str, default: &Value) -> &'static str {
    match (name, default) {
        ("transport", _) => "\"stdio\", \"http\", or \"both\"",
        ("startup_tools", _) => "a list of tool or toolset names",
        (_, Value::Bool(_)) => "true or false",
        (_, Value::Number(_)) => "a whole number",
        (_, Value::Object(_)) => "a group of settings in braces",
        _ => "text in quotes",
    }
}

fn parse(source: Option<&str>) -> SettingsResult<Settings> {
    serde_json::from_str(source.unwrap_or("{}"))
        .map_err(|error| file_error(format!("Could not read the settings file: {error}")))
}

fn revision(source: Option<&str>) -> String {
    match source {
        Some(source) => format!("{:02x?}", Sha256::digest(source).as_slice()),
        None => "new".to_owned(),
    }
}

fn ipc_key(settings: &Settings) -> &str {
    if settings.contains_key("ipc_address") {
        "ipc_address"
    } else {
        "ipc_socket_path"
    }
}

fn editable_fields() -> Fields {
    let reporting = copperpour_core::issue_reporting::IssueReportingConfig::default();
    BTreeMap::from([
        ("kicad_cli".into(), json!("")),
        ("ipc_address".into(), json!("")),
        ("jlcpcb_db_path".into(), json!("")),
        ("log_level".into(), json!("info")),
        ("transport".into(), json!("stdio")),
        ("native_specctra_bridge".into(), json!(false)),
        ("issue_reporting.enabled".into(), json!(reporting.enabled)),
        ("issue_reporting.capture".into(), json!(reporting.capture)),
        (
            "issue_reporting.automatic".into(),
            json!(reporting.automatic),
        ),
    ])
}

fn snapshot(path: &Path, source: Option<&str>) -> SettingsResult<Snapshot> {
    let settings = parse(source)?;
    let reporting: Settings = settings
        .get("issue_reporting")
        .and_then(|value| serde_json::from_str(value.get()).ok())
        .unwrap_or_default();
    let mut fields = editable_fields();
    for (name, field) in &mut fields {
        let value = if let Some(key) = name.strip_prefix("issue_reporting.") {
            reporting.get(key)
        } else {
            let key = if name == "ipc_address" {
                ipc_key(&settings)
            } else {
                name
            };
            settings.get(key)
        };
        if let Some(value) = value.and_then(|raw| serde_json::from_str(raw.get()).ok()) {
            *field = value;
        }
    }
    Ok(Snapshot {
        fields,
        revision: revision(source),
        path: path.display().to_string(),
        restored: false,
    })
}

fn patch(mut settings: Settings, fields: Fields) -> SettingsResult<Settings> {
    let defaults = editable_fields();
    for (name, value) in fields {
        let valid = match name.as_str() {
            "log_level" => matches!(
                value.as_str(),
                Some("error" | "warn" | "info" | "debug" | "trace")
            ),
            "transport" => matches!(value.as_str(), Some("stdio" | "http" | "both")),
            _ => defaults.get(&name).is_some_and(|default| {
                (default.is_boolean() && value.is_boolean())
                    || (default.is_string() && value.is_string())
            }),
        };
        if !valid {
            return Err((StatusCode::BAD_REQUEST, format!("Invalid setting: {name}")));
        }
        if name == "kicad_cli" && value.as_str().is_some_and(|path| path.trim().is_empty()) {
            // An empty configured string disables kicad-cli. Omitting the
            // key restores Config's default bare name and its discovery.
            settings.remove(&name);
            continue;
        }
        let raw = serde_json::value::to_raw_value(&value).map_err(file_error)?;
        if let Some(key) = name.strip_prefix("issue_reporting.") {
            let source = settings.get("issue_reporting").map(|value| value.get());
            let mut reporting = parse(source)?;
            reporting.insert(key.to_owned(), raw);
            settings.insert(
                "issue_reporting".to_owned(),
                serde_json::value::to_raw_value(&reporting).map_err(file_error)?,
            );
        } else {
            let name = if name == "ipc_address" {
                ipc_key(&settings).to_owned()
            } else {
                name
            };
            settings.insert(name, raw);
        }
    }
    Ok(settings)
}

async fn load(State(session): State<Session>) -> SettingsResult<Json<Snapshot>> {
    let source = read(&session.path)?;
    let mut snapshot = snapshot(&session.path, source.as_deref())?;
    snapshot.restored = session.restored;
    Ok(Json(snapshot))
}

async fn save(
    State(session): State<Session>,
    Json(changes): Json<Changes>,
) -> SettingsResult<Json<Snapshot>> {
    tokio::task::spawn_blocking(move || {
        let saved = save_changes(&session.path, changes)?;
        if session.backed_up {
            sync_backup(false);
        }
        Ok(saved)
    })
    .await
    .map_err(file_error)?
    .map(Json)
}

fn save_changes(path: &Path, changes: Changes) -> SettingsResult<Snapshot> {
    use copperpour_sexp::SexpError;
    let conflict = || {
        (
            StatusCode::CONFLICT,
            "The settings file changed. Reload the page and reapply your changes.".to_owned(),
        )
    };
    let source = read(path)?;
    if revision(source.as_deref()) != changes.revision {
        return Err(conflict());
    }
    if changes.fields.is_empty() {
        return snapshot(path, source.as_deref());
    }
    let settings = patch(parse(source.as_deref())?, changes.fields)?;
    let content = format!(
        "{}\n",
        serde_json::to_string_pretty(&settings).map_err(file_error)?
    );
    let saved = match source {
        Some(source) => write_atomic_if_unchanged(path, &source, &content),
        None => write_new_atomic_verified(path, &content),
    };
    match saved {
        Ok(()) => snapshot(path, Some(&content)),
        Err(SexpError::Conflict { .. }) => Err(conflict()),
        Err(SexpError::Io(error)) if error.kind() == ErrorKind::AlreadyExists => Err(conflict()),
        Err(SexpError::ReadbackMismatch { .. }) => Err(file_error(
            "Could not verify the written settings file. Reload the page before trying again.",
        )),
        Err(error) => Err(file_error(error)),
    }
}

async fn detected(State(session): State<Session>) -> SettingsResult<Json<Value>> {
    detected::detect(&session.path).await.map(Json)
}

async fn client_setup_status() -> SettingsResult<Json<client_setup::SetupStatus>> {
    tokio::task::spawn_blocking(client_setup::status)
        .await
        .map_err(file_error)?
        .map(Json)
}

type ClientAction = fn(client_setup::SetupClient) -> SettingsResult<&'static str>;

async fn change_client(
    client: client_setup::SetupClient,
    action: ClientAction,
) -> SettingsResult<Json<&'static str>> {
    tokio::task::spawn_blocking(move || action(client))
        .await
        .map_err(file_error)?
        .map(Json)
}

type ClientPath = RoutePath<client_setup::SetupClient>;

async fn install_client_mcp(client: ClientPath) -> SettingsResult<Json<&'static str>> {
    change_client(client.0, client_setup::register).await
}

async fn reconnect_client(client: ClientPath) -> SettingsResult<Json<&'static str>> {
    change_client(client.0, client_setup::reconnect).await
}

async fn disconnect_client(client: ClientPath) -> SettingsResult<Json<&'static str>> {
    change_client(client.0, client_setup::disconnect).await
}

async fn update_client_guidance(client: ClientPath) -> SettingsResult<Json<&'static str>> {
    change_client(client.0, client_setup::update_guidance).await
}

async fn check_update() -> SettingsResult<Json<crate::update_check::Report>> {
    crate::update_check::check()
        .await
        .map(Json)
        .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error.to_string()))
}

async fn events(
    State(session): State<Session>,
) -> Sse<impl tokio_stream::Stream<Item = std::result::Result<Event, Infallible>>> {
    let guard = session.connect();
    let mut shutdown = session.closed.subscribe();
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        let _guard = guard;
        if *shutdown.borrow()
            || tx
                .send(Ok(Event::default().event("ready").data("ok")))
                .await
                .is_err()
        {
            return;
        }
        let mut keepalive = tokio::time::interval(Duration::from_secs(1));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                _ = async { let _ = shutdown.wait_for(|&closed| closed).await; } => break,
                _ = keepalive.tick() => {
                    if tx.send(Ok(Event::default().comment("ping"))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
}

async fn close(State(session): State<Session>) -> StatusCode {
    let _ = session.closed.send(true);
    StatusCode::NO_CONTENT
}
