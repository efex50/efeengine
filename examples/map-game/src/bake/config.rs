//! Configuration loaded from `maps/bake.toml`: GeoJSON source, country reassignment,
//! province merging rules, gap tolerances, Turkish name overrides, and colours.

use std::collections::BTreeMap;

use serde::Deserialize;

/// Top-level `maps/bake.toml` schema.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakeConfig {
    /// Path to the Natural Earth Admin-1 GeoJSON relative to the workspace root (or `maps/`).
    pub source_geojson: String,
    /// Optional output path for the Turkish province name table (relative to `examples/map-game/`).
    #[serde(default)]
    pub names_tr_out: Option<String>,
    /// Simplification tolerances (world units) for each LOD, finest first.
    pub lod_errors: Vec<f64>,
    /// Minimum shared-border length (world units) for a contact to count as a land neighbour.
    #[serde(default = "default_min_border_units")]
    pub min_border_units: f64,
    /// Default gap-closing tolerance in kilometres (0.0 disables gap bridging).
    #[serde(default)]
    pub gap_tolerance_km: f64,
    /// Default gap-closing tolerance in kilometres for enclosed slivers inside one country.
    #[serde(default)]
    pub intra_gap_tolerance_km: f64,
    /// Maximum allowed area (world units squared) for filling enclosed pockets trapped by bridges.
    #[serde(default = "default_max_pocket_area")]
    pub max_pocket_area_units2: f64,
    /// Per-country-pair gap tolerances in kilometres. Set `0.0` to keep a strait open.
    #[serde(default)]
    pub pair_tolerances_km: Vec<PairTolerance>,
    /// Country codes dropped entirely (e.g., `AQ` Antarctica, uninhabited territories).
    #[serde(default)]
    pub drop_countries: Vec<String>,
    /// Individual `adm1_code` or `adm0_a3` values dropped entirely (e.g., uninhabited reefs).
    #[serde(default)]
    pub drop_units: Vec<String>,
    /// Rules reassigning disputed units or overseas dependencies to a target country code.
    #[serde(default)]
    pub reassign: Vec<ReassignRule>,
    /// Optional priority rank override (smaller wins overlaps).
    #[serde(default)]
    pub overlap_priority: Vec<String>,
    /// Countries whose units are merged by their Natural Earth `region` property.
    #[serde(default)]
    pub by_region: Vec<ByRegionRule>,
    /// Microstates merged into a single province named after the country.
    #[serde(default)]
    pub one_province: Vec<String>,
    /// Countries whose unit count must never be reduced by merging (e.g., `TR`, `PS`).
    #[serde(default)]
    pub keep_all_provinces: Vec<String>,
    /// Maximum area (km²) for a surrounded same-country city enclave to merge into its enclosing unit.
    #[serde(default = "default_enclave_max_km2")]
    pub enclave_max_km2: f64,
    /// Minimum fraction of land border shared with one enclosing same-country unit for enclave merging.
    #[serde(default = "default_enclave_min_share")]
    pub enclave_min_share: f64,
    /// Minimum area (km²) required for a city in `keep_cities` to stay separate.
    #[serde(default = "default_keep_city_min_km2")]
    pub keep_city_min_km2: f64,
    /// Capital and major-city enclaves kept separate when at least `keep_city_min_km2` large.
    /// Entries match `adm1_code`, `iso_3166_2`, normalized province id, or exact English/native name.
    #[serde(default)]
    pub keep_cities: Vec<String>,
    /// Target province counts for countries without usable `region` values.
    #[serde(default)]
    pub target_provinces: BTreeMap<String, usize>,
    /// Minimum area (km²) for a province outside `keep_all_provinces` / `keep_cities`.
    #[serde(default = "default_min_province_km2")]
    pub min_province_km2: f64,
    /// Manual English display-name overrides keyed by `adm1_code` or `iso_3166_2`.
    #[serde(default)]
    pub name_overrides: BTreeMap<String, String>,
    /// Manual Turkish display-name overrides keyed by final province `id` or `adm1_code`.
    #[serde(default)]
    pub name_tr_overrides: BTreeMap<String, String>,
    /// Known Turkish exonyms kept even when string similarity to the native name is low.
    #[serde(default)]
    pub tr_exonym_keep: Vec<String>,
    /// Country display-name overrides by country code.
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
#[serde(deny_unknown_fields)]
pub struct PairTolerance {
    pub a: String,
    pub b: String,
    pub km: f64,
}

/// Reassigns features matching one selector to a target country code.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReassignRule {
    /// Matches `adm1_code` exactly.
    pub adm1_code: Option<String>,
    /// Matches `iso_3166_2` exactly.
    pub iso_3166_2: Option<String>,
    /// Matches `adm0_a3` exactly.
    pub adm0_a3: Option<String>,
    /// Target country code (e.g. `"UA"`, `"CY-N"`, `"GF"`).
    pub country: String,
    /// Optional target country display name.
    pub country_name: Option<String>,
}

/// Merges a country's units by their Natural Earth `region` property.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByRegionRule {
    /// Country code after `[[reassign]]`.
    pub country: String,
    /// Optional region overrides keyed by `adm1_code`, `iso_3166_2`, or unit name (fills missing/bad `region` values).
    #[serde(default)]
    pub region_overrides: BTreeMap<String, String>,
    /// Optional region display-name overrides (raw region -> clean English name).
    #[serde(default)]
    pub region_names: BTreeMap<String, String>,
    /// Optional Turkish names for merged regions (clean English name or raw region -> Turkish name).
    #[serde(default)]
    pub region_names_tr: BTreeMap<String, String>,
    /// Optional explicit suffixes stripped when slugifying region names into ids (e.g. `" Economic Region"`).
    #[serde(default)]
    pub strip_suffixes: Vec<String>,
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
    pub fn priority_rank(&self, code: &str) -> (u8, usize, String) {
        if let Some(pos) = self.overlap_priority.iter().position(|c| c == code) {
            return (0, pos, code.to_owned());
        }
        (1, usize::MAX, code.to_owned())
    }
}

fn default_min_border_units() -> f64 {
    0.005
}

fn default_max_pocket_area() -> f64 {
    12.0
}

fn default_enclave_max_km2() -> f64 {
    1000.0
}

fn default_enclave_min_share() -> f64 {
    0.85
}

fn default_keep_city_min_km2() -> f64 {
    100.0
}

fn default_min_province_km2() -> f64 {
    500.0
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
