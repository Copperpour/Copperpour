//! The local JLCPCB parts catalog (#209): where it is, how it is built from
//! the feed, and how its rows are read and ranked. The `integration` tools'
//! handlers call it.

pub use super::parts::{CatalogPrice, CatalogPrices, JlcpchPartInfo};
use crate::sourcing::retry::get_with_backoff;
use crate::tools::{ToolContext, lcsc_packages};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::io::AsyncWriteExt;

pub const JLCPCB_FEED_BASE_URL: &str = "https://bouni.github.io/kicad-jlcpcb-tools";

pub const JLCPCB_FEED_SENTINEL: &str = "chunk_num_current_parts_fts5.txt";

pub const JLCPCB_FEED_ARCHIVE: &str = "current-parts-fts5.db.zip";

pub const JLCPCB_MAX_CHUNKS: usize = 64;

pub const JLCPCB_MAX_ARCHIVE_BYTES: u64 = 1_073_741_824;

pub const JLCPCB_MAX_DATABASE_BYTES: u64 = 8_589_934_592;

pub fn default_jlcpcb_db_path() -> Option<PathBuf> {
    crate::app_dirs::user_data_dir().map(|dir| dir.join("jlcpcb.db"))
}

/// `None` when no path is given and the user's home directory is unknown.
///
/// Both names are read because the tools sharing this disagree:
/// `enrich_datasheets` declares `db_path`, `download_jlcpcb_database` declares
/// `output_path`, and the other callers declare neither and use the configured
/// or default catalog. Each schema refuses the names it does not declare, so
/// through served dispatch a tool only ever passes its own.
pub fn resolve_db_path(args: &serde_json::Value, ctx: &ToolContext) -> Option<PathBuf> {
    if let Some(p) = args["db_path"]
        .as_str()
        .or_else(|| args["output_path"].as_str())
    {
        return Some(PathBuf::from(p));
    }
    if let Some(p) = &ctx.config.jlcpcb_db_path {
        return Some(p.clone());
    }
    default_jlcpcb_db_path()
}

/// Prices, price breaks and library types of the given LCSC IDs in the local
/// catalog, opened read-only. A price that is not a number reads as unknown,
/// and price breaks that are not text as none.
pub fn query_catalog_prices(db_path: &Path, lcsc_ids: &[String]) -> anyhow::Result<CatalogPrices> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_price_breaks = catalog_schema_version(&conn)? >= JLCPCB_CATALOG_SCHEMA_VERSION;
    let mut stmt = conn.prepare(if has_price_breaks {
        "SELECT Price, Library_Type, Price_Breaks FROM components WHERE LCSC = ?1 LIMIT 1"
    } else {
        "SELECT Price, Library_Type, NULL FROM components WHERE LCSC = ?1 LIMIT 1"
    })?;
    let mut prices = CatalogPrices {
        has_price_breaks,
        ..CatalogPrices::default()
    };
    for id in lcsc_ids {
        let mut rows = stmt.query_map(rusqlite::params![id], |row| {
            Ok(CatalogPrice {
                price: row.get::<_, Option<f64>>(0).ok().flatten().filter(|price| {
                    price.is_finite() && (*price > 0.0 || has_price_breaks && *price == 0.0)
                }),
                library_type: row.get::<_, String>(1).unwrap_or_default(),
                price_breaks: row.get::<_, String>(2).ok(),
            })
        })?;
        if let Some(price) = rows.next().transpose()? {
            prices.parts.insert(id.clone(), price);
        }
    }
    Ok(prices)
}

/// The part with this LCSC number, or `None` when the catalog doesn't have
/// it. A field the row doesn't hold as text reads as empty.
pub fn query_part_info(db_path: &Path, lcsc_id: &str) -> anyhow::Result<Option<JlcpchPartInfo>> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT LCSC, MFR_Part, Manufacturer, Datasheet, Description FROM components WHERE LCSC = ?1 LIMIT 1",
    )?;
    let mut rows = stmt.query_map(rusqlite::params![lcsc_id], |row| {
        Ok(JlcpchPartInfo {
            lcsc: row.get::<_, String>(0).unwrap_or_default(),
            mfr_part: row.get::<_, String>(1).unwrap_or_default(),
            manufacturer: row.get::<_, String>(2).unwrap_or_default(),
            datasheet: row.get::<_, String>(3).unwrap_or_default(),
            description: row.get::<_, String>(4).unwrap_or_default(),
        })
    })?;
    Ok(rows.next().transpose()?)
}

/// The datasheet of the part with this LCSC number, or else this MPN. `None`
/// when the catalog doesn't have the part, or has no datasheet for it.
pub fn query_datasheet(
    db_path: &Path,
    lcsc_id: Option<&str>,
    mpn: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let (sql, param) = match (lcsc_id, mpn) {
        // An LCSC ID is the primary key shape, so it wins when both are given.
        (Some(id), _) => (
            "SELECT Datasheet FROM components WHERE LCSC = ?1 LIMIT 1",
            id,
        ),
        (None, Some(mpn)) => (
            "SELECT Datasheet FROM components WHERE MFR_Part = ?1 LIMIT 1",
            mpn,
        ),
        (None, None) => return Ok(None),
    };
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query_map(rusqlite::params![param], |row| catalog_text(row, 0))?;
    Ok(rows
        .next()
        .transpose()?
        .flatten()
        .filter(|url| !url.is_empty()))
}

pub fn parse_jlcpcb_chunk_count(value: &str) -> anyhow::Result<usize> {
    let chunk_count = value
        .trim()
        .parse::<usize>()
        .map_err(|_| anyhow::anyhow!("Invalid JLCPCB feed chunk count: {value:?}"))?;
    if !(1..=JLCPCB_MAX_CHUNKS).contains(&chunk_count) {
        anyhow::bail!(
            "JLCPCB feed chunk count {chunk_count} is outside the supported range 1..={JLCPCB_MAX_CHUNKS}"
        );
    }
    Ok(chunk_count)
}

/// Follows and stops an [`install_jlcpcb_catalog`] from another task.
#[derive(Default)]
pub struct CatalogInstall {
    pub downloaded_bytes: AtomicU64,
    /// The download is complete, and the catalog is being built from it.
    pub preparing: AtomicBool,
    /// Set this to stop.
    pub canceled: AtomicBool,
    /// Fail instead of replacing a catalog, also one that appears during the download.
    pub keep_existing: bool,
}

impl CatalogInstall {
    fn check(&self) -> Result<(), CatalogInstallError> {
        if self.canceled.load(Ordering::Relaxed) {
            return Err(CatalogInstallError::Canceled);
        }
        Ok(())
    }

    async fn until_canceled(&self) {
        while self.check().is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

/// Reads until the install is canceled.
struct WhileInstalling<'a, R>(R, &'a CatalogInstall);

impl<R: io::Read> io::Read for WhileInstalling<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.1.check().map_err(io::Error::other)?;
        self.0.read(buffer)
    }
}

/// An error with the causes its own message leaves out: reqwest names only the
/// URL, and keeps "connection refused" or a DNS failure in `source()`.
pub fn error_with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// Typed failure from downloading, building, verifying, or installing the
/// local JLCPCB parts catalog.
#[derive(Debug, thiserror::Error)]
pub enum CatalogInstallError {
    #[error("Failed to prepare catalog directory '{}': {source}", path.display())]
    PrepareDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Canceled.")]
    Canceled,
    #[error("Failed to initialize HTTP client for JLCPCB feed: {source}")]
    HttpClient {
        #[source]
        source: reqwest::Error,
    },
    #[error("Failed to fetch JLCPCB feed '{url}': {}", error_with_causes(source))]
    FeedRequest {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("JLCPCB feed '{url}' returned HTTP {status}")]
    FeedHttpStatus {
        url: String,
        status: reqwest::StatusCode,
    },
    #[error("{reason}")]
    InvalidFeedData { reason: String },
    #[error("Failed to {stage}: {source}")]
    StagingIo {
        stage: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("Failed during SQLite {stage}: {source}")]
    SqliteBuild {
        stage: &'static str,
        #[source]
        source: rusqlite::Error,
    },
    /// The catalog built here is damaged, which the feed is not to blame for.
    #[error("The generated JLCPCB database failed validation: {reason}")]
    InvalidBuild { reason: String },
    #[error("Another file was put at this location meanwhile.")]
    TargetAlreadyExists { destination: PathBuf },
    #[error("Failed to install JLCPCB database at '{}': {source}", destination.display())]
    ReplaceFailed {
        destination: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Uncertain JLCPCB database installation at '{}': {reason}", destination.display())]
    ReplaceUncertain {
        destination: PathBuf,
        reason: String,
    },
    #[error("JLCPCB catalog build task failed: {source}")]
    BuildTask {
        #[source]
        source: tokio::task::JoinError,
    },
}

#[derive(Debug)]
pub struct InstalledCatalog {
    pub chunk_count: usize,
    pub downloaded_bytes: u64,
    pub part_count: u64,
    pub size_bytes: u64,
}

/// Download the feed and put the catalog at `db_path`, replacing an earlier one
/// only when the new one is complete, or never with `keep_existing`. Works in a
/// temporary folder beside it.
pub async fn install_jlcpcb_catalog(
    db_path: &Path,
    install: std::sync::Arc<CatalogInstall>,
) -> Result<InstalledCatalog, CatalogInstallError> {
    install_jlcpcb_catalog_from_feed(JLCPCB_FEED_BASE_URL, db_path, install).await
}

/// Download from `feed` and put the catalog at `db_path`, verifying the
/// installed file before returning.
pub async fn install_jlcpcb_catalog_from_feed(
    feed: &str,
    db_path: &Path,
    install: std::sync::Arc<CatalogInstall>,
) -> Result<InstalledCatalog, CatalogInstallError> {
    let db_parent = copperpour_sexp::writer::parent_directory(db_path);
    tokio::fs::create_dir_all(db_parent)
        .await
        .map_err(|source| CatalogInstallError::PrepareDirectory {
            path: db_parent.to_path_buf(),
            source,
        })?;
    let work_dir = tempfile::Builder::new()
        .prefix("copperpour-jlcpcb-")
        .tempdir_in(db_parent)
        .map_err(|source| CatalogInstallError::PrepareDirectory {
            path: db_parent.to_path_buf(),
            source,
        })?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|source| CatalogInstallError::HttpClient { source })?;
    let archive_path = work_dir.path().join(JLCPCB_FEED_ARCHIVE);

    // A server that does not answer must not hold up a cancel.
    let (chunk_count, downloaded_bytes) = tokio::select! {
        result = download_jlcpcb_archive(&client, feed, &archive_path, &install) => result?,
        () = install.until_canceled() => return Err(CatalogInstallError::Canceled),
    };
    install.preparing.store(true, Ordering::Relaxed);
    let db_path = db_path.to_path_buf();
    // The folder goes along, so that it outlives a caller that stops waiting.
    tokio::task::spawn_blocking(move || {
        let upstream_path = work_dir.path().join("upstream.db");
        let staged_path = work_dir.path().join("copperpour.db");
        let backup_path = work_dir.path().join("previous.db");
        let result: Result<InstalledCatalog, CatalogInstallError> = (|| {
            extract_jlcpcb_database(&archive_path, &upstream_path, &install)?;
            let part_count =
                build_copperpour_jlcpcb_database(&upstream_path, &staged_path, &install)?;
            install.check()?;
            let size_bytes = std::fs::metadata(&staged_path)
                .map_err(|source| CatalogInstallError::StagingIo {
                    stage: "read staged catalog metadata",
                    source,
                })?
                .len();
            if install.keep_existing {
                tempfile::TempPath::try_from_path(staged_path)
                    .map_err(|source| CatalogInstallError::StagingIo {
                        stage: "prepare staged catalog for no-clobber install",
                        source,
                    })?
                    .persist_noclobber(&db_path)
                    .map_err(|error| match error.error.kind() {
                        io::ErrorKind::AlreadyExists => CatalogInstallError::TargetAlreadyExists {
                            destination: db_path.clone(),
                        },
                        _ => CatalogInstallError::ReplaceFailed {
                            destination: db_path.clone(),
                            source: error.error,
                        },
                    })?;
            } else {
                replace_jlcpcb_database(&staged_path, &db_path, &backup_path)?;
            }
            verify_installed_catalog(&db_path, size_bytes)?;
            Ok(InstalledCatalog {
                chunk_count,
                downloaded_bytes,
                part_count,
                size_bytes,
            })
        })();
        keep_backup_if_uncertain(result, work_dir, &backup_path)
    })
    .await
    .map_err(|source| CatalogInstallError::BuildTask { source })?
}

/// Deletes the staging folder, except after an uncertain replacement that left
/// the previous catalog in it. Then only that file stays, and the error names it.
fn keep_backup_if_uncertain(
    result: Result<InstalledCatalog, CatalogInstallError>,
    work_dir: tempfile::TempDir,
    backup_path: &Path,
) -> Result<InstalledCatalog, CatalogInstallError> {
    match result {
        Err(CatalogInstallError::ReplaceUncertain {
            destination,
            reason,
        }) if backup_path.exists() => {
            let folder = work_dir.keep();
            // The archive and the databases beside the backup take over 1 GB.
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                if entry.path() != backup_path {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
            Err(CatalogInstallError::ReplaceUncertain {
                destination,
                reason: format!(
                    "{reason}. The previous catalog was preserved at '{}'; delete the folder '{}' when it is no longer needed",
                    backup_path.display(),
                    folder.display()
                ),
            })
        }
        result => result,
    }
}

/// Confirm the installed catalog file exists as a regular file with the
/// expected byte length after replacement.
pub fn verify_installed_catalog(
    destination: &Path,
    expected_size_bytes: u64,
) -> Result<(), CatalogInstallError> {
    let meta =
        std::fs::metadata(destination).map_err(|source| CatalogInstallError::ReplaceUncertain {
            destination: destination.to_path_buf(),
            reason: format!("the catalog was written, but readback metadata failed: {source}"),
        })?;
    if !meta.is_file() {
        return Err(CatalogInstallError::ReplaceUncertain {
            destination: destination.to_path_buf(),
            reason: "the catalog was written, but the destination is not a regular file".to_owned(),
        });
    }
    if meta.len() != expected_size_bytes {
        return Err(CatalogInstallError::ReplaceUncertain {
            destination: destination.to_path_buf(),
            reason: format!(
                "the catalog was written, but its size is {} bytes instead of the expected {} bytes",
                meta.len(),
                expected_size_bytes
            ),
        });
    }
    Ok(())
}

async fn download_jlcpcb_archive(
    client: &reqwest::Client,
    feed: &str,
    archive_path: &Path,
    install: &CatalogInstall,
) -> Result<(usize, u64), CatalogInstallError> {
    let sentinel_url = format!("{feed}/{JLCPCB_FEED_SENTINEL}");
    let sentinel_response = get_with_backoff(client, &sentinel_url)
        .await
        .map_err(|source| CatalogInstallError::FeedRequest {
            url: sentinel_url.clone(),
            source,
        })?;
    if !sentinel_response.status().is_success() {
        return Err(CatalogInstallError::FeedHttpStatus {
            url: sentinel_url,
            status: sentinel_response.status(),
        });
    }
    let sentinel_text =
        sentinel_response
            .text()
            .await
            .map_err(|source| CatalogInstallError::FeedRequest {
                url: sentinel_url,
                source,
            })?;
    let chunk_count = parse_jlcpcb_chunk_count(&sentinel_text).map_err(|error| {
        CatalogInstallError::InvalidFeedData {
            reason: error.to_string(),
        }
    })?;

    let mut archive = tokio::fs::File::create(archive_path)
        .await
        .map_err(|source| CatalogInstallError::StagingIo {
            stage: "create staged archive file",
            source,
        })?;
    let mut downloaded_bytes = 0u64;
    for chunk_number in 1..=chunk_count {
        let chunk_url = format!("{feed}/{JLCPCB_FEED_ARCHIVE}.{chunk_number:03}");
        let mut response = get_with_backoff(client, &chunk_url)
            .await
            .map_err(|source| CatalogInstallError::FeedRequest {
                url: chunk_url.clone(),
                source,
            })?;
        if !response.status().is_success() {
            return Err(CatalogInstallError::FeedHttpStatus {
                url: chunk_url,
                status: response.status(),
            });
        }

        while let Some(bytes) =
            response
                .chunk()
                .await
                .map_err(|source| CatalogInstallError::FeedRequest {
                    url: chunk_url.clone(),
                    source,
                })?
        {
            downloaded_bytes = downloaded_bytes
                .checked_add(bytes.len() as u64)
                .ok_or_else(|| CatalogInstallError::InvalidFeedData {
                    reason: "JLCPCB archive size overflow".to_owned(),
                })?;
            if downloaded_bytes > JLCPCB_MAX_ARCHIVE_BYTES {
                return Err(CatalogInstallError::InvalidFeedData {
                    reason: format!(
                        "JLCPCB archive exceeds the {} byte safety limit",
                        JLCPCB_MAX_ARCHIVE_BYTES
                    ),
                });
            }
            archive
                .write_all(&bytes)
                .await
                .map_err(|source| CatalogInstallError::StagingIo {
                    stage: "write staged archive chunk",
                    source,
                })?;
            install
                .downloaded_bytes
                .store(downloaded_bytes, Ordering::Relaxed);
        }
    }
    finish_staged_archive(archive).await?;
    Ok((chunk_count, downloaded_bytes))
}

/// `write_all` returns before tokio has written the data, and `sync_all` drops
/// the error of that last write, so only `flush` reports a disk that is full.
async fn finish_staged_archive(mut archive: tokio::fs::File) -> Result<(), CatalogInstallError> {
    archive
        .flush()
        .await
        .map_err(|source| CatalogInstallError::StagingIo {
            stage: "write staged archive chunk",
            source,
        })?;
    archive
        .sync_all()
        .await
        .map_err(|source| CatalogInstallError::StagingIo {
            stage: "sync staged archive file",
            source,
        })
}

fn map_zip_error(error: zip::result::ZipError, stage: &'static str) -> CatalogInstallError {
    match error {
        zip::result::ZipError::Io(source) if source.kind() == io::ErrorKind::UnexpectedEof => {
            CatalogInstallError::InvalidFeedData {
                reason: format!("JLCPCB archive ended unexpectedly: {source}"),
            }
        }
        zip::result::ZipError::Io(source) => CatalogInstallError::StagingIo { stage, source },
        other => CatalogInstallError::InvalidFeedData {
            reason: format!("Invalid JLCPCB archive: {other}"),
        },
    }
}

fn classify_extract_read_error(source: io::Error, canceled: bool) -> CatalogInstallError {
    if canceled {
        return CatalogInstallError::Canceled;
    }
    // flate2 reports a corrupt stream as `InvalidInput`; the system's own error has a code.
    let corrupt = source.kind() == io::ErrorKind::InvalidInput && source.raw_os_error().is_none();
    if corrupt
        || matches!(
            source.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
        )
    {
        return CatalogInstallError::InvalidFeedData {
            reason: format!("Failed to decompress JLCPCB archive: {source}"),
        };
    }
    CatalogInstallError::StagingIo {
        stage: "read staged archive entry",
        source,
    }
}

fn extract_jlcpcb_database(
    archive_path: &Path,
    output_path: &Path,
    install: &CatalogInstall,
) -> Result<(), CatalogInstallError> {
    let archive_file =
        std::fs::File::open(archive_path).map_err(|source| CatalogInstallError::StagingIo {
            stage: "open staged archive",
            source,
        })?;
    let mut archive = zip::ZipArchive::new(archive_file)
        .map_err(|error| map_zip_error(error, "read staged archive"))?;
    if archive.len() != 1 {
        return Err(CatalogInstallError::InvalidFeedData {
            reason: format!(
                "JLCPCB archive must contain exactly one database file; found {} entries",
                archive.len()
            ),
        });
    }

    let database = archive
        .by_index(0)
        .map_err(|error| map_zip_error(error, "read staged archive entry"))?;
    if database.is_dir() || database.enclosed_name().is_none() {
        return Err(CatalogInstallError::InvalidFeedData {
            reason: "JLCPCB archive does not contain a safe database file".to_owned(),
        });
    }
    if database.size() > JLCPCB_MAX_DATABASE_BYTES {
        return Err(CatalogInstallError::InvalidFeedData {
            reason: format!(
                "JLCPCB database exceeds the {} byte safety limit",
                JLCPCB_MAX_DATABASE_BYTES
            ),
        });
    }

    let output_file =
        std::fs::File::create(output_path).map_err(|source| CatalogInstallError::StagingIo {
            stage: "create extracted database file",
            source,
        })?;
    let mut output = BufWriter::new(output_file);
    let mut reader = WhileInstalling(database, install);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match io::Read::read(&mut reader, &mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(source) if source.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => {
                return Err(classify_extract_read_error(
                    source,
                    install.canceled.load(Ordering::Relaxed),
                ));
            }
        };
        io::Write::write_all(&mut output, &buffer[..read]).map_err(|source| {
            CatalogInstallError::StagingIo {
                stage: "write extracted database",
                source,
            }
        })?;
    }
    output
        .into_inner()
        .map_err(|error| CatalogInstallError::StagingIo {
            stage: "flush extracted database",
            source: error.into_error(),
        })?
        .sync_all()
        .map_err(|source| CatalogInstallError::StagingIo {
            stage: "sync extracted database",
            source,
        })?;
    Ok(())
}

fn map_sqlite_error(
    source: rusqlite::Error,
    stage: &'static str,
    install: &CatalogInstall,
    upstream_data: bool,
) -> CatalogInstallError {
    if install.canceled.load(Ordering::Relaxed) {
        return CatalogInstallError::Canceled;
    }
    map_sqlite_data_error(source, stage, upstream_data)
}

fn map_sqlite_data_error(
    source: rusqlite::Error,
    stage: &'static str,
    upstream_data: bool,
) -> CatalogInstallError {
    if upstream_data
        && matches!(
            source.sqlite_error_code(),
            Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
        )
    {
        return CatalogInstallError::InvalidFeedData {
            reason: format!("JLCPCB feed database is invalid during {stage}: {source}"),
        };
    }
    CatalogInstallError::SqliteBuild { stage, source }
}

fn validate_upstream_schema_typed(conn: &rusqlite::Connection) -> Result<(), CatalogInstallError> {
    let mut statement = conn
        .prepare("PRAGMA table_info(parts)")
        .map_err(|source| map_sqlite_data_error(source, "prepare upstream schema query", true))?;
    let columns: HashSet<String> = statement
        .query_map([], |row| row.get(1))
        .map_err(|source| map_sqlite_data_error(source, "query upstream schema", true))?
        .collect::<rusqlite::Result<_>>()
        .map_err(|source| map_sqlite_data_error(source, "read upstream schema rows", true))?;
    let required = [
        "LCSC Part",
        "First Category",
        "Second Category",
        "MFR.Part",
        "Package",
        "Manufacturer",
        "Library Type",
        "Description",
        "Datasheet",
        "Price",
        "Stock",
    ];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|column| !columns.contains(*column))
        .collect();
    if !missing.is_empty() {
        return Err(CatalogInstallError::InvalidFeedData {
            reason: format!(
                "JLCPCB feed schema is missing required columns: {}",
                missing.join(", ")
            ),
        });
    }
    Ok(())
}

pub fn validate_upstream_schema(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    validate_upstream_schema_typed(conn).map_err(Into::into)
}

/// The `user_version` of a catalog that keeps unknown prices and stock as
/// NULL (#63). Version 1 stored them as 0, which cannot be told from a real 0.
pub const JLCPCB_CATALOG_SCHEMA_VERSION: i64 = 2;

pub fn build_copperpour_jlcpcb_database(
    upstream_path: &Path,
    output_path: &Path,
    install: &std::sync::Arc<CatalogInstall>,
) -> Result<u64, CatalogInstallError> {
    let upstream = rusqlite::Connection::open_with_flags(
        upstream_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|source| map_sqlite_error(source, "open upstream database", install, true))?;
    validate_upstream_schema_typed(&upstream)?;
    drop(upstream);

    let mut output = rusqlite::Connection::open(output_path)
        .map_err(|source| map_sqlite_error(source, "open staged database", install, false))?;
    let canceled = install.clone();
    output
        .progress_handler(10_000, Some(move || canceled.check().is_err()))
        .map_err(|source| map_sqlite_error(source, "configure progress handler", install, false))?;
    output
        .execute_batch(
            "PRAGMA journal_mode = OFF;
         PRAGMA synchronous = OFF;
         PRAGMA temp_store = MEMORY;",
        )
        .map_err(|source| map_sqlite_error(source, "configure staged database", install, false))?;
    let upstream_path = upstream_path.to_string_lossy().into_owned();
    output
        .execute(
            "ATTACH DATABASE ?1 AS upstream",
            rusqlite::params![upstream_path],
        )
        .map_err(|source| map_sqlite_error(source, "attach upstream database", install, true))?;

    let transaction = output
        .transaction()
        .map_err(|source| map_sqlite_error(source, "begin build transaction", install, false))?;
    transaction
        .execute_batch(
            "CREATE TABLE components (
             LCSC TEXT NOT NULL PRIMARY KEY,
             MFR_Part TEXT NOT NULL,
             Package TEXT NOT NULL,
             Manufacturer TEXT NOT NULL,
             Library_Type TEXT NOT NULL,
             Description TEXT NOT NULL,
             Datasheet TEXT NOT NULL,
             Price REAL,
             Stock INTEGER,
             Category TEXT NOT NULL,
             Price_Breaks TEXT
         );",
        )
        .map_err(|source| map_sqlite_error(source, "create components table", install, false))?;
    transaction
        .pragma_update(None, "user_version", JLCPCB_CATALOG_SCHEMA_VERSION)
        .map_err(|source| map_sqlite_error(source, "set catalog schema version", install, false))?;
    // A price or stock cell that is empty or not a number is stored as NULL,
    // not 0, so a reader can tell "unknown" from free or out of stock (#63).
    // The price is the first price break; all of them are kept as given in
    // Price_Breaks, e.g. `1-9:0.012,10-99:0.008`.
    let imported = transaction
        .execute(
            "INSERT INTO components (
             LCSC, MFR_Part, Package, Manufacturer, Library_Type,
             Description, Datasheet, Price, Stock, Category, Price_Breaks
         )
         SELECT
             COALESCE(\"LCSC Part\", ''),
             COALESCE(\"MFR.Part\", ''),
             COALESCE(\"Package\", ''),
             COALESCE(\"Manufacturer\", ''),
             COALESCE(\"Library Type\", ''),
             COALESCE(\"Description\", ''),
             COALESCE(\"Datasheet\", ''),
             CASE
                 WHEN first_price GLOB '[0-9]*' OR first_price GLOB '.[0-9]*'
                 THEN CAST(first_price AS REAL)
             END,
             CASE
                 WHEN stock_text <> '' AND stock_text NOT GLOB '*[^0-9]*'
                 THEN CAST(stock_text AS INTEGER)
                 WHEN stock_text GLOB '[0-9]*.0'
                     AND substr(stock_text, 1, length(stock_text) - 2) NOT GLOB '*[^0-9]*'
                 THEN CAST(stock_text AS INTEGER)
             END,
             CASE
                 WHEN COALESCE(\"First Category\", '') = '' THEN COALESCE(\"Second Category\", '')
                 WHEN COALESCE(\"Second Category\", '') = '' THEN \"First Category\"
                 ELSE \"First Category\" || ' / ' || \"Second Category\"
             END,
             NULLIF(price_text, '')
         FROM (
             SELECT *,
                 trim(CASE
                     WHEN instr(price_text, ':') > 0
                     THEN substr(price_text, instr(price_text, ':') + 1)
                     ELSE price_text
                 END) AS first_price
             FROM (
                 SELECT *,
                     trim(CAST(COALESCE(\"Price\", '') AS TEXT)) AS price_text,
                     trim(CAST(COALESCE(\"Stock\", '') AS TEXT)) AS stock_text
                 FROM upstream.parts
             )
         )",
            [],
        )
        .map_err(|source| map_sqlite_error(source, "import components", install, true))?;
    // components_stock_idx lets the in-stock search count the parts whose
    // stock is unknown (`Stock IS NULL`) without scanning the table.
    transaction
        .execute_batch(
            "CREATE INDEX components_mfr_part_idx ON components(MFR_Part);
         CREATE INDEX components_package_idx ON components(Package);
         CREATE INDEX components_library_stock_idx ON components(Library_Type, Stock);
         CREATE INDEX components_category_idx ON components(Category);
         CREATE INDEX components_stock_idx ON components(Stock);",
        )
        .map_err(|source| map_sqlite_error(source, "create component indexes", install, false))?;
    transaction
        .commit()
        .map_err(|source| map_sqlite_error(source, "commit build transaction", install, false))?;
    output
        .execute_batch("DETACH DATABASE upstream; PRAGMA synchronous = FULL;")
        .map_err(|source| map_sqlite_error(source, "finalize staged database", install, false))?;

    let part_count: i64 = output
        .query_row("SELECT COUNT(*) FROM components", [], |row| row.get(0))
        .map_err(|source| map_sqlite_error(source, "count imported components", install, false))?;
    if imported == 0 || part_count <= 0 {
        return Err(CatalogInstallError::InvalidFeedData {
            reason: "JLCPCB feed did not contain any components".to_owned(),
        });
    }
    check_built_database(&output, install)?;
    drop(output);
    u64::try_from(part_count).map_err(|_| CatalogInstallError::InvalidBuild {
        reason: format!("invalid part count {part_count}"),
    })
}

fn check_built_database(
    output: &rusqlite::Connection,
    install: &CatalogInstall,
) -> Result<(), CatalogInstallError> {
    let quick_check: String = output
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|source| map_sqlite_error(source, "validate staged database", install, false))?;
    if quick_check != "ok" {
        return Err(CatalogInstallError::InvalidBuild {
            reason: quick_check,
        });
    }
    Ok(())
}

pub fn replace_jlcpcb_database(
    staged_path: &Path,
    destination: &Path,
    backup_path: &Path,
) -> Result<(), CatalogInstallError> {
    replace_jlcpcb_database_with(
        staged_path,
        destination,
        backup_path,
        |from, to| std::fs::rename(from, to),
        |path| std::fs::remove_file(path),
    )
}

fn replace_jlcpcb_database_with<R, D>(
    staged_path: &Path,
    destination: &Path,
    backup_path: &Path,
    mut rename: R,
    mut remove_file: D,
) -> Result<(), CatalogInstallError>
where
    R: FnMut(&Path, &Path) -> io::Result<()>,
    D: FnMut(&Path) -> io::Result<()>,
{
    if !destination.exists() {
        rename(staged_path, destination).map_err(|source| CatalogInstallError::ReplaceFailed {
            destination: destination.to_path_buf(),
            source,
        })?;
        return Ok(());
    }

    rename(destination, backup_path).map_err(|source| CatalogInstallError::ReplaceFailed {
        destination: destination.to_path_buf(),
        source,
    })?;
    if let Err(install_error) = rename(staged_path, destination) {
        if let Err(restore_error) = rename(backup_path, destination) {
            return Err(CatalogInstallError::ReplaceUncertain {
                destination: destination.to_path_buf(),
                reason: format!(
                    "Failed to install the new JLCPCB database ({install_error}) and restore the previous database ({restore_error})"
                ),
            });
        }
        return Err(CatalogInstallError::ReplaceFailed {
            destination: destination.to_path_buf(),
            source: install_error,
        });
    }
    remove_file(backup_path).map_err(|error| CatalogInstallError::ReplaceUncertain {
        destination: destination.to_path_buf(),
        reason: format!(
            "Installed the new JLCPCB database, but failed to remove the previous backup file ({error})"
        ),
    })?;
    Ok(())
}

/// Columns `search_jlcpcb_parts` matches every query word against, in the
/// order they appear in the SQL and in the response's `search_fields`.
pub const JLCPCB_SEARCH_FIELDS: [&str; 5] =
    ["Description", "MFR_Part", "LCSC", "Package", "Manufacturer"];

/// The query words a part must all contain: the single source for both the
/// SQL and the `tokens` evidence in the response.
pub fn jlcpcb_search_tokens(query: &str) -> Vec<String> {
    query.split_whitespace().map(String::from).collect()
}

/// Whether a query word reads as a component value: a number, optionally
/// followed by an SI prefix and a unit (`20pF`, `20p`, `4.7uF`, `1k`, `10kΩ`,
/// `16V`, `8MHz`, `0402`). Such a word must match as a whole value, so `20pF`
/// no longer finds `220pF` and `1k` no longer finds `10k` (#786). Any other
/// word, an MPN prefix like `0603WAF` included, still matches as a substring.
pub fn is_jlcpcb_value_token(token: &str) -> bool {
    let lower = token.to_lowercase();
    let rest = lower.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if rest.len() == lower.len() || !lower.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let rest = rest
        .strip_prefix(['p', 'n', 'u', 'µ', 'm', 'k', 'g'])
        .unwrap_or(rest);
    matches!(
        rest,
        "" | "f" | "h" | "v" | "a" | "w" | "r" | "ω" | "ohm" | "hz"
    )
}

/// `%`, `_` and `\` matched literally by a `LIKE … ESCAPE '\'`.
pub fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The separator between a category's group and subcategory in the catalog,
/// as the database build writes it.
pub const JLCPCB_CATEGORY_SEPARATOR: &str = " / ";

/// A catalog text cell, or `None` when it is NULL or cannot be read as text.
/// A number is read as its text, as a hand-made catalog may store an MPN.
pub fn catalog_text(row: &rusqlite::Row, index: usize) -> rusqlite::Result<Option<String>> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(index)? {
        ValueRef::Text(text) => std::str::from_utf8(text).ok().map(str::to_owned),
        ValueRef::Integer(number) => Some(number.to_string()),
        ValueRef::Real(number) => Some(number.to_string()),
        ValueRef::Null | ValueRef::Blob(_) => None,
    })
}

/// A catalog price, or `None` when it is NULL or not a number (#63). A text
/// cell that holds a number is read as that number.
pub fn catalog_price(row: &rusqlite::Row, index: usize) -> rusqlite::Result<Option<f64>> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(index)? {
        ValueRef::Real(price) => Some(price),
        ValueRef::Integer(price) => Some(price as f64),
        ValueRef::Text(text) => std::str::from_utf8(text)
            .ok()
            .and_then(|text| text.trim().parse::<f64>().ok()),
        ValueRef::Null | ValueRef::Blob(_) => None,
    }
    .filter(|price| price.is_finite()))
}

/// A catalog stock count, or `None` when it is NULL or not a whole number.
pub fn catalog_stock(row: &rusqlite::Row, index: usize) -> rusqlite::Result<Option<i64>> {
    use rusqlite::types::ValueRef;
    Ok(match row.get_ref(index)? {
        ValueRef::Integer(stock) => Some(stock),
        ValueRef::Real(stock) if stock.is_finite() && stock.fract() == 0.0 => Some(stock as i64),
        ValueRef::Text(text) => std::str::from_utf8(text)
            .ok()
            .and_then(|text| text.trim().parse::<i64>().ok()),
        _ => None,
    })
}

/// A part as the catalog tools report it. A value the catalog does not have,
/// or cannot convert, is null: an unknown price is not free and an unknown
/// stock is not out of stock (#63). A row without an LCSC number is an error.
pub fn row_to_part_json(row: &rusqlite::Row) -> rusqlite::Result<serde_json::Value> {
    let Some(lcsc) = catalog_text(row, 0)?.filter(|lcsc| !lcsc.trim().is_empty()) else {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Null,
            "a JLCPCB catalog row has no LCSC number".into(),
        ));
    };
    // The exact LCSC PDF URL for most parts. Omitted here once made a caller
    // unable to get a datasheet the table already held (#255); an empty cell
    // reads as null rather than "" so callers can test presence directly.
    let datasheet_url = catalog_text(row, 6)?.filter(|url| !url.is_empty());
    Ok(json!({
        "lcsc": lcsc,
        "mpn": catalog_text(row, 1)?,
        "package": catalog_text(row, 2)?,
        "manufacturer": catalog_text(row, 3)?,
        "library_type": catalog_text(row, 4)?,
        "description": catalog_text(row, 5)?,
        "datasheet_url": datasheet_url,
        "price": catalog_price(row, 7)?,
        "stock": catalog_stock(row, 8)?
    }))
}

/// Whether every value word matches one of the part's searchable fields as a
/// whole value. The SQL `LIKE` cannot see value boundaries.
pub fn part_has_values(part: &serde_json::Value, value_tokens: &[&String]) -> bool {
    value_tokens.iter().all(|token| {
        ["description", "mpn", "lcsc", "package", "manufacturer"]
            .iter()
            .any(|field| {
                part[*field]
                    .as_str()
                    .is_some_and(|text| lcsc_packages::contains_whole_value(text, token))
            })
    })
}

/// The parts a catalog query returns that have the value words, up to
/// `limit`. A row that cannot be read is an error, not a missing result (#63).
pub fn collect_catalog_parts(
    statement: &mut rusqlite::Statement,
    params: &[String],
    value_tokens: &[&String],
    limit: usize,
) -> rusqlite::Result<Vec<serde_json::Value>> {
    statement
        .query_map(rusqlite::params_from_iter(params.iter()), row_to_part_json)?
        .filter(|part| {
            part.as_ref()
                .map_or(true, |part| part_has_values(part, value_tokens))
        })
        .take(limit)
        .collect()
}

/// The catalog's `user_version`: 0 for a hand-made catalog, 1 for one built
/// before #63, [`JLCPCB_CATALOG_SCHEMA_VERSION`] for a current one.
pub fn catalog_schema_version(conn: &rusqlite::Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
}

/// The note the catalog tools add for a catalog that stored unknown prices
/// and stock as 0. Its zeros are reported as they are, not as unknown.
pub fn old_catalog_note(schema_version: i64) -> Option<&'static str> {
    (schema_version < JLCPCB_CATALOG_SCHEMA_VERSION).then_some(
        "This JLCPCB catalog was built before unknown prices and stock were kept, so a price or \
         stock of 0 in it may mean unknown. Run download_jlcpcb_database with force: true to rebuild it.",
    )
}

/// JLCPCB library types in order of preference. Basic parts carry no setup
/// fee, Preferred parts none for economic assembly, and every unique Extended
/// part adds one.
pub const LIBRARY_TYPE_ORDER: [&str; 3] = ["Basic", "Preferred", "Extended"];

pub const SUGGEST_DEFAULT_MIN_STOCK_COUNT: u64 = 100;

/// A part that matched both the value and the package, with the columns the
/// stock floor, price limit and ranking read.
#[derive(Debug, Clone)]
pub struct AlternativeCandidate {
    pub part: serde_json::Value,
    pub lcsc_id: String,
    pub library_type: String,
    /// 0 when the price is unknown.
    pub price: f64,
    /// `None` when the catalog does not know the stock (#63).
    pub stock_count: Option<i64>,
}

impl AlternativeCandidate {
    /// A catalog from before #63 stored a price the feed did not give as 0,
    /// and no part is free, so 0 or less means the price is unknown, as NULL
    /// does in a current catalog.
    pub fn price_known(&self) -> bool {
        self.price > 0.0
    }

    pub fn library_rank(&self) -> usize {
        LIBRARY_TYPE_ORDER
            .iter()
            .position(|kind| *kind == self.library_type)
            .unwrap_or(LIBRARY_TYPE_ORDER.len())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AlternativePolicy {
    pub min_stock_count: u64,
    pub prefer_basic: bool,
    pub max_price: Option<f64>,
    pub limit: usize,
}

impl AlternativePolicy {
    pub fn criteria(&self) -> Vec<&'static str> {
        jlcpcb_ranking_criteria(self.prefer_basic)
    }
}

/// The ranking `suggest_jlcpcb_alternatives` and `search_jlcpcb_parts` share,
/// most significant first, as the responses state it.
pub fn jlcpcb_ranking_criteria(by_library_type: bool) -> Vec<&'static str> {
    let mut criteria = Vec::new();
    if by_library_type {
        criteria.push("library_type: Basic, Preferred, Extended");
    }
    criteria.extend([
        "known price before unknown price",
        "price ascending",
        "stock descending",
        "LCSC number",
    ]);
    criteria
}

/// `search_jlcpcb_parts`' ranking: in-stock parts first, then
/// [`jlcpcb_ranking_criteria`]. `suggest_jlcpcb_alternatives` needs no stock
/// tier, because it drops parts below its stock floor; a search with
/// `in_stock: false` keeps them, and they rank last.
pub fn search_ranking_criteria() -> Vec<&'static str> {
    std::iter::once("in stock before out of stock")
        .chain(jlcpcb_ranking_criteria(true))
        .collect()
}

/// The search's `in_stock` filter. Most parts are in stock, so
/// `components_stock_idx` would make it slower than a scan, and the catalog
/// has no `ANALYZE` statistics to tell SQLite so. The unary `+` keeps SQLite
/// from using the index here; the `Stock IS NULL` count still uses it.
pub const JLCPCB_IN_STOCK_FILTER: &str = " AND +Stock > 0";

/// [`search_ranking_criteria`] as an `ORDER BY`. A current catalog stores an
/// unknown price as NULL and one from before #63 as 0. Both rank as unknown
/// and sort as 0, as [`AlternativeCandidate`] reads them.
pub fn jlcpcb_ranking_order_by() -> String {
    let tiers: String = LIBRARY_TYPE_ORDER
        .iter()
        .enumerate()
        .map(|(rank, kind)| format!(" WHEN '{kind}' THEN {rank}"))
        .collect();
    format!(
        " ORDER BY Stock > 0 DESC, CASE Library_Type{tiers} ELSE {} END, COALESCE(Price, 0) > 0 DESC, COALESCE(Price, 0), Stock DESC, LCSC",
        LIBRARY_TYPE_ORDER.len()
    )
}

/// What filtering removed and what was returned, so an empty or short result
/// says why.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AlternativeCounts {
    pub matched: usize,
    pub unknown_stock: usize,
    pub below_min_stock: usize,
    pub unknown_price: usize,
    pub above_max_price: usize,
    pub returned: usize,
}

/// Apply the stock floor and price limit, then rank. Ranking by price alone
/// put Extended parts with a dozen units in stock, and parts whose price was
/// unknown, ahead of the Basic part with millions (#785).
pub fn rank_alternatives(
    candidates: Vec<AlternativeCandidate>,
    policy: &AlternativePolicy,
) -> (Vec<AlternativeCandidate>, AlternativeCounts) {
    let mut counts = AlternativeCounts {
        matched: candidates.len(),
        ..AlternativeCounts::default()
    };
    let min_stock_count = i64::try_from(policy.min_stock_count).unwrap_or(i64::MAX);
    let mut kept: Vec<AlternativeCandidate> = Vec::new();
    for candidate in candidates {
        // A stock the catalog does not know cannot meet the floor, but it is
        // not below it either (#63).
        let Some(stock_count) = candidate.stock_count else {
            counts.unknown_stock += 1;
            continue;
        };
        if stock_count < min_stock_count {
            counts.below_min_stock += 1;
        } else if let Some(max_price) = policy.max_price {
            if !candidate.price_known() {
                counts.unknown_price += 1;
            } else if candidate.price > max_price {
                counts.above_max_price += 1;
            } else {
                kept.push(candidate);
            }
        } else {
            kept.push(candidate);
        }
    }

    let tier = |candidate: &AlternativeCandidate| {
        if policy.prefer_basic {
            candidate.library_rank()
        } else {
            0
        }
    };
    kept.sort_by(|a, b| {
        tier(a)
            .cmp(&tier(b))
            .then(b.price_known().cmp(&a.price_known()))
            .then(a.price.total_cmp(&b.price))
            .then(b.stock_count.cmp(&a.stock_count))
            .then(a.lcsc_id.cmp(&b.lcsc_id))
    });
    kept.truncate(policy.limit);
    counts.returned = kept.len();
    (kept, counts)
}

/// Read every part in one of `packages` whose description or part number
/// contains `value` as a whole value. SQL narrows by substring; the
/// whole-value test, which SQLite's LIKE cannot express, runs here.
pub fn query_alternative_candidates(
    db_path: &Path,
    value: &str,
    packages: &[String],
) -> anyhow::Result<(Vec<AlternativeCandidate>, i64)> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let schema_version = catalog_schema_version(&conn)?;
    let placeholders = (1..=packages.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let like = packages.len() + 1;
    let sql = format!(
        "SELECT LCSC, MFR_Part, Package, Manufacturer, Library_Type, Description, Datasheet, Price, Stock \
         FROM components WHERE Package COLLATE NOCASE IN ({placeholders}) \
         AND (Description LIKE ?{like} ESCAPE '\\' OR MFR_Part LIKE ?{like} ESCAPE '\\')"
    );
    let mut params: Vec<String> = packages.to_vec();
    params.push(format!("%{}%", escape_like(value)));

    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            let mpn: String = catalog_text(row, 1)?.unwrap_or_default();
            let description: String = catalog_text(row, 5)?.unwrap_or_default();
            Ok((
                mpn,
                description,
                AlternativeCandidate {
                    part: row_to_part_json(row)?,
                    lcsc_id: catalog_text(row, 0)?.unwrap_or_default(),
                    library_type: catalog_text(row, 4)?.unwrap_or_default(),
                    price: catalog_price(row, 7)?.unwrap_or(0.0),
                    stock_count: catalog_stock(row, 8)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let candidates = rows
        .into_iter()
        .filter(|(mpn, description, _)| {
            lcsc_packages::contains_whole_value(description, value)
                || lcsc_packages::contains_whole_value(mpn, value)
        })
        .map(|(_, _, candidate)| candidate)
        .collect();
    Ok((candidates, schema_version))
}

#[derive(Debug, Default)]
pub struct CatalogRead {
    /// Non-empty datasheets by LCSC ID.
    pub urls: HashMap<String, String>,
    /// IDs whose `Datasheet` can't be read as text: a blob, a number, or text
    /// that isn't valid UTF-8. A catalog from `download_jlcpcb_database` has
    /// none, but a hand-made or older one can; these IDs are looked up through
    /// the LCSC API rather than failing the whole catalog. A NULL `Datasheet` is no datasheet, like an empty one.
    pub unreadable_ids: Vec<String>,
}

pub fn query_catalog_datasheets(
    db_path: &Path,
    lcsc_ids: &[String],
) -> anyhow::Result<CatalogRead> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare("SELECT Datasheet FROM components WHERE LCSC = ?1 LIMIT 1")?;
    let mut read = CatalogRead::default();
    for id in lcsc_ids {
        let mut rows = stmt.query_map(rusqlite::params![id], |row| {
            Ok(match row.get_ref(0)? {
                rusqlite::types::ValueRef::Null => Some(String::new()),
                rusqlite::types::ValueRef::Text(text) => {
                    std::str::from_utf8(text).ok().map(str::to_owned)
                }
                _ => None,
            })
        })?;
        match rows.next().transpose()? {
            Some(Some(url)) => {
                let trimmed = url.trim();
                if !trimmed.is_empty() && trimmed != "~" {
                    read.urls.insert(id.clone(), trimmed.to_owned());
                }
            }
            Some(None) => read.unreadable_ids.push(id.clone()),
            None => {}
        }
    }
    Ok(read)
}

/// The parts found, how many parts with unknown stock `in_stock` left out
/// (counted only where the catalog can say so), and the catalog's version.
pub type SearchOutcome = (Vec<serde_json::Value>, Option<usize>, i64);

/// `search_jlcpcb_parts`' query: every word in `tokens` must match one of the
/// searchable columns; with no match, a punctuation-normalised retry of
/// `query`.
pub fn search_parts(
    db_path: &Path,
    query: &str,
    tokens: &[String],
    category: Option<&str>,
    basic_only: bool,
    in_stock: bool,
    limit: usize,
) -> anyhow::Result<SearchOutcome> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let schema_version = catalog_schema_version(&conn)?;
    // A catalog from before #63 stored unknown stock as 0, so it has none
    // to count.
    let count_unknown_stock = in_stock && schema_version >= JLCPCB_CATALOG_SCHEMA_VERSION;

    // The JLCPCB db schema has columns: LCSC, MFR_Part, Package, Solder_Joint,
    // Manufacturer, Library_Type, Description, Datasheet, Price, Stock
    //
    // Every whitespace-separated word must match somewhere in one of
    // the searchable columns, in any order (#432). `%`, `_` and `\` in a
    // word are matched literally, and every value is a bound parameter.
    let mut sql = String::from(
        "SELECT LCSC, MFR_Part, Package, Manufacturer, Library_Type, Description, Datasheet, Price, Stock \
         FROM components WHERE 1=1",
    );
    let mut params: Vec<String> = Vec::new();
    for token in tokens {
        params.push(format!("%{}%", escape_like(token)));
        let n = params.len();
        sql.push_str(&format!(
            " AND (Description LIKE ?{n} ESCAPE '\\' OR MFR_Part LIKE ?{n} ESCAPE '\\' \
             OR LCSC LIKE ?{n} ESCAPE '\\' OR Package LIKE ?{n} ESCAPE '\\' \
             OR Manufacturer LIKE ?{n} ESCAPE '\\')"
        ));
    }
    if basic_only {
        sql.push_str(" AND Library_Type = 'Basic'");
    }
    if let Some(cat) = category {
        params.push(format!("%{}%", escape_like(cat)));
        sql.push_str(&format!(" AND Category LIKE ?{} ESCAPE '\\'", params.len()));
    }
    // `in_stock` keeps parts whose stock is known and above 0; those with
    // unknown stock are counted instead of silently dropped (#63).
    let unknown_stock_sql = format!("{sql} AND Stock IS NULL");
    if in_stock {
        sql.push_str(JLCPCB_IN_STOCK_FILTER);
    }
    // Ranked in-stock first, then as suggest_jlcpcb_alternatives ranks
    // (#90), ending on the LCSC number so a page is the same on every run
    // (#432). The LIKE
    // above cannot see value boundaries, so value words are checked
    // here, and the limit is applied after that check.
    sql.push_str(&jlcpcb_ranking_order_by());

    let value_tokens: Vec<&String> = tokens
        .iter()
        .filter(|token| is_jlcpcb_value_token(token))
        .collect();
    let unknown_stock = |sql: &str, params: &[String], value_tokens: &[&String]| {
        count_unknown_stock
            .then(|| {
                let mut statement = conn.prepare(sql)?;
                collect_catalog_parts(&mut statement, params, value_tokens, usize::MAX)
                    .map(|parts| parts.len())
            })
            .transpose()
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = collect_catalog_parts(&mut stmt, &params, &value_tokens, limit)?;
    let main_unknown_stock = unknown_stock(&unknown_stock_sql, &params, &value_tokens)?;

    if !rows.is_empty() {
        return Ok((rows, main_unknown_stock, schema_version));
    }

    // Fallback: If exact token search yielded 0 results, retry with punctuation-normalized
    // MPN and token matching. This resolves part numbers where hyphens or underscores
    // were omitted, altered, or where a URL slug combines manufacturer and part number
    // (e.g. "XUNPU-FPC_05FB40PH20" or "STM32F103C8T6").
    let fallback_tokens: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '/')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();

    if fallback_tokens.is_empty() {
        return Ok((Vec::new(), main_unknown_stock, schema_version));
    }

    let mut fallback_sql = String::from(
        "SELECT LCSC, MFR_Part, Package, Manufacturer, Library_Type, Description, Datasheet, Price, Stock \
         FROM components WHERE 1=1",
    );
    let mut fallback_params: Vec<String> = Vec::new();
    for token in &fallback_tokens {
        fallback_params.push(format!("%{}%", escape_like(token)));
        let n1 = fallback_params.len();

        let clean: String = token
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if clean.len() >= 2 {
            fallback_params.push(format!("%{}%", escape_like(&clean)));
            let n2 = fallback_params.len();
            fallback_sql.push_str(&format!(
                " AND (Description LIKE ?{n1} ESCAPE '\\' OR MFR_Part LIKE ?{n1} ESCAPE '\\' \
                 OR LCSC LIKE ?{n1} ESCAPE '\\' OR Package LIKE ?{n1} ESCAPE '\\' \
                 OR Manufacturer LIKE ?{n1} ESCAPE '\\' \
                 OR REPLACE(REPLACE(REPLACE(REPLACE(MFR_Part, '-', ''), '_', ''), '/', ''), ' ', '') LIKE ?{n2} ESCAPE '\\' \
                 OR REPLACE(REPLACE(REPLACE(REPLACE(COALESCE(Manufacturer, '') || MFR_Part, '-', ''), '_', ''), '/', ''), ' ', '') LIKE ?{n2} ESCAPE '\\')"
            ));
        } else {
            fallback_sql.push_str(&format!(
                " AND (Description LIKE ?{n1} ESCAPE '\\' OR MFR_Part LIKE ?{n1} ESCAPE '\\' \
                 OR LCSC LIKE ?{n1} ESCAPE '\\' OR Package LIKE ?{n1} ESCAPE '\\' \
                 OR Manufacturer LIKE ?{n1} ESCAPE '\\')"
            ));
        }
    }
    if basic_only {
        fallback_sql.push_str(" AND Library_Type = 'Basic'");
    }
    if let Some(cat) = category {
        fallback_params.push(format!("%{}%", escape_like(cat)));
        fallback_sql.push_str(&format!(
            " AND Category LIKE ?{} ESCAPE '\\'",
            fallback_params.len()
        ));
    }
    let fallback_unknown_stock_sql = format!("{fallback_sql} AND Stock IS NULL");
    if in_stock {
        fallback_sql.push_str(JLCPCB_IN_STOCK_FILTER);
    }
    fallback_sql.push_str(&jlcpcb_ranking_order_by());

    let fallback_value_tokens: Vec<&String> = fallback_tokens
        .iter()
        .filter(|token| is_jlcpcb_value_token(token))
        .collect();
    let mut fallback_stmt = conn.prepare(&fallback_sql)?;
    let fallback_rows = collect_catalog_parts(
        &mut fallback_stmt,
        &fallback_params,
        &fallback_value_tokens,
        limit,
    )?;
    // Count the unknown-stock parts of the query whose results are
    // returned: the fallback's when it found some, else the main query's.
    let fallback_unknown_stock = if fallback_rows.is_empty() {
        main_unknown_stock
    } else {
        unknown_stock(
            &fallback_unknown_stock_sql,
            &fallback_params,
            &fallback_value_tokens,
        )?
    };

    Ok((fallback_rows, fallback_unknown_stock, schema_version))
}

/// Every category with its part count and in-stock count, by name.
pub fn list_categories(db_path: &Path) -> anyhow::Result<Vec<(String, i64, i64)>> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT Category, COUNT(*), SUM(Stock > 0) FROM components \
         WHERE COALESCE(Category, '') <> '' GROUP BY Category ORDER BY Category",
    )?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The part with this LCSC number as the catalog tools report it, with a
/// note for a catalog from before #63, or `None` when the catalog lacks it.
pub fn get_part(db_path: &Path, lcsc_id: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let schema_version = catalog_schema_version(&conn)?;
    let mut stmt = conn.prepare(
    "SELECT LCSC, MFR_Part, Package, Manufacturer, Library_Type, Description, Datasheet, Price, Stock \
     FROM components WHERE LCSC = ?1 LIMIT 1"
)?;
    let mut rows = stmt.query_map(rusqlite::params![lcsc_id], row_to_part_json)?;
    // A row that cannot be read is an error, not "not found" (#63).
    let part = rows.next().transpose().map_err(|error| {
        anyhow::anyhow!("cannot read part {lcsc_id} from the JLCPCB catalog: {error}")
    })?;
    Ok(part.map(|mut part| {
        if let Some(note) = old_catalog_note(schema_version) {
            part["catalog_note"] = json!(note);
        }
        part
    }))
}

/// Parts, categories, schema version, and how many prices and stock counts
/// are unknown, where the catalog can say.
pub type CatalogStats = (i64, i64, i64, Option<(i64, i64)>);

/// `get_jlcpcb_database_stats`' counts.
pub fn catalog_stats(db_path: &Path) -> anyhow::Result<CatalogStats> {
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM components", [], |r| r.get(0))?;
    let category_count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT Category) FROM components WHERE COALESCE(Category, '') <> ''",
        [],
        |r| r.get(0),
    )?;
    let schema_version = catalog_schema_version(&conn)?;
    let unknown = if schema_version >= JLCPCB_CATALOG_SCHEMA_VERSION {
        Some(conn.query_row(
            "SELECT SUM(Price IS NULL), SUM(Stock IS NULL) FROM components",
            [],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            },
        )?)
    } else {
        None
    };
    Ok((count, category_count, schema_version, unknown))
}

#[cfg(test)]
mod jlcpcb_database_tests {
    use super::*;
    use std::io::Write;

    fn seed_upstream_database(path: &Path) {
        let conn = rusqlite::Connection::open(path).expect("open upstream database");
        conn.execute_batch(
            "CREATE VIRTUAL TABLE parts USING fts5 (
                 \"LCSC Part\",
                 \"First Category\",
                 \"Second Category\",
                 \"MFR.Part\",
                 \"Package\",
                 \"Manufacturer\",
                 \"Library Type\",
                 \"Description\",
                 \"Datasheet\",
                 \"Price\",
                 \"Stock\"
             );
             INSERT INTO parts VALUES (
                 'C14663', 'Resistors', 'Chip Resistor - Surface Mount',
                 'RC0402FR-0710KL', '0402', 'YAGEO', 'Basic',
                 '10k resistor 0402', 'https://example.com/datasheet.pdf',
                 '1-9:0.012,10-99:0.008', '5000'
             );",
        )
        .expect("seed upstream database");
    }

    /// A feed on this computer with the archive in two parts.
    fn serve_feed(archive: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut head = String::new();
                let mut reader = std::io::BufReader::new(&socket);
                while !head.ends_with("\r\n\r\n") {
                    if std::io::BufRead::read_line(&mut reader, &mut head).unwrap() == 0 {
                        break;
                    }
                }
                let (first, second) = archive.split_at(archive.len() / 2);
                let body = match head.split(' ').nth(1).unwrap() {
                    path if path.ends_with(".001") => first,
                    path if path.ends_with(".002") => second,
                    path => {
                        assert_eq!(path, format!("/{JLCPCB_FEED_SENTINEL}"));
                        b"2"
                    }
                };
                let length = body.len();
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(body);
            }
        });
        feed
    }

    #[tokio::test]
    async fn installs_a_complete_catalog_and_otherwise_keeps_the_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let upstream = dir.path().join("upstream.db");
        seed_upstream_database(&upstream);
        let mut archive = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        archive
            .start_file("parts.db", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(&std::fs::read(&upstream).unwrap())
            .unwrap();
        let archive = archive.finish().unwrap().into_inner();
        let target = dir.path().join("new folder").join("jlcpcb.db");
        let only_the_catalog = || {
            let names: Vec<_> = std::fs::read_dir(target.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(names, ["jlcpcb.db"]);
        };

        let create_only = || {
            std::sync::Arc::new(CatalogInstall {
                keep_existing: true,
                ..Default::default()
            })
        };
        let install = create_only();
        let feed = serve_feed(archive.clone());
        let installed = install_jlcpcb_catalog_from_feed(&feed, &target, install.clone())
            .await
            .unwrap();
        assert_eq!((installed.chunk_count, installed.part_count), (2, 1));
        assert_eq!(installed.downloaded_bytes, archive.len() as u64);
        let followed = install.downloaded_bytes.load(Ordering::Relaxed);
        assert_eq!(followed, archive.len() as u64);
        only_the_catalog();

        let complete = std::fs::read(&target).unwrap();
        install.canceled.store(true, Ordering::Relaxed);
        for (feed, install) in [
            (feed, install),
            (serve_feed(b"not an archive".to_vec()), Default::default()),
        ] {
            assert!(
                install_jlcpcb_catalog_from_feed(&feed, &target, install)
                    .await
                    .is_err()
            );
            assert_eq!(std::fs::read(&target).unwrap(), complete);
            only_the_catalog();
        }

        // Another file at the target stays, unless it is to be replaced.
        std::fs::write(&target, "mine").unwrap();
        let feed = serve_feed(archive.clone());
        let kept = install_jlcpcb_catalog_from_feed(&feed, &target, create_only()).await;
        assert!(matches!(
            kept,
            Err(CatalogInstallError::TargetAlreadyExists { .. })
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"mine");
        only_the_catalog();
        let feed = serve_feed(archive);
        install_jlcpcb_catalog_from_feed(&feed, &target, Default::default())
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), complete);
        only_the_catalog();
    }

    #[tokio::test]
    async fn a_cancel_ends_every_step_at_once() {
        let dir = tempfile::tempdir().unwrap();
        // This feed takes the connection and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = format!("http://{}", silent.local_addr().unwrap());
        let install = std::sync::Arc::new(CatalogInstall::default());
        let target = dir.path().join("catalog").join("jlcpcb.db");
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(
                install_jlcpcb_catalog_from_feed(&feed, &target, install.clone()),
                async {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    install.canceled.store(true, Ordering::Relaxed);
                }
            )
        })
        .await
        .expect("a cancel does not wait for the feed");
        assert!(matches!(result, Err(CatalogInstallError::Canceled)));
        let left = std::fs::read_dir(target.parent().unwrap()).unwrap().count();
        assert_eq!(left, 0);

        let upstream = dir.path().join("upstream.db");
        seed_upstream_database(&upstream);
        rusqlite::Connection::open(&upstream)
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
                 INSERT INTO parts (\"LCSC Part\") SELECT 'C9' || i FROM n;",
            )
            .unwrap();
        let output = dir.path().join("output.db");
        let error = build_copperpour_jlcpcb_database(&upstream, &output, &install).unwrap_err();
        assert!(
            matches!(error, CatalogInstallError::Canceled),
            "expected Canceled, got: {error:?}"
        );
        let mut read = Vec::new();
        let error = io::Read::read_to_end(&mut WhileInstalling(&b"x"[..], &install), &mut read);
        assert!(error.is_err() && read.is_empty());
    }

    #[test]
    fn parses_bounded_chunk_count() {
        assert_eq!(parse_jlcpcb_chunk_count("3\n").unwrap(), 3);
        assert!(parse_jlcpcb_chunk_count("0").is_err());
        assert!(parse_jlcpcb_chunk_count("65").is_err());
        assert!(parse_jlcpcb_chunk_count("not-a-number").is_err());
    }

    #[test]
    fn extracts_single_database_from_feed_archive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive_path = dir.path().join("parts.db.zip");
        let output_path = dir.path().join("upstream.db");
        let archive_file = std::fs::File::create(&archive_path).unwrap();
        let mut archive = zip::ZipWriter::new(archive_file);
        archive
            .start_file(
                "current-parts-fts5.db",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        archive.write_all(b"SQLite database bytes").unwrap();
        archive.finish().unwrap();

        extract_jlcpcb_database(&archive_path, &output_path, &Default::default()).unwrap();

        assert_eq!(
            std::fs::read(output_path).unwrap(),
            b"SQLite database bytes"
        );
    }

    #[test]
    fn builds_stable_components_database_from_current_feed_schema() {
        let dir = tempfile::tempdir().expect("tempdir");
        let upstream_path = dir.path().join("upstream.db");
        let output_path = dir.path().join("copperpour.db");
        seed_upstream_database(&upstream_path);

        let part_count =
            build_copperpour_jlcpcb_database(&upstream_path, &output_path, &Default::default())
                .unwrap();
        assert_eq!(part_count, 1);

        let conn = rusqlite::Connection::open(output_path).expect("open generated database");
        let row: (String, f64, i64, String) = conn
            .query_row(
                "SELECT LCSC, Price, Stock, Category FROM components",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(row.0, "C14663");
        assert!((row.1 - 0.012).abs() < f64::EPSILON);
        assert_eq!(row.2, 5000);
        assert_eq!(row.3, "Resistors / Chip Resistor - Surface Mount");
    }

    #[test]
    fn rejects_an_upstream_schema_missing_required_columns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let upstream_path = dir.path().join("upstream.db");
        let output_path = dir.path().join("copperpour.db");
        let conn = rusqlite::Connection::open(&upstream_path).expect("open upstream database");
        conn.execute("CREATE TABLE parts (\"LCSC Part\" TEXT)", [])
            .unwrap();
        drop(conn);

        let error =
            build_copperpour_jlcpcb_database(&upstream_path, &output_path, &Default::default())
                .unwrap_err();
        assert!(
            matches!(error, CatalogInstallError::InvalidFeedData { .. }),
            "expected InvalidFeedData, got: {error:?}"
        );
        assert!(error.to_string().contains("missing required columns"));
    }

    #[test]
    fn replaces_existing_database_and_removes_temporary_backup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let destination = dir.path().join("jlcpcb.db");
        let staged = dir.path().join("new.db");
        let backup = dir.path().join("previous.db");
        std::fs::write(&destination, b"old").unwrap();
        std::fs::write(&staged, b"new").unwrap();

        replace_jlcpcb_database(&staged, &destination, &backup).unwrap();

        assert_eq!(std::fs::read(destination).unwrap(), b"new");
        assert!(!backup.exists());
    }

    fn serve_responses(
        handler: impl Fn(&str) -> (u16, &'static str, Vec<u8>) + Send + 'static,
    ) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut head = String::new();
                let mut reader = std::io::BufReader::new(&socket);
                while !head.ends_with("\r\n\r\n") {
                    if std::io::BufRead::read_line(&mut reader, &mut head).unwrap() == 0 {
                        break;
                    }
                }
                let path = head.split(' ').nth(1).unwrap_or("");
                let (code, reason, body) = handler(path);
                let length = body.len();
                let _ = write!(
                    socket,
                    "HTTP/1.1 {code} {reason}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(&body);
            }
        });
        feed
    }

    /// A feed that refuses connections. The port stays bound while the socket lives,
    /// so that no other test can take it and answer.
    fn refusing_feed() -> (tokio::net::TcpSocket, String) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let feed = format!("http://{}", socket.local_addr().unwrap());
        (socket, feed)
    }

    fn zip_single_entry(name: &str, bytes: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(bytes).unwrap();
        archive.finish().unwrap().into_inner()
    }

    #[tokio::test]
    async fn bare_relative_filename_installs_in_current_directory() {
        const CHILD: &str = "COPPERPOUR_TEST_BARE_CATALOG_PATH_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "sourcing::catalog::jlcpcb_database_tests::bare_relative_filename_installs_in_current_directory",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let upstream = dir.path().join("upstream.db");
        seed_upstream_database(&upstream);
        let archive = zip_single_entry("parts.db", &std::fs::read(&upstream).unwrap());
        let feed = serve_feed(archive);

        std::env::set_current_dir(dir.path()).unwrap();
        let installed =
            install_jlcpcb_catalog_from_feed(&feed, Path::new("jlcpcb.db"), Default::default())
                .await
                .expect("bare relative filename must install into cwd");
        assert_eq!(installed.part_count, 1);
        assert!(dir.path().join("jlcpcb.db").is_file());
    }

    #[tokio::test]
    async fn install_error_variants_pin_every_failure_stage() {
        let dir = tempfile::tempdir().unwrap();

        // PrepareDirectory when a regular file occupies the parent path.
        let blocking_file = dir.path().join("not_a_dir");
        std::fs::write(&blocking_file, b"block").unwrap();
        let feed = serve_responses(|_| (404, "Not Found", Vec::new()));
        let err = install_jlcpcb_catalog_from_feed(
            &feed,
            &blocking_file.join("jlcpcb.db"),
            Default::default(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::PrepareDirectory { .. }),
            "{err:?}"
        );

        let target = dir.path().join("jlcpcb.db");

        // FeedHttpStatus on manifest 404.
        let manifest_404 = serve_responses(|_| (404, "Not Found", Vec::new()));
        let err = install_jlcpcb_catalog_from_feed(&manifest_404, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::FeedHttpStatus { status, .. } if status == reqwest::StatusCode::NOT_FOUND),
            "{err:?}"
        );

        // FeedHttpStatus on chunk 404.
        let chunk_404 = serve_responses(|path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (404, "Not Found", Vec::new())
            }
        });
        let err = install_jlcpcb_catalog_from_feed(&chunk_404, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::FeedHttpStatus { status, .. } if status == reqwest::StatusCode::NOT_FOUND),
            "{err:?}"
        );

        // FeedRequest on an unreachable localhost port.
        let (_socket, dead_feed) = refusing_feed();
        let err = install_jlcpcb_catalog_from_feed(&dead_feed, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::FeedRequest { .. }),
            "{err:?}"
        );

        // InvalidFeedData for bad manifest, corrupt zip, multi-entry zip, non-SQLite, and empty parts.
        let bad_manifest = serve_responses(|_| (200, "OK", b"nope".to_vec()));
        let err = install_jlcpcb_catalog_from_feed(&bad_manifest, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidFeedData { .. }),
            "{err:?}"
        );

        let corrupt_zip = serve_responses(|path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (200, "OK", b"not-a-zip".to_vec())
            }
        });
        let err = install_jlcpcb_catalog_from_feed(&corrupt_zip, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidFeedData { .. }),
            "{err:?}"
        );

        let mut multi_zip_buf = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        multi_zip_buf
            .start_file("a.db", zip::write::SimpleFileOptions::default())
            .unwrap();
        multi_zip_buf.write_all(b"a").unwrap();
        multi_zip_buf
            .start_file("b.db", zip::write::SimpleFileOptions::default())
            .unwrap();
        multi_zip_buf.write_all(b"b").unwrap();
        let multi_zip = multi_zip_buf.finish().unwrap().into_inner();
        let multi_feed = serve_responses(move |path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (200, "OK", multi_zip.clone())
            }
        });
        let err = install_jlcpcb_catalog_from_feed(&multi_feed, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidFeedData { .. }),
            "{err:?}"
        );

        // This archive opens, and fails when its entry is decompressed.
        let mut corrupt_entry = zip_single_entry("parts.db", &[b'a'; 4096]);
        let data = zip::ZipArchive::new(io::Cursor::new(&corrupt_entry))
            .unwrap()
            .by_index(0)
            .unwrap()
            .data_start()
            .unwrap() as usize;
        corrupt_entry[data] = 0xff;
        let corrupt_entry_feed = serve_responses(move |path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (200, "OK", corrupt_entry.clone())
            }
        });
        let err =
            install_jlcpcb_catalog_from_feed(&corrupt_entry_feed, &target, Default::default())
                .await
                .unwrap_err();
        assert!(
            matches!(&err, CatalogInstallError::InvalidFeedData { reason }
                if reason.contains("decompress")),
            "{err:?}"
        );

        let non_sqlite_zip = zip_single_entry("parts.db", b"definitely not sqlite");
        let non_sqlite_feed = serve_responses(move |path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (200, "OK", non_sqlite_zip.clone())
            }
        });
        let err = install_jlcpcb_catalog_from_feed(&non_sqlite_feed, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidFeedData { .. }),
            "{err:?}"
        );

        let empty_upstream = dir.path().join("empty.db");
        rusqlite::Connection::open(&empty_upstream)
            .unwrap()
            .execute_batch(
                "CREATE VIRTUAL TABLE parts USING fts5 (
                     \"LCSC Part\", \"First Category\", \"Second Category\", \"MFR.Part\",
                     \"Package\", \"Manufacturer\", \"Library Type\", \"Description\",
                     \"Datasheet\", \"Price\", \"Stock\"
                 );",
            )
            .unwrap();
        let empty_zip = zip_single_entry("parts.db", &std::fs::read(&empty_upstream).unwrap());
        let empty_feed = serve_responses(move |path| {
            if path.ends_with(JLCPCB_FEED_SENTINEL) {
                (200, "OK", b"1".to_vec())
            } else {
                (200, "OK", empty_zip.clone())
            }
        });
        let err = install_jlcpcb_catalog_from_feed(&empty_feed, &target, Default::default())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidFeedData { .. }),
            "{err:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_full_disk_on_the_last_archive_write_is_reported() {
        // `/dev/full` refuses every write with "no space left on device".
        let mut archive = tokio::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .await
            .unwrap();
        archive.write_all(b"last chunk").await.unwrap();
        let err = finish_staged_archive(archive).await.unwrap_err();
        assert!(
            matches!(&err, CatalogInstallError::StagingIo { source, .. }
                if source.kind() == io::ErrorKind::StorageFull),
            "{err:?}"
        );
    }

    #[test]
    fn an_uncertain_replacement_keeps_only_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let uncertain = || {
            Err(CatalogInstallError::ReplaceUncertain {
                destination: dir.path().join("jlcpcb.db"),
                reason: "rollback failed".to_owned(),
            })
        };
        let staging = |files: &[&str]| {
            let work_dir = tempfile::tempdir_in(dir.path()).unwrap();
            for name in files {
                std::fs::write(work_dir.path().join(name), name).unwrap();
            }
            let folder = work_dir.path().to_path_buf();
            (work_dir, folder.join("previous.db"), folder)
        };
        let staged = [JLCPCB_FEED_ARCHIVE, "upstream.db", "copperpour.db"];

        let (work_dir, backup, folder) = staging(&[&staged[..], &["previous.db"]].concat());
        let message = keep_backup_if_uncertain(uncertain(), work_dir, &backup)
            .unwrap_err()
            .to_string();
        assert!(message.contains("rollback failed"), "{message}");
        assert!(
            message.contains(&format!("'{}'", backup.display())),
            "{message}"
        );
        assert!(
            message.contains(&format!("'{}'", folder.display())),
            "{message}"
        );
        let left: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["previous.db"]);
        assert_eq!(std::fs::read(&backup).unwrap(), b"previous.db");

        // Without a backup there is nothing to keep, and the message says nothing of one.
        let (work_dir, backup, folder) = staging(&staged);
        let err = keep_backup_if_uncertain(uncertain(), work_dir, &backup).unwrap_err();
        assert!(!err.to_string().contains("preserved"), "{err}");
        assert!(!folder.exists());
    }

    #[test]
    fn a_damaged_build_is_not_blamed_on_the_feed() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE components (Stock INTEGER CHECK (Stock >= 0));")
            .unwrap();
        check_built_database(&conn, &CatalogInstall::default()).unwrap();
        conn.execute_batch(
            "PRAGMA ignore_check_constraints = ON;
             INSERT INTO components VALUES (-1);
             PRAGMA ignore_check_constraints = OFF;",
        )
        .unwrap();
        let err = check_built_database(&conn, &CatalogInstall::default()).unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::InvalidBuild { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn replace_and_verify_classify_failed_vs_uncertain_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("jlcpcb.db");
        let staged = dir.path().join("staged.db");
        let backup = dir.path().join("previous.db");
        std::fs::write(&destination, b"old").unwrap();
        std::fs::write(&staged, b"new-bytes").unwrap();

        // Fail moving destination to backup -> ReplaceFailed.
        let err = replace_jlcpcb_database_with(
            &staged,
            &destination,
            &backup,
            |_, _| Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked")),
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::ReplaceFailed { .. }),
            "{err:?}"
        );

        // Fail installing staged, rollback succeeds -> ReplaceFailed.
        let mut calls = 0;
        let err = replace_jlcpcb_database_with(
            &staged,
            &destination,
            &backup,
            |_, _| {
                calls += 1;
                if calls == 2 {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
                } else {
                    Ok(())
                }
            },
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::ReplaceFailed { .. }),
            "{err:?}"
        );
        assert_eq!(calls, 3);

        // Fail installing staged AND rollback -> ReplaceUncertain.
        let mut calls = 0;
        let err = replace_jlcpcb_database_with(
            &staged,
            &destination,
            &backup,
            |_, _| {
                calls += 1;
                if calls == 1 {
                    Ok(())
                } else {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied"))
                }
            },
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::ReplaceUncertain { .. }),
            "{err:?}"
        );

        // Install succeeds, backup cleanup fails -> ReplaceUncertain.
        let err = replace_jlcpcb_database_with(
            &staged,
            &destination,
            &backup,
            |_, _| Ok(()),
            |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "held")),
        )
        .unwrap_err();
        assert!(
            matches!(err, CatalogInstallError::ReplaceUncertain { .. }),
            "{err:?}"
        );

        // Post-install readback verification.
        assert!(verify_installed_catalog(&staged, 9).is_ok());
        assert!(matches!(
            verify_installed_catalog(&staged, 10),
            Err(CatalogInstallError::ReplaceUncertain { .. })
        ));
        assert!(matches!(
            verify_installed_catalog(&dir.path().join("missing.db"), 9),
            Err(CatalogInstallError::ReplaceUncertain { .. })
        ));
        assert!(matches!(
            verify_installed_catalog(dir.path(), 0),
            Err(CatalogInstallError::ReplaceUncertain { .. })
        ));

        // Extract read error classification.
        assert!(matches!(
            classify_extract_read_error(io::Error::other("x"), true),
            CatalogInstallError::Canceled
        ));
        assert!(matches!(
            classify_extract_read_error(io::Error::new(io::ErrorKind::InvalidData, "crc"), false),
            CatalogInstallError::InvalidFeedData { .. }
        ));
        assert!(matches!(
            classify_extract_read_error(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"), false),
            CatalogInstallError::InvalidFeedData { .. }
        ));
        assert!(matches!(
            classify_extract_read_error(io::Error::from_raw_os_error(5), false),
            CatalogInstallError::StagingIo { .. }
        ));
        #[cfg(unix)]
        {
            let invalid_input = io::Error::from_raw_os_error(22);
            assert_eq!(invalid_input.kind(), io::ErrorKind::InvalidInput);
            assert!(matches!(
                classify_extract_read_error(invalid_input, false),
                CatalogInstallError::StagingIo { .. }
            ));
        }
        assert!(matches!(
            classify_extract_read_error(io::Error::new(io::ErrorKind::StorageFull, "full"), false),
            CatalogInstallError::StagingIo { .. }
        ));
    }
}
