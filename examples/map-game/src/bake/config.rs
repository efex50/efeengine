//! Configuration loaded from `maps/bake.toml`: variant selection, fixes, gap tolerances and colours.

use std::collections::BTreeMap;

use serde::Deserialize;

/// Top-level `maps/bake.toml` schema.
#[derive(Debug, Clone, Deserialize)]
pub struct BakeConfig {
    /// Relative path to the fallback world SVG inside `maps/`.
    pub world_file: String,
    /// Relative path to the directory holding country SVGs inside `maps/`.
    pub countries_dir: String,
    /// Default gap-closing tolerance in kilometres between different countries.
    pub gap_tolerance_km: f64,
    /// Default gap-closing tolerance in kilometres for enclosed holes inside one country.
    #[serde(default = "default_intra_gap_km")]
    pub intra_gap_tolerance_km: f64,
    /// Minimum shared-border length (world units) for a contact to count as a land neighbour.
    #[serde(default = "default_min_border_units")]
    pub min_border_units: f64,
    /// Maximum allowed area (world units squared) for filling an enclosed pocket trapped by bridges.
    #[serde(default = "default_max_pocket_area")]
    pub max_pocket_area_units2: f64,
    /// Simplification tolerances (world units) for each LOD, finest first.
    pub lod_errors: Vec<f64>,
    /// Per-country-pair gap tolerances in kilometres (`["ET", "KE"] = 40.0`). Set `0.0` to keep a strait open.
    #[serde(default)]
    pub pair_tolerances_km: Vec<PairTolerance>,
    /// Explicit list of country SVGs to bake (determines variant choice).
    pub files: Vec<CountryFileConfig>,
    /// World SVG IDs dropped completely (e.g., uninhabited specks).
    #[serde(default)]
    pub drop_world: Vec<String>,
    /// World SVG IDs whose provinces are assigned to another country code.
    #[serde(default)]
    pub merge_world: BTreeMap<String, String>,
    /// Optional priority rank override (smaller wins overlaps).
    #[serde(default)]
    pub overlap_priority: Vec<String>,
    /// Country display-name overrides by ISO code.
    #[serde(default)]
    pub country_names: BTreeMap<String, String>,
    /// Fixed sRGB colours for selected countries.
    #[serde(default)]
    pub country_colors: BTreeMap<String, [u8; 3]>,
    /// Base palette used by graph colouring for unfixed countries.
    #[serde(default = "default_palette")]
    pub palette: Vec<[u8; 3]>,
}

/// Override for a specific country pair's maximum land-gap tolerance in km.
#[derive(Debug, Clone, Deserialize)]
pub struct PairTolerance {
    pub a: String,
    pub b: String,
    pub km: f64,
}

/// Rules for one country SVG file inside `countries_dir`.
#[derive(Debug, Clone, Deserialize)]
pub struct CountryFileConfig {
    /// Filename inside `countries_dir` (e.g. `"turkey.svg"`).
    pub file: String,
    /// ISO code that owns all kept paths in this file.
    pub country: String,
    /// Extra world.svg ISO codes replaced by this file (e.g. `["EH"]` for `morocco.svg`).
    #[serde(default)]
    pub covers_world: Vec<String>,
    /// Path IDs ignored in this file (trimmed before comparison).
    #[serde(default)]
    pub drop_ids: Vec<String>,
    /// Rename a path's ID based on its trimmed `title` (fixes duplicate IDs like Ethiopia's Oromiya).
    #[serde(default)]
    pub rename_id_by_title: BTreeMap<String, String>,
    /// Rename a path's ID (and optionally its name) by its trimmed original ID.
    #[serde(default)]
    pub rename_id: BTreeMap<String, IdRename>,
    /// Affine-fit the raw SVG bounding box of kept paths to this country's shape in `world.svg`.
    #[serde(default)]
    pub fit_to_world: bool,
    /// Affine-fit a subset of paths to a reference path in another SVG (e.g. Canary Islands inset).
    #[serde(default)]
    pub fit_paths: Vec<PathFit>,
}

/// Target ID and optional display name for `rename_id`.
#[derive(Debug, Clone, Deserialize)]
pub struct IdRename {
    pub id: String,
    pub name: Option<String>,
}

/// Places inset paths at the true geographic bounding box of a reference path.
#[derive(Debug, Clone, Deserialize)]
pub struct PathFit {
    pub ids: Vec<String>,
    pub to_file: String,
    pub to_id: String,
}

impl BakeConfig {
    /// Parses a TOML config string.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let cfg: Self = toml::from_str(text).map_err(|e| format!("invalid bake.toml: {e}"))?;
        if cfg.lod_errors.is_empty() {
            return Err("bake.toml: lod_errors must not be empty".into());
        }
        if cfg.palette.is_empty() {
            return Err("bake.toml: palette must not be empty".into());
        }
        Ok(cfg)
    }

    /// Returns the configured gap tolerance in km between two country codes.
    pub fn pair_gap_km(&self, a: &str, b: &str) -> f64 {
        if a == b {
            return self.intra_gap_tolerance_km;
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        for p in &self.pair_tolerances_km {
            let (pa, pb) = if p.a < p.b { (&p.a, &p.b) } else { (&p.b, &p.a) };
            if pa == lo && pb == hi {
                return p.km;
            }
        }
        self.gap_tolerance_km
    }

    /// Priority rank of a country code (smaller wins overlaps).
    pub fn priority_rank(&self, code: &str, from_world_fallback: bool) -> (u8, usize, String) {
        if let Some(pos) = self.overlap_priority.iter().position(|c| c == code) {
            return (0, pos, code.to_owned());
        }
        let tier = if from_world_fallback { 2 } else { 1 };
        (tier, usize::MAX, code.to_owned())
    }
}

fn default_intra_gap_km() -> f64 {
    2.5
}

fn default_min_border_units() -> f64 {
    0.005
}

fn default_max_pocket_area() -> f64 {
    12.0
}

fn default_palette() -> Vec<[u8; 3]> {
    vec![
        [214, 189, 138], // warm sand
        [149, 179, 126], // sage green
        [130, 158, 189], // dusty blue
        [199, 137, 118], // terracotta
        [176, 152, 184], // muted lavender
        [124, 171, 162], // sea teal
        [204, 166, 108], // ochre
        [168, 179, 112], // olive
        [189, 134, 148], // dusty rose
        [152, 164, 176], // cool slate
        [217, 200, 132], // pale gold
        [125, 161, 128], // moss
        [166, 142, 120], // taupe
        [142, 176, 194], // pale sky
        [201, 152, 134], // peach clay
        [159, 145, 176], // heather
        [178, 191, 145], // pistachio
        [186, 158, 142], // stone
    ]
}
