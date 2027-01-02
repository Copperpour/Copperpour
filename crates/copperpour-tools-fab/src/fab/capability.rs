//! What a fab house can build, as data (#2103).
//!
//! A [`CapabilityProfile`] is one TOML or JSON file: the fab house, and for
//! each [`Limit`] it publishes the rows that give it. The built-in profiles
//! are the files in `capability/`, and [`read_profile`] reads a caller's own.
//! `docs/FAB_PROFILES.md` documents the format.
//!
//! A built-in file names the page its figures are from but not its address:
//! the offline build may hold no vendor host.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::invalid_arg;
use copperpour_sexp::paths::display_path;
use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

/// A minimum a fab house publishes, under its name in the file.
///
/// Read from its name, as a map key that is an enum is lost from the path an
/// error gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub enum Limit {
    TrackWidth,
    Clearance,
    DrillDiameter,
    AnnularWidth,
    /// Between any two holes.
    HoleToHole,
    /// In place of `HoleToHole` between two vias.
    ViaHoleToHole,
    HoleToEdge,
    SolderMaskBridge,
    SilkscreenLineWidth,
    SilkscreenTextHeight,
}

impl Limit {
    pub const ALL: [Self; 10] = [
        Self::TrackWidth,
        Self::Clearance,
        Self::DrillDiameter,
        Self::AnnularWidth,
        Self::HoleToHole,
        Self::ViaHoleToHole,
        Self::HoleToEdge,
        Self::SolderMaskBridge,
        Self::SilkscreenLineWidth,
        Self::SilkscreenTextHeight,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::TrackWidth => "track_width",
            Self::Clearance => "clearance",
            Self::DrillDiameter => "drill_diameter",
            Self::AnnularWidth => "annular_width",
            Self::HoleToHole => "hole_to_hole",
            Self::ViaHoleToHole => "via_hole_to_hole",
            Self::HoleToEdge => "hole_to_edge",
            Self::SolderMaskBridge => "solder_mask_bridge",
            Self::SilkscreenLineWidth => "silkscreen_line_width",
            Self::SilkscreenTextHeight => "silkscreen_text_height",
        }
    }
}

impl TryFrom<String> for Limit {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        let limit = Self::ALL.into_iter().find(|limit| limit.name() == name);
        limit.ok_or_else(|| {
            let names = Self::ALL.map(Self::name).join(", ");
            format!("unknown limit `{name}`, expected one of {names}")
        })
    }
}

/// The solder mask colours KiCad's stackup editor offers by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum MaskColor {
    Green,
    Red,
    Yellow,
    Blue,
    Purple,
    Black,
    White,
}

impl MaskColor {
    pub fn name(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Black => "black",
            Self::White => "white",
        }
    }

    /// The colour a stackup's name for it means: "Matte Black" is black.
    /// `None` for one that is none of these, such as "#204060FF".
    pub fn of(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        Some(match name.as_str() {
            "green" => Self::Green,
            "red" => Self::Red,
            "yellow" => Self::Yellow,
            "blue" => Self::Blue,
            "purple" => Self::Purple,
            _ if name.contains("black") => Self::Black,
            _ if name.contains("white") => Self::White,
            _ => return None,
        })
    }
}

/// One figure, and the boards it is for: those that meet every condition.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitRow {
    pub min_mm: f64,
    max_copper_layers: Option<usize>,
    max_copper_weight_oz: Option<f64>,
    pub solder_mask_colors: Option<Vec<MaskColor>>,
    /// What the fab house publishes, reported as the check's `limit_source`.
    pub source: Option<String>,
}

/// What of a board decides which row is for it.
#[derive(Clone, Copy, Debug)]
pub struct BoardKind {
    pub copper_layers: usize,
    pub copper_weight_oz: f64,
    pub solder_mask_color: Option<MaskColor>,
}

/// Stackups round a weight to different thicknesses, so a board counts as the
/// weight it is within a tenth of.
const WEIGHT_TOLERANCE: f64 = 1.1;

impl LimitRow {
    fn is_for(&self, board: &BoardKind) -> bool {
        self.max_copper_layers
            .is_none_or(|most| board.copper_layers <= most)
            && self
                .max_copper_weight_oz
                .is_none_or(|most| board.copper_weight_oz <= most * WEIGHT_TOLERANCE)
            && self.solder_mask_colors.as_ref().is_none_or(|colors| {
                board
                    .solder_mask_color
                    .is_some_and(|color| colors.contains(&color))
            })
    }

    fn is_for_every_board(&self) -> bool {
        self.max_copper_layers.is_none()
            && self.max_copper_weight_oz.is_none()
            && self.solder_mask_colors.is_none()
    }
}

/// Where a profile's figures are from, reported as it is.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc: Option<String>,
    /// When the page was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    read: Option<String>,
    /// The boards the figures are for.
    #[serde(skip_serializing_if = "Option::is_none")]
    board: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityProfile {
    schema_version: u64,
    pub id: String,
    /// The fab house, as findings name it.
    pub fab_house: String,
    /// The only copper layer count the profile is for, if it is for one.
    pub copper_layers: Option<usize>,
    #[serde(default)]
    pub source: ProfileSource,
    #[serde(deserialize_with = "each_limit_once")]
    limits: BTreeMap<Limit, Vec<LimitRow>>,
}

/// JSON lets a key repeat, and a map would keep the last one's rows.
fn each_limit_once<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Limit, Vec<LimitRow>>, D::Error> {
    struct Limits;

    impl<'de> Visitor<'de> for Limits {
        type Value = BTreeMap<Limit, Vec<LimitRow>>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a table of limits")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut limits = BTreeMap::new();
            while let Some((limit, rows)) = map.next_entry::<Limit, _>()? {
                if limits.insert(limit, rows).is_some() {
                    let name = limit.name();
                    return Err(A::Error::custom(format!("{name} is given twice")));
                }
            }
            Ok(limits)
        }
    }

    deserializer.deserialize_map(Limits)
}

impl CapabilityProfile {
    /// The first row of `limit` that is for `board`.
    pub fn row(&self, limit: Limit, board: &BoardKind) -> Option<&LimitRow> {
        let mut rows = self.limits.get(&limit)?.iter();
        rows.find(|row| row.is_for(board))
    }

    /// Whether the profile gives `limit`, be it for other boards.
    pub fn gives(&self, limit: Limit) -> bool {
        self.limits.contains_key(&limit)
    }

    /// Whether the figure of `limit` depends on the copper weight.
    pub fn depends_on_copper_weight(&self, limit: Limit) -> bool {
        let rows = self.limits.get(&limit);
        rows.is_some_and(|rows| rows.iter().any(|row| row.max_copper_weight_oz.is_some()))
    }

    /// What the file's shape alone does not refuse: each would leave a limit
    /// that looks given and never finds anything.
    fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            let version = self.schema_version;
            return Err(format!("schema_version: must be 1, not {version}"));
        }
        if self.limits.is_empty() {
            return Err("limits: gives no limit".to_owned());
        }
        for (limit, rows) in &self.limits {
            let limit_path = format!("limits.{}", limit.name());
            if rows.is_empty() {
                return Err(format!("{limit_path}: has no rows"));
            }
            for (index, row) in rows.iter().enumerate() {
                let path = format!("{limit_path}[{index}]");
                let numbers = [
                    ("min_mm", Some(row.min_mm)),
                    ("max_copper_weight_oz", row.max_copper_weight_oz),
                ];
                for (key, number) in numbers {
                    // TOML can write a number that is none, or has no end.
                    if number.is_some_and(|number| !number.is_finite() || number <= 0.0) {
                        return Err(format!("{path}.{key}: must be a number above 0"));
                    }
                }
                if let Some(colors) = &row.solder_mask_colors {
                    let fault = if *limit != Limit::SolderMaskBridge {
                        Some("only solder_mask_bridge depends on the colour")
                    } else if colors.is_empty() {
                        Some("names no colour")
                    } else {
                        None
                    };
                    if let Some(fault) = fault {
                        return Err(format!("{path}.solder_mask_colors: {fault}"));
                    }
                }
                if index > 0 && rows[index - 1].is_for_every_board() {
                    return Err(format!(
                        "{path}: is never used, as the row before it has no condition"
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Format {
    Toml,
    Json,
}

/// The error names the key it is about, or the line of a syntax error.
fn parse(text: &str, format: Format) -> Result<CapabilityProfile, String> {
    // Some editors begin a file with a byte order mark; serde_json refuses it.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let profile: CapabilityProfile = match format {
        Format::Toml => {
            let toml = toml::Deserializer::parse(text).map_err(|error| error.to_string())?;
            serde_path_to_error::deserialize(toml).map_err(|error| {
                let fault = error.inner().message();
                match error.path().to_string().as_str() {
                    "." => fault.to_owned(),
                    path => format!("{path}: {fault}"),
                }
            })?
        }
        Format::Json => {
            let mut json = serde_json::Deserializer::from_str(text);
            let profile = serde_path_to_error::deserialize(&mut json).map_err(|error| {
                // A syntax error is at its line, not at a key.
                if error.inner().is_data() {
                    error.to_string()
                } else {
                    error.inner().to_string()
                }
            })?;
            json.end().map_err(|error| error.to_string())?;
            profile
        }
    };
    profile.validate()?;
    Ok(profile)
}

/// The profile in the file a caller named as `profile_path`, or the refusal.
pub fn read_profile(path: &Path) -> Result<CapabilityProfile, CallToolResult> {
    let extension = path.extension().and_then(|extension| extension.to_str());
    let format = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("toml") => Format::Toml,
        Some("json") => Format::Json,
        _ => return Err(invalid_arg("profile_path", "must be a .toml or .json file")),
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let message = format!("No fab profile at {}", display_path(path));
            let kind = ToolErrorKind::file_not_found(path);
            return Err(CallToolResult::error_kind(kind, message));
        }
        // A directory, say, or bytes that are not text.
        Err(error) => {
            let reason = format!("cannot be read: {error}");
            return Err(invalid_arg("profile_path", reason));
        }
    };
    parse(&text, format).map_err(|reason| {
        let path = display_path(path);
        let message = format!("{path} is not a usable fab profile: {reason}");
        CallToolResult::error_kind(ToolErrorKind::MalformedFile { path, reason }, message)
    })
}

/// A built-in file, which the tests read too.
macro_rules! built_in {
    ($file:literal) => {
        LazyLock::new(|| {
            parse(include_str!(concat!("capability/", $file)), Format::Toml)
                .unwrap_or_else(|reason| panic!("{}: {reason}", $file))
        })
    };
}

pub(super) static JLCPCB: LazyLock<CapabilityProfile> = built_in!("jlcpcb.toml");
pub(super) static OSHPARK: LazyLock<CapabilityProfile> = built_in!("oshpark.toml");
pub(super) static PCBWAY: LazyLock<CapabilityProfile> = built_in!("pcbway.toml");
pub(super) static GENERIC: LazyLock<CapabilityProfile> = built_in!("generic.toml");

/// The `jlcpcb_2layer` profile of `audit_manufacturing`. It is no fab house of
/// its own, so `fab_house` does not select it.
pub static JLCPCB_2LAYER: LazyLock<CapabilityProfile> = built_in!("jlcpcb_2layer.toml");

#[cfg(test)]
mod tests;
