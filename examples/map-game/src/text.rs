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

    pub fn quick_save(self) -> &'static str {
        match self {
            Self::Tr => "Kaydet [F5]",
            Self::En => "Save [F5]",
        }
    }

    pub fn quick_load(self) -> &'static str {
        match self {
            Self::Tr => "Yükle [F9]",
            Self::En => "Load [F9]",
        }
    }

    pub fn attack_occupy(self) -> &'static str {
        match self {
            Self::Tr => "Saldır / İşgal [O]",
            Self::En => "Attack / Occupy [O]",
        }
    }

    pub fn liberate(self) -> &'static str {
        match self {
            Self::Tr => "Kurtar [L]",
            Self::En => "Liberate [L]",
        }
    }

    pub fn annex(self) -> &'static str {
        match self {
            Self::Tr => "İlhak et [X]",
            Self::En => "Annex [X]",
        }
    }

    pub fn make_peace(self, count: usize) -> String {
        match self {
            Self::Tr => format!("Barış yap ({count}) [P]"),
            Self::En => format!("Make peace ({count}) [P]"),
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

    pub fn hint_unreachable(self) -> &'static str {
        match self {
            Self::Tr => "Ulaşılamıyor: sahip olduğunuz veya işgal ettiğiniz bir ile komşu değil.",
            Self::En => "Unreachable: not adjacent to a province you own or occupy.",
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

    pub fn msg_saved(self) -> &'static str {
        match self {
            Self::Tr => "Hızlı kayıt yapıldı (F5).",
            Self::En => "Quick saved (F5).",
        }
    }

    pub fn msg_save_failed(self, err: &str) -> String {
        match self {
            Self::Tr => format!("Kayıt başarısız: {err}"),
            Self::En => format!("Save failed: {err}"),
        }
    }

    pub fn msg_loaded(self, warnings: usize) -> String {
        match (self, warnings) {
            (Self::Tr, 0) => "Kayıt yüklendi (F9).".into(),
            (Self::Tr, n) => format!("Kayıt yüklendi ({n} bilinmeyen kayıt atlandı)."),
            (Self::En, 0) => "Save loaded (F9).".into(),
            (Self::En, n) => format!("Save loaded ({n} unknown entry/entries skipped)."),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_is_default_and_toggles() {
        assert_eq!(Lang::default(), Lang::Tr);
        assert_eq!(Lang::Tr.toggle(), Lang::En);
        assert_eq!(Lang::En.toggle(), Lang::Tr);
        assert!(Lang::Tr.hint_unreachable().contains('ğ'));
        assert!(Lang::Tr.attack_occupy().contains('ş'));
        assert!(Lang::Tr.annex().contains('İ'));
    }

    #[test]
    fn area_formatting_groups_thousands() {
        assert_eq!(format_area(0.0), "0 km²");
        assert_eq!(format_area(999.4), "999 km²");
        assert_eq!(format_area(1000.0), "1 000 km²");
        assert_eq!(format_area(783_562.2), "783 562 km²");
    }
}
