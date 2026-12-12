//! Extension-point trait for optional local LCSC/JLCPCB catalog lookups so
//! schematic placement crates stay free of `rusqlite`, `reqwest`, and the
//! `jlcpcb` feature.

use serde_json::Value;
use std::path::Path;

/// Why no catalog is read in a build without the `jlcpcb` feature.
pub const LCSC_NOT_IN_THIS_BUILD: &str =
    "this build of Copperpour has no JLCPCB parts catalog (built without the 'jlcpcb' feature)";

/// Part metadata returned from a local LCSC/JLCPCB catalog read.
#[derive(Debug, Clone, Default)]
pub struct LcscPartInfo {
    #[allow(dead_code)]
    pub lcsc: String,
    pub mfr_part: String,
    pub manufacturer: String,
    pub datasheet: String,
    pub description: String,
}

/// What reading the local catalog gave.
#[derive(Debug)]
pub enum CatalogLookup<T> {
    Read(T),
    /// No catalog to read: no path, or no file at it. The catalog is
    /// optional, so this is not an error.
    Missing(String),
    /// A catalog is there but can't be read.
    Unreadable(String),
}

impl<T> CatalogLookup<T> {
    /// Why the catalog wasn't read, or `None` when it was.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Read(_) => None,
            Self::Missing(reason) | Self::Unreadable(reason) => Some(reason),
        }
    }

    /// JSON report `{ read, path?, reason? }` for tools that surface catalog status.
    pub fn report_for_path(&self, path: Option<&Path>) -> Value {
        let mut report = serde_json::json!({ "read": matches!(self, Self::Read(_)) });
        if let Some(path) = path {
            report["path"] = serde_json::json!(path);
        }
        if let Some(reason) = self.reason() {
            report["reason"] = serde_json::json!(reason);
        }
        report
    }
}

/// A catalog resolved once per placement call, including batch placement.
pub trait LcscCatalogProvider: std::fmt::Debug + Send + Sync {
    fn path(&self) -> Option<&Path>;
    fn lookup_part_info(&self, lcsc_id: &str) -> CatalogLookup<Option<LcscPartInfo>>;
}

/// Fallback provider used when no catalog backend is installed or compiled in.
#[derive(Debug, Default)]
pub struct NoopLcscCatalogProvider;

impl LcscCatalogProvider for NoopLcscCatalogProvider {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn lookup_part_info(&self, _lcsc_id: &str) -> CatalogLookup<Option<LcscPartInfo>> {
        CatalogLookup::Missing(LCSC_NOT_IN_THIS_BUILD.to_owned())
    }
}
