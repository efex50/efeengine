//! Natural Earth Admin-1 GeoJSON reader, id/name repair, country reassignment,
//! and Turkish name filtering (`assets/names_tr.ron`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::bake::config::BakeConfig;
use crate::bake::geom::clean_ring_i;
use crate::bake::proj::{lat_to_y, lon_to_x, lonlat_ring_area_km2};

/// One administrative unit loaded from the Natural Earth GeoJSON, before merging.
#[derive(Debug, Clone)]
pub struct RawUnit {
    pub adm1_code: String,
    pub iso_3166_2: String,
    pub adm0_a3: String,
    pub country_code: String,
    pub country_name: String,
    pub id_hint: String,
    pub name: String,
    pub native_name: String,
    pub name_tr: Option<String>,
    pub region: Option<String>,
    pub geonunit: Option<String>,
    pub type_en: Option<String>,
    pub area_km2: f64,
    /// Projected, cleaned rings on the integer bake grid.
    pub rings: Vec<Vec<[i64; 2]>>,
}

/// Result of reading the source GeoJSON.
pub struct GeoJsonData {
    pub units: Vec<RawUnit>,
    pub country_names: BTreeMap<String, String>,
    pub dropped_features: usize,
}

#[derive(Deserialize)]
struct FeatureCollection {
    features: Vec<Feature>,
}

#[derive(Deserialize)]
struct Feature {
    properties: Props,
    geometry: Option<Geometry>,
}

#[derive(Deserialize)]
struct Props {
    #[serde(default)]
    adm1_code: Option<String>,
    #[serde(default)]
    iso_3166_2: Option<String>,
    #[serde(default)]
    iso_a2: Option<String>,
    #[serde(default)]
    adm0_a3: Option<String>,
    #[serde(default)]
    admin: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    name_en: Option<String>,
    #[serde(default)]
    name_tr: Option<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    geonunit: Option<String>,
    #[serde(default)]
    type_en: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "coordinates")]
enum Geometry {
    Polygon(Vec<Vec<[f64; 2]>>),
    MultiPolygon(Vec<Vec<Vec<[f64; 2]>>>),
}

/// Reads and normalizes the Natural Earth Admin-1 GeoJSON file.
pub fn load_geojson(path: &Path, cfg: &BakeConfig) -> Result<GeoJsonData, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let fc: FeatureCollection = serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;

    let drop_countries: HashSet<&str> = cfg.drop_countries.iter().map(String::as_str).collect();
    let drop_units: HashSet<&str> = cfg.drop_units.iter().map(String::as_str).collect();

    let mut units: Vec<RawUnit> = Vec::with_capacity(fc.features.len());
    let mut country_names: BTreeMap<String, String> = BTreeMap::new();
    let mut dropped_features = 0usize;

    for feat in fc.features {
        let p = feat.properties;
        let adm1 = p.adm1_code.unwrap_or_default().trim().to_owned();
        let iso3166 = p.iso_3166_2.unwrap_or_default().trim().to_owned();
        let iso_a2 = p.iso_a2.unwrap_or_default().trim().to_owned();
        let adm0_a3 = p.adm0_a3.unwrap_or_default().trim().to_owned();
        let admin = p.admin.unwrap_or_default().trim().to_owned();

        if drop_units.contains(adm1.as_str()) || drop_units.contains(adm0_a3.as_str()) {
            dropped_features += 1;
            continue;
        }

        // Apply `[[reassign]]` before falling back to `iso_a2`.
        let mut country_code = String::new();
        let mut country_name_override: Option<String> = None;
        let mut was_reassigned = false;
        for rule in &cfg.reassign {
            let matched = rule.adm1_code.as_deref().is_some_and(|v| v == adm1)
                || rule.iso_3166_2.as_deref().is_some_and(|v| v == iso3166)
                || rule.adm0_a3.as_deref().is_some_and(|v| v == adm0_a3);
            if matched {
                country_code = rule.country.clone();
                if rule.country_name.is_some() {
                    country_name_override = rule.country_name.clone();
                }
                was_reassigned = true;
                break;
            }
        }
        if country_code.is_empty() {
            if is_valid_iso_a2(&iso_a2) {
                country_code = iso_a2.clone();
            } else if drop_countries.contains(adm0_a3.as_str()) {
                dropped_features += 1;
                continue;
            } else {
                return Err(format!("feature {adm1} ({admin}) has invalid iso_a2={iso_a2:?} and no [[reassign]] or drop rule"));
            }
        }
        if drop_countries.contains(country_code.as_str()) {
            dropped_features += 1;
            continue;
        }

        let Some(geom) = feat.geometry else {
            dropped_features += 1;
            continue;
        };

        let polygons: Vec<Vec<Vec<[f64; 2]>>> = match geom {
            Geometry::Polygon(p) => vec![p],
            Geometry::MultiPolygon(mp) => mp,
        };

        let mut area_km2 = 0.0_f64;
        let mut rings: Vec<Vec<[i64; 2]>> = Vec::new();
        for poly in polygons {
            for (ri, raw_ring) in poly.into_iter().enumerate() {
                if raw_ring.len() < 3 {
                    continue;
                }
                let r_area = lonlat_ring_area_km2(&raw_ring);
                if ri == 0 {
                    area_km2 += r_area;
                } else {
                    area_km2 -= r_area;
                }
                let world_ring: Vec<[f64; 2]> = raw_ring.into_iter().map(|[lon, lat]| [lon_to_x(lon), lat_to_y(lat)]).collect();
                if let Some(clean) = clean_ring_i(&world_ring) {
                    rings.push(clean);
                }
            }
        }
        if rings.is_empty() {
            dropped_features += 1;
            continue;
        }
        area_km2 = area_km2.max(0.0);

        let cname = cfg
            .country_names
            .get(&country_code)
            .cloned()
            .or_else(|| country_name_override.clone())
            .or_else(|| if !was_reassigned && !admin.is_empty() { Some(admin.clone()) } else { None })
            .unwrap_or_else(|| country_code.clone());
        if cfg.country_names.contains_key(&country_code) || country_name_override.is_some() || !was_reassigned {
            country_names.entry(country_code.clone()).or_insert_with(|| cname.clone());
        }

        let native_name = repair_text(p.name.as_deref().unwrap_or(""));
        let name_en_clean = repair_text(p.name_en.as_deref().unwrap_or(""));
        let name = if let Some(ov) = cfg.name_overrides.get(&adm1).or_else(|| cfg.name_overrides.get(&iso3166)) {
            ov.clone()
        } else if !name_en_clean.is_empty() && !name_en_clean.contains('?') {
            name_en_clean
        } else if !native_name.is_empty() {
            native_name.clone()
        } else {
            cname.clone()
        };

        let raw_tr = p.name_tr.map(|s| repair_text(&s)).filter(|s| !s.is_empty());
        let region = p.region.map(|s| repair_text(&s)).filter(|s| !s.is_empty());
        let geonunit = p.geonunit.map(|s| repair_text(&s)).filter(|s| !s.is_empty());
        let type_en = p.type_en.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());

        let id_hint = if is_well_formed_iso_3166_2(&iso3166, &country_code) { iso3166.clone() } else { String::new() };

        units.push(RawUnit {
            adm1_code: adm1,
            iso_3166_2: iso3166,
            adm0_a3,
            country_code,
            country_name: cname,
            id_hint,
            name,
            native_name,
            name_tr: raw_tr,
            region,
            geonunit,
            type_en,
            area_km2,
            rings,
        });
    }

    // Disambiguate any country-name override consistency.
    for (code, ov) in &cfg.country_names {
        if country_names.contains_key(code) {
            country_names.insert(code.clone(), ov.clone());
        }
    }

    Ok(GeoJsonData { units, country_names, dropped_features })
}

fn is_valid_iso_a2(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase())
}

/// Checks if `iso` is well-formed `XX-...` matching the assigned country code and without Natural Earth `~` placeholders.
pub fn is_well_formed_iso_3166_2(iso: &str, country_code: &str) -> bool {
    if iso.is_empty() || iso.contains('~') || iso.starts_with("-99") || iso.starts_with("-1") {
        return false;
    }
    let prefix = format!("{country_code}-");
    iso.starts_with(&prefix) && iso.len() > prefix.len() && iso.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Cleans common encoding glitches and typographic quirks from Natural Earth text fields.
pub fn repair_text(raw: &str) -> String {
    let mut s = raw.trim().replace(['\u{2019}', '\u{2018}'], "'").replace('\u{00a0}', " ");
    // Fix known Natural Earth corrupted strings.
    s = match s.as_str() {
        "Hódmezôvásárhely" => "Hódmezővásárhely".to_owned(),
        "Gyôr" => "Győr".to_owned(),
        "Ðông B?c" | "Đông B?c" => "Đông Bắc".to_owned(),
        _ => s,
    };
    s.replace('\u{fffd}', "").trim().to_owned()
}

/// Converts a display name into a stable lowercase ASCII slug (for region-merged province ids).
pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_dash = true;
    for ch in s.chars() {
        let mapped = match ch {
            'A'..='Z' => Some(ch.to_ascii_lowercase()),
            'a'..='z' | '0'..='9' => Some(ch),
            'ç' | 'Ç' => Some('c'),
            'ğ' | 'Ğ' => Some('g'),
            'ı' | 'İ' | 'í' | 'Í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ö' | 'Ö' | 'ó' | 'Ó' | 'ò' | 'ô' | 'ő' | 'Ő' => Some('o'),
            'ş' | 'Ş' | 'š' | 'Š' | 'ś' | 'Ś' => Some('s'),
            'ü' | 'Ü' | 'ú' | 'Ú' | 'ù' | 'û' | 'ű' | 'Ű' => Some('u'),
            'ć' | 'Ć' | 'č' | 'Č' => Some('c'),
            'đ' | 'Đ' | 'ð' | 'Ð' => Some('d'),
            'ž' | 'Ž' | 'ź' | 'Ź' | 'ż' | 'Ż' => Some('z'),
            'ñ' | 'Ñ' | 'ń' | 'Ń' => Some('n'),
            'á' | 'Á' | 'à' | 'À' | 'â' | 'Â' | 'ä' | 'Ä' | 'ã' | 'ă' | 'ā' | 'ą' => Some('a'),
            'é' | 'É' | 'è' | 'È' | 'ê' | 'Ê' | 'ë' | 'Ë' | 'ě' | 'ē' | 'ę' => Some('e'),
            'ý' | 'Ý' => Some('y'),
            'ł' | 'Ł' => Some('l'),
            'ř' | 'Ř' => Some('r'),
            'ť' | 'Ť' => Some('t'),
            'ß' => {
                out.push_str("ss");
                last_dash = false;
                continue;
            }
            ' ' | '-' | '_' | '/' | ',' | '.' | '\'' => None,
            _ => None,
        };
        if let Some(c) = mapped {
            out.push(c);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "region".to_owned() } else { out }
}

/// Strips verbose Turkish administrative suffixes from a `name_tr` candidate.
pub fn strip_tr_suffixes(raw: &str) -> String {
    const SUFFIXES: &[&str] = &[
        " Özerk Cumhuriyeti",
        " Özerk Bölgesi",
        " Özerk Oblastı",
        " Özerk Okrugu",
        " İdari Bölgesi",
        " Belediyesi",
        " valiliği",
        " Valiliği",
        " Eyaleti",
        " eyaleti",
        " Bölgesi",
        " bölgesi",
        " Oblastı",
        " oblastı",
        " Vilayeti",
        " vilayeti",
        " Voblastı",
        " Rayonu",
        " rayonu",
        " İlçesi",
        " ilçesi",
        " Kontluğu",
        " Departmanı",
        " Cumhuriyeti",
        " Krayı",
        " İli",
        " ili",
    ];
    let mut s = raw.trim().to_owned();
    let mut changed = true;
    while changed {
        changed = false;
        for suf in SUFFIXES {
            if let Some(prefix) = s.strip_suffix(suf) {
                let p = prefix.trim();
                if !p.is_empty() {
                    s = p.to_owned();
                    changed = true;
                    break;
                }
            }
        }
    }
    s
}

/// Builds the filtered Turkish name map (`province_id -> Turkish name`) containing only
/// entries that differ from the English `name` and pass plausibility checks.
///
/// Each entry is `(id, name_en, native_name, raw_name_tr, is_trusted_region_override)`.
pub fn build_names_tr(entries: &[(String, String, String, Option<String>, bool)], cfg: &BakeConfig) -> BTreeMap<String, String> {
    let keep_exonyms: HashSet<String> = cfg.tr_exonym_keep.iter().map(|s| s.to_lowercase()).collect();

    // Collect folded names of all provinces so we can reject cross-province mismatches
    // like Natural Earth's Prizren -> "Pluzine Belediyesi".
    let mut all_folded: HashMap<String, HashSet<usize>> = HashMap::new();
    for (i, (_, name_en, native, _, _)) in entries.iter().enumerate() {
        all_folded.entry(slugify(name_en)).or_default().insert(i);
        all_folded.entry(slugify(native)).or_default().insert(i);
    }

    let mut out = BTreeMap::new();
    for (i, (id, name_en, native, raw_tr, trusted)) in entries.iter().enumerate() {
        if let Some(ov) = cfg.name_tr_overrides.get(id) {
            if !ov.is_empty() && ov != name_en {
                out.insert(id.clone(), ov.clone());
            }
            continue;
        }
        let Some(tr_raw) = raw_tr else { continue };
        let tr = strip_tr_suffixes(&repair_text(tr_raw));
        if tr.is_empty() || tr == *name_en || tr.contains('?') {
            continue;
        }
        if *trusted {
            out.insert(id.clone(), tr);
            continue;
        }
        let tr_fold = slugify(&tr);
        let en_fold = slugify(name_en);
        let nat_fold = slugify(native);
        let sim = str_similarity(&tr_fold, &en_fold).max(str_similarity(&tr_fold, &nat_fold));

        let is_known_exonym = keep_exonyms.contains(&tr.to_lowercase()) || keep_exonyms.contains(&tr_fold);
        // Reject when the Turkish name matches some *other* province's name exactly and looks unrelated to ours.
        let matches_other = all_folded.get(&tr_fold).is_some_and(|owners| !owners.contains(&i));
        if matches_other && sim < 0.6 && !is_known_exonym {
            continue;
        }
        // Reject suspiciously unrelated strings unless explicitly allow-listed as a Turkish exonym.
        if sim < 0.42 && !is_known_exonym {
            continue;
        }
        out.insert(id.clone(), tr);
    }
    out
}

/// Formats a `BTreeMap<String, String>` as a clean deterministic RON map.
pub fn format_names_tr_ron(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{\n");
    for (k, v) in map {
        let ek = k.replace('\\', "\\\\").replace('"', "\\\"");
        let ev = v.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str(&format!("    \"{ek}\": \"{ev}\",\n"));
    }
    out.push_str("}\n");
    out
}

/// Normalized Levenshtein similarity in `0.0..=1.0`.
fn str_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let max_len = ab.len().max(bb.len());
    if max_len == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut cur = vec![0usize; bb.len() + 1];
    for (i, &ca) in ab.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    1.0 - (prev[bb.len()] as f64 / max_len as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_suffixes_and_filter_suspicious_tr_names() {
        assert_eq!(strip_tr_suffixes("Gazze valiliği"), "Gazze");
        assert_eq!(strip_tr_suffixes("Ankara ili"), "Ankara");
        assert_eq!(strip_tr_suffixes("Kalkandelen Belediyesi"), "Kalkandelen");
        assert_eq!(strip_tr_suffixes("Kum Eyaleti"), "Kum");
        assert_eq!(strip_tr_suffixes("Yahudi Özerk Oblastı"), "Yahudi");

        let cfg = BakeConfig::from_toml(
            r#"
source_geojson = "ne.geojson"
lod_errors = [0.05]
tr_exonym_keep = ["Budapeşte", "Batı Şeria", "Gazze"]
"#,
        )
        .unwrap();
        let entries = vec![
            ("XK-prizren".into(), "Prizren".into(), "Prizren".into(), Some("Pluzine Belediyesi".into()), false),
            ("ME-15".into(), "Plužine".into(), "Plužine".into(), Some("Pluzine Belediyesi".into()), false),
            ("HU-BU".into(), "Budapest".into(), "Budapest".into(), Some("Budapeşte".into()), false),
            ("PS-WBK".into(), "West Bank".into(), "West Bank".into(), Some("Batı Şeria".into()), false),
            ("PS-GZZ".into(), "Gaza".into(), "Gaza Strip".into(), Some("Gazze valiliği".into()), false),
            ("TR-06".into(), "Ankara".into(), "Ankara".into(), Some("Ankara ili".into()), false),
            ("GB-greater-london".into(), "Greater London".into(), "Greater London".into(), Some("Büyük Londra".into()), true),
        ];
        let tr = build_names_tr(&entries, &cfg);
        assert!(!tr.contains_key("XK-prizren"), "wrong Prizren Turkish name must be dropped");
        assert!(!tr.contains_key("TR-06"), "stripped name equal to English name must be omitted");
        assert_eq!(tr.get("ME-15").map(String::as_str), Some("Pluzine"));
        assert_eq!(tr.get("HU-BU").map(String::as_str), Some("Budapeşte"));
        assert_eq!(tr.get("PS-WBK").map(String::as_str), Some("Batı Şeria"));
        assert_eq!(tr.get("PS-GZZ").map(String::as_str), Some("Gazze"));
        assert_eq!(tr.get("GB-greater-london").map(String::as_str), Some("Büyük Londra"));
    }

    #[test]
    fn repairs_broken_characters() {
        assert_eq!(repair_text("Hódmezôvásárhely"), "Hódmezővásárhely");
        assert_eq!(repair_text("Gyôr"), "Győr");
        assert_eq!(repair_text("Côte-d\u{2019}Or"), "Côte-d'Or");
        assert_eq!(repair_text("Ðông B?c"), "Đông Bắc");
    }
}
