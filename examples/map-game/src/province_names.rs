//! Turkish province names of the world map (`assets/names_tr.ron`, written by the map baker).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::text::Lang;

/// Province id -> Turkish name, only where it differs from the name in the map.
fn turkish_names() -> &'static HashMap<String, String> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| ron::from_str(include_str!("../assets/names_tr.ron")).expect("assets/names_tr.ron is written by the baker"))
}

/// The province's name in `lang`; the map's own name when there is no translation.
pub fn province_display_name<'a>(lang: Lang, id: &str, map_name: &'a str) -> &'a str {
    match lang {
        Lang::Tr => turkish_names().get(id).map_or(map_name, String::as_str),
        Lang::En => map_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_names_load_and_fall_back() {
        assert!(turkish_names().len() > 500);
        assert_eq!(province_display_name(Lang::Tr, "PS-GZZ", "Gaza Strip"), "Gazze");
        assert_eq!(province_display_name(Lang::En, "PS-GZZ", "Gaza Strip"), "Gaza Strip");
        assert_eq!(province_display_name(Lang::Tr, "no such id", "Somewhere"), "Somewhere");
    }
}
