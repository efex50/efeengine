//! The file format of the baked map (`assets/world.map`): a compact versioned binary stream.
//! It is regenerated from the Natural Earth GeoJSON source, so there is no migration: an old file is an error.

use serde::{Deserialize, Serialize};

use super::packed;

/// Raise it with every change of the types or wire format below.
pub const MAP_VERSION: u32 = 2;
/// The "no province" index: the sea side of a coast.
pub const NO_PROVINCE: u16 = u16::MAX;
/// 360 degrees of longitude in world units. x grows east, y grows north (the engine's y is up).
pub const WORLD_WIDTH: f32 = 4096.0;

/// A whole map. Indices into `provinces` and `countries` are only valid with the same file; saves
/// and scenarios store the string ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapData {
    /// `[min_x, min_y, max_x, max_y]` of all provinces.
    pub bounds: [f32; 4],
    /// Sorted by `code`.
    pub countries: Vec<Country>,
    /// Sorted by `id`.
    pub provinces: Vec<Province>,
    /// Finest first. All have the same provinces.
    pub lods: Vec<Lod>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Country {
    /// ISO 3166-1 alpha-2 where there is one, for example `TR`.
    pub code: String,
    pub name: String,
    /// sRGB.
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Province {
    /// Stable and unique, for example `TR-06`.
    pub id: String,
    pub name: String,
    /// Index of the country that owns it at the start.
    pub country: u16,
    /// A point inside the largest part, for labels and armies.
    pub center: [f32; 2],
    /// `[min_x, min_y, max_x, max_y]`.
    pub bounds: [f32; 4],
    pub area_km2: f32,
    /// Provinces with a common land border, sorted. Symmetric.
    pub neighbours: Vec<u16>,
}

/// The map at one level of detail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lod {
    /// The largest distance, in world units, between this shape and the finest one.
    pub error: f32,
    pub positions: Vec<[f32; 2]>,
    /// Counter-clockwise triangles; the vertices of a triangle belong to one province.
    pub indices: Vec<u32>,
    /// Per province: its `start..end` in `indices`.
    pub ranges: Vec<[u32; 2]>,
    /// Every border once: coasts, province borders and country borders.
    pub borders: Vec<Border>,
}

/// A border line between two provinces, or a coast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Border {
    pub left: u16,
    /// [`NO_PROVINCE`] on a coast.
    pub right: u16,
    /// At least two points. A closed line repeats its first point at the end.
    pub points: Vec<[f32; 2]>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    /// Bake the map again.
    Version {
        found: u32,
    },
    Decode(String),
    /// The indices or counts do not fit together.
    Invalid(String),
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version { found } => write!(f, "map version {found}, this game needs {MAP_VERSION}: bake the map again"),
            Self::Decode(e) => write!(f, "damaged map file: {e}"),
            Self::Invalid(e) => write!(f, "inconsistent map: {e}"),
        }
    }
}

impl std::error::Error for MapError {}

impl MapData {
    pub fn to_bytes(&self) -> Result<Vec<u8>, MapError> {
        packed::encode(self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MapError> {
        packed::decode(bytes)
    }

    /// Checks every index, so that the users of a loaded map can index without checks.
    pub fn validate(&self) -> Result<(), MapError> {
        let bad = |m: String| Err(MapError::Invalid(m));
        let n = self.provinces.len();
        if n >= NO_PROVINCE as usize || self.countries.len() >= u16::MAX as usize {
            return bad("too many provinces or countries".into());
        }
        if self.lods.is_empty() {
            return bad("no level of detail".into());
        }
        if !self.provinces.is_sorted_by(|a, b| a.id < b.id) || !self.countries.is_sorted_by(|a, b| a.code < b.code) {
            return bad("ids are not sorted and unique".into());
        }
        for (i, p) in self.provinces.iter().enumerate() {
            if p.country as usize >= self.countries.len() {
                return bad(format!("{}: country {}", p.id, p.country));
            }
            let symmetric = |&o: &u16| self.provinces.get(o as usize).is_some_and(|o| o.neighbours.contains(&(i as u16)));
            if !p.neighbours.is_sorted_by(|a, b| a < b) || !p.neighbours.iter().all(symmetric) || p.neighbours.contains(&(i as u16)) {
                return bad(format!("{}: neighbours", p.id));
            }
        }
        for (l, lod) in self.lods.iter().enumerate() {
            let ranges_ok = lod.ranges.iter().all(|r| r[0] <= r[1] && r[1] as usize <= lod.indices.len() && (r[1] - r[0]) % 3 == 0);
            if lod.ranges.len() != n || !ranges_ok {
                return bad(format!("lod {l}: ranges"));
            }
            if lod.indices.iter().any(|&i| i as usize >= lod.positions.len()) {
                return bad(format!("lod {l}: indices"));
            }
            if !lod.positions.iter().chain(lod.borders.iter().flat_map(|b| &b.points)).flatten().all(|v| v.is_finite()) {
                return bad(format!("lod {l}: a position is not finite"));
            }
            let side = |s: u16| s == NO_PROVINCE || (s as usize) < n;
            if lod.borders.iter().any(|b| b.left as usize >= n || !side(b.right) || b.left == b.right || b.points.len() < 2) {
                return bad(format!("lod {l}: borders"));
            }
        }
        Ok(())
    }

    pub fn province_index(&self, id: &str) -> Option<u16> {
        self.provinces.binary_search_by(|p| p.id.as_str().cmp(id)).ok().map(|i| i as u16)
    }

    pub fn country_index(&self, code: &str) -> Option<u16> {
        self.countries.binary_search_by(|c| c.code.as_str().cmp(code)).ok().map(|i| i as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;

    #[test]
    fn a_map_survives_the_file() {
        let map = demo();
        assert_eq!(MapData::from_bytes(&map.to_bytes().unwrap()).unwrap(), map);
    }

    #[test]
    fn old_cut_and_inconsistent_files_are_errors() {
        let map = demo();
        let mut bytes = map.to_bytes().unwrap();
        assert!(matches!(MapData::from_bytes(&[]), Err(MapError::Decode(_))));
        assert!(matches!(MapData::from_bytes(&bytes[..bytes.len() - 3]), Err(MapError::Decode(_))));
        // Every truncation point fails cleanly without panicking.
        for cut in [1, 4, 8, 12, 16, bytes.len() / 2, bytes.len() - 1] {
            assert!(MapData::from_bytes(&bytes[..cut]).is_err(), "cut at {cut} must fail");
        }
        // Bit flips across header and compressed payload must never panic.
        for idx in (0..bytes.len()).step_by((bytes.len() / 16).max(1)) {
            let mut flipped = bytes.clone();
            flipped[idx] ^= 0x5a;
            let _ = MapData::from_bytes(&flipped);
        }
        // Claiming a huge uncompressed length must be rejected before inflating.
        let mut bomb = bytes.clone();
        bomb[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(MapData::from_bytes(&bomb), Err(MapError::Decode(_))));
        bytes[0] = 99;
        assert_eq!(MapData::from_bytes(&bytes), Err(MapError::Version { found: 99 }));
        // Bad magic bytes with current version.
        let mut bad_magic = map.to_bytes().unwrap();
        bad_magic[4] = b'X';
        assert!(matches!(MapData::from_bytes(&bad_magic), Err(MapError::Decode(_))));
        // Extra trailing byte inside the compressed stream fails cleanly.
        let mut bad_tail = map.to_bytes().unwrap();
        let raw_len = u32::from_le_bytes([bad_tail[12], bad_tail[13], bad_tail[14], bad_tail[15]]) as usize;
        let mut raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bad_tail[16..], raw_len).unwrap();
        raw.push(0);
        let comp = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        bad_tail.truncate(16);
        bad_tail[12..16].copy_from_slice(&(raw.len() as u32).to_le_bytes());
        bad_tail.extend_from_slice(&comp);
        assert!(matches!(MapData::from_bytes(&bad_tail), Err(MapError::Decode(_))));
        let mut broken = map.clone();
        broken.lods[0].indices[0] = u32::MAX;
        assert!(matches!(broken.to_bytes(), Err(MapError::Invalid(_))));
        let mut one_sided = map;
        one_sided.provinces[0].neighbours.clear();
        assert!(matches!(one_sided.to_bytes(), Err(MapError::Invalid(_))));
    }

    #[test]
    fn ids_are_found() {
        let map = demo();
        let i = map.province_index("BB-02").unwrap();
        assert_eq!(map.provinces[i as usize].id, "BB-02");
        assert_eq!(map.countries[map.country_index("AA").unwrap() as usize].name, "Aland");
        assert_eq!(map.province_index("ZZ-01"), None);
    }
}
