//! Catalog of playable maps loaded from `assets/maps.ron`.

use std::collections::HashSet;

use efeengine_platform::fs::Key;
use serde::{Deserialize, Serialize};

use crate::text::Lang;

/// Asset key of the map catalog.
pub const MAP_CATALOG_KEY: &str = "assets/maps.ron";

/// One entry in `assets/maps.ron`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapEntry {
    /// Stable map identifier stored in saves (for example `"world"`).
    pub id: String,
    /// Map title shown in Turkish UI.
    pub name_tr: String,
    /// Map title shown in English UI.
    pub name_en: String,
    /// Asset key relative to the bundle root (for example `"assets/world.map"`).
    pub file: String,
    /// Default starting player country code (for example `"TR"`).
    pub player: String,
}

impl MapEntry {
    /// Returns the map name for `lang`.
    pub fn display_name(&self, lang: Lang) -> &str {
        match lang {
            Lang::Tr => &self.name_tr,
            Lang::En => &self.name_en,
        }
    }
}

/// Parses and validates `assets/maps.ron`.
pub fn parse_catalog(text: &str) -> Result<Vec<MapEntry>, String> {
    let entries: Vec<MapEntry> = ron::from_str(text).map_err(|e| format!("invalid maps.ron: {e}"))?;
    if entries.is_empty() {
        return Err("maps.ron contains no maps".into());
    }
    let mut seen = HashSet::new();
    for entry in &entries {
        if entry.id.trim().is_empty() {
            return Err("maps.ron has an entry with an empty id".into());
        }
        if !seen.insert(entry.id.as_str()) {
            return Err(format!("maps.ron has duplicate id '{}'", entry.id));
        }
        if entry.name_tr.trim().is_empty() || entry.name_en.trim().is_empty() {
            return Err(format!("maps.ron entry '{}' has an empty name", entry.id));
        }
        Key::parse(&entry.file).map_err(|e| format!("maps.ron entry '{}' has invalid file '{}': {e}", entry.id, entry.file))?;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shipped_maps_ron_and_rejects_invalid_entries() {
        let shipped = include_str!("../assets/maps.ron");
        let list = parse_catalog(shipped).expect("valid assets/maps.ron");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "world");
        assert_eq!(list[0].display_name(Lang::Tr), "Dünya");
        assert_eq!(list[0].display_name(Lang::En), "World");
        assert_eq!(list[0].file, "assets/world.map");
        assert_eq!(list[0].player, "TR");

        let multi = r#"[
            (id: "world", name_tr: "Dünya", name_en: "World", file: "assets/world.map", player: "TR"),
            (id: "turkey", name_tr: "Türkiye", name_en: "Turkey", file: "assets/turkey.map", player: "TR-06"),
        ]"#;
        assert_eq!(parse_catalog(multi).unwrap().len(), 2);

        assert!(parse_catalog("[]").is_err());
        let dup = r#"[
            (id: "a", name_tr: "A", name_en: "A", file: "assets/a.map", player: "A"),
            (id: "a", name_tr: "B", name_en: "B", file: "assets/b.map", player: "B"),
        ]"#;
        assert!(parse_catalog(dup).is_err());
        let bad_path = r#"[(id: "a", name_tr: "A", name_en: "A", file: "../evil.map", player: "A")]"#;
        assert!(parse_catalog(bad_path).is_err());
    }
}
