//! Player-facing Turkish and English text table (Turkish by default).

/// UI language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Tr,
    En,
}

impl Lang {
    /// Switches between Turkish and English.
    pub fn toggle(self) -> Self {
        match self {
            Self::Tr => Self::En,
            Self::En => Self::Tr,
        }
    }

    /// Short code shown on the language button.
    pub fn code(self) -> &'static str {
        match self {
            Self::Tr => "TR",
            Self::En => "EN",
        }
    }

    pub fn provinces(self) -> &'static str {
        match self {
            Self::Tr => "İl",
            Self::En => "Provinces",
        }
    }

    pub fn area(self) -> &'static str {
        match self {
            Self::Tr => "Alan",
            Self::En => "Area",
        }
    }

    pub fn occupied(self) -> &'static str {
        match self {
            Self::Tr => "İşgal",
            Self::En => "Occupied",
        }
    }

    pub fn owner(self) -> &'static str {
        match self {
            Self::Tr => "Sahip",
            Self::En => "Owner",
        }
    }

    pub fn occupier(self) -> &'static str {
        match self {
            Self::Tr => "İşgalci",
            Self::En => "Occupier",
        }
    }

    pub fn none(self) -> &'static str {
        match self {
            Self::Tr => "Yok",
            Self::En => "None",
        }
    }

    pub fn neighbours(self) -> &'static str {
        match self {
            Self::Tr => "Komşu",
            Self::En => "Neighbours",
        }
    }

    pub fn quick_save(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Kaydet",
            (Self::Tr, false) => "Kaydet [F5]",
            (Self::En, true) => "Save",
            (Self::En, false) => "Save [F5]",
        }
    }

    pub fn quick_load(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Yükle",
            (Self::Tr, false) => "Yükle [F9]",
            (Self::En, true) => "Load",
            (Self::En, false) => "Load [F9]",
        }
    }

    pub fn attack_occupy(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Saldır / İşgal",
            (Self::Tr, false) => "Saldır / İşgal [O]",
            (Self::En, true) => "Attack / Occupy",
            (Self::En, false) => "Attack / Occupy [O]",
        }
    }

    pub fn liberate(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Kurtar",
            (Self::Tr, false) => "Kurtar [L]",
            (Self::En, true) => "Liberate",
            (Self::En, false) => "Liberate [L]",
        }
    }

    pub fn annex(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "İlhak et",
            (Self::Tr, false) => "İlhak et [X]",
            (Self::En, true) => "Annex",
            (Self::En, false) => "Annex [X]",
        }
    }

    pub fn make_peace(self, count: usize, touch: bool) -> String {
        match (self, touch) {
            (Self::Tr, true) => format!("Barış yap ({count})"),
            (Self::Tr, false) => format!("Barış yap ({count}) [P]"),
            (Self::En, true) => format!("Make peace ({count})"),
            (Self::En, false) => format!("Make peace ({count}) [P]"),
        }
    }

    pub fn play_as_country(self) -> &'static str {
        match self {
            Self::Tr => "Bu ülke olarak oyna",
            Self::En => "Play as this country",
        }
    }

    pub fn close(self) -> &'static str {
        match self {
            Self::Tr => "Kapat",
            Self::En => "Close",
        }
    }

    pub fn maps_button(self) -> &'static str {
        match self {
            Self::Tr => "Haritalar",
            Self::En => "Maps",
        }
    }

    pub fn select_map_title(self) -> &'static str {
        match self {
            Self::Tr => "Harita Seçin",
            Self::En => "Select a Map",
        }
    }

    pub fn loading_catalog(self) -> &'static str {
        match self {
            Self::Tr => "Harita listesi yükleniyor...",
            Self::En => "Loading map list...",
        }
    }

    pub fn loading_map(self, name: &str) -> String {
        match self {
            Self::Tr => format!("{name} haritası yükleniyor..."),
            Self::En => format!("Loading {name} map..."),
        }
    }

    pub fn map_load_error_title(self) -> &'static str {
        match self {
            Self::Tr => "Harita yüklenemedi",
            Self::En => "Failed to load map",
        }
    }

    pub fn retry(self) -> &'static str {
        match self {
            Self::Tr => "Tekrar dene",
            Self::En => "Retry",
        }
    }

    pub fn back_to_maps(self) -> &'static str {
        match self {
            Self::Tr => "Harita seçimine dön",
            Self::En => "Back to map list",
        }
    }

    pub fn hint_unreachable(self) -> &'static str {
        match self {
            Self::Tr => "Ulaşılamıyor: kontrol ettiğiniz bir ile komşu değil.",
            Self::En => "Unreachable: not adjacent to a province you control.",
        }
    }

    pub fn hint_already_owned(self) -> &'static str {
        match self {
            Self::Tr => "Bu il zaten size ait.",
            Self::En => "You already own this province.",
        }
    }

    pub fn hint_already_occupied(self) -> &'static str {
        match self {
            Self::Tr => "Bu il zaten sizin işgalinizde.",
            Self::En => "You already occupy this province.",
        }
    }

    pub fn hint_will_liberate(self) -> &'static str {
        match self {
            Self::Tr => "Kendi işgal altındaki iliniz: saldırı bu ili kurtarır.",
            Self::En => "Your occupied province: attacking liberates it.",
        }
    }

    pub fn hint_not_occupied(self) -> &'static str {
        match self {
            Self::Tr => "Bu il işgal altında değil.",
            Self::En => "This province is not occupied.",
        }
    }

    pub fn hint_cannot_liberate(self) -> &'static str {
        match self {
            Self::Tr => "Yalnızca kendi ilinizi veya işgal ettiğiniz bir ili kurtarabilirsiniz.",
            Self::En => "You can only liberate your own province or one you occupy.",
        }
    }

    pub fn hint_not_occupier(self) -> &'static str {
        match self {
            Self::Tr => "Yalnızca işgal ettiğiniz bir ili ilhak edebilirsiniz.",
            Self::En => "You can only annex a province you occupy.",
        }
    }

    pub fn hint_nothing_to_annex(self) -> &'static str {
        match self {
            Self::Tr => "Bu ülkeden işgal ettiğiniz il yok.",
            Self::En => "You occupy no provinces of this country.",
        }
    }

    pub fn hint_same_country(self) -> &'static str {
        match self {
            Self::Tr => "Zaten bu ülke olarak oynuyorsunuz.",
            Self::En => "Already playing as this country.",
        }
    }

    pub fn msg_occupied(self, prov: &str) -> String {
        match self {
            Self::Tr => format!("{prov} işgal edildi."),
            Self::En => format!("Occupied {prov}."),
        }
    }

    pub fn msg_liberated(self, prov: &str) -> String {
        match self {
            Self::Tr => format!("{prov} kurtarıldı."),
            Self::En => format!("Liberated {prov}."),
        }
    }

    pub fn msg_annexed(self, prov: &str) -> String {
        match self {
            Self::Tr => format!("{prov} ilhak edildi."),
            Self::En => format!("Annexed {prov}."),
        }
    }

    pub fn msg_peace(self, country: &str, count: usize) -> String {
        match self {
            Self::Tr => format!("{country} ile barış yapıldı: {count} il ilhak edildi."),
            Self::En => format!("Peace with {country}: annexed {count} province(s)."),
        }
    }

    pub fn msg_playing_as(self, country: &str) -> String {
        match self {
            Self::Tr => format!("Artık {country} olarak oynuyorsunuz."),
            Self::En => format!("Now playing as {country}."),
        }
    }

    pub fn msg_saved(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Hızlı kayıt yapıldı.",
            (Self::Tr, false) => "Hızlı kayıt yapıldı (F5).",
            (Self::En, true) => "Quick saved.",
            (Self::En, false) => "Quick saved (F5).",
        }
    }

    pub fn msg_save_failed(self, err: &str) -> String {
        match self {
            Self::Tr => format!("Kayıt başarısız: {err}"),
            Self::En => format!("Save failed: {err}"),
        }
    }

    pub fn msg_loaded(self, warnings: usize, touch: bool) -> String {
        match (self, warnings, touch) {
            (Self::Tr, 0, true) => "Kayıt yüklendi.".into(),
            (Self::Tr, 0, false) => "Kayıt yüklendi (F9).".into(),
            (Self::Tr, n, _) => format!("Kayıt yüklendi ({n} bilinmeyen kayıt atlandı)."),
            (Self::En, 0, true) => "Save loaded.".into(),
            (Self::En, 0, false) => "Save loaded (F9).".into(),
            (Self::En, n, _) => format!("Save loaded ({n} unknown entry/entries skipped)."),
        }
    }

    pub fn msg_save_map_mismatch(self, saved: &str, current: &str) -> String {
        match self {
            Self::Tr => format!("Bu kayıt başka bir haritaya ait ({saved}; açık harita: {current})."),
            Self::En => format!("This save belongs to another map ({saved}; current map: {current})."),
        }
    }

    pub fn msg_no_save(self) -> &'static str {
        match self {
            Self::Tr => "Kayıt bulunamadı.",
            Self::En => "No save found.",
        }
    }

    pub fn msg_storage_unavailable(self) -> &'static str {
        match self {
            Self::Tr => "Depolama henüz hazır değil.",
            Self::En => "Storage is not ready.",
        }
    }

    pub fn msg_load_failed(self, err: &str) -> String {
        match self {
            Self::Tr => format!("Yükleme başarısız: {err}"),
            Self::En => format!("Load failed: {err}"),
        }
    }

    pub fn msg_demo_fallback(self) -> &'static str {
        match self {
            Self::Tr => "assets/world.map bulunamadı: örnek harita açıldı.",
            Self::En => "assets/world.map not found: using demo map.",
        }
    }

    pub fn controls_hint(self) -> &'static str {
        match self {
            Self::Tr => "WASD/Oklar: kaydır · Sağ/Orta sürükle · Tekerlek: yakınlaştır",
            Self::En => "WASD/Arrows: pan · Right/Mid drag · Wheel: zoom",
        }
    }
}

/// Formats an area in km² with thin-space thousands grouping (e.g. `12 345 km²`).
pub fn format_area(area_km2: f32) -> String {
    let rounded = area_km2.max(0.0).round() as u64;
    let digits = rounded.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 4);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out.push_str(" km²");
    out
}

/// Formats byte progress for the loading screen.
pub fn format_progress(loaded: u64, total: Option<u64>) -> String {
    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    match total {
        Some(t) if t > 0 => {
            let pct = ((loaded as f64 / t as f64) * 100.0).clamp(0.0, 100.0);
            format!("{:.1} / {:.1} MB ({:.0}%)", mb(loaded), mb(t), pct)
        }
        _ => format!("{:.1} MB", mb(loaded)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_is_default_and_toggles() {
        assert_eq!(Lang::default(), Lang::Tr);
        assert_eq!(Lang::Tr.toggle(), Lang::En);
        assert_eq!(Lang::En.toggle(), Lang::Tr);
        assert!(Lang::Tr.hint_unreachable().contains('ğ'));
        assert!(Lang::Tr.attack_occupy(false).contains('ş'));
        assert!(Lang::Tr.attack_occupy(false).contains("[O]"));
        assert!(!Lang::Tr.attack_occupy(true).contains("[O]"));
        assert!(Lang::Tr.annex(false).contains('İ'));
        assert!(!Lang::Tr.quick_save(true).contains("[F5]"));
        assert!(Lang::Tr.quick_save(false).contains("[F5]"));
    }

    #[test]
    fn area_formatting_groups_thousands() {
        assert_eq!(format_area(0.0), "0 km²");
        assert_eq!(format_area(999.4), "999 km²");
        assert_eq!(format_area(1000.0), "1 000 km²");
        assert_eq!(format_area(783_562.2), "783 562 km²");
    }

    #[test]
    fn progress_formatting_shows_percent_when_total_known() {
        assert_eq!(format_progress(5 * 1024 * 1024, Some(10 * 1024 * 1024)), "5.0 / 10.0 MB (50%)");
        assert_eq!(format_progress(2 * 1024 * 1024, None), "2.0 MB");
    }
}
