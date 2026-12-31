//! Event, notification, toast, hint, and simulation error messages in Turkish and English.

use super::Lang;

fn format_group_list(names: &[&str], total: usize) -> String {
    let joined = names.join(", ");
    if total > names.len() { format!("{joined} (+{})", total - names.len()) } else { joined }
}

impl Lang {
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

    pub fn msg_save_version_mismatch(self, found: u32, expected: u32) -> String {
        match self {
            Self::Tr => format!("Eski/uyumsuz kayıt sürümü (v{found}, gerekli: v{expected})."),
            Self::En => format!("Old/incompatible save version (v{found}, expected v{expected})."),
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

    pub fn msg_war_declared_ev(self, a: &str, b: &str, ally: bool) -> String {
        match (self, ally) {
            (Self::Tr, true) => format!("{a}, ittifak gereği {b} ile savaşa girdi."),
            (Self::Tr, false) => format!("{a}, {b} ülkesine savaş ilan etti."),
            (Self::En, true) => format!("{a} joined the war against {b} (alliance)."),
            (Self::En, false) => format!("{a} declared war on {b}."),
        }
    }

    pub fn msg_peace_signed_ev(self, a: &str, b: &str, annexed: u16) -> String {
        match (self, annexed) {
            (Self::Tr, 0) => format!("{a} ve {b} beyaz barış imzaladı."),
            (Self::Tr, n) => format!("{a} - {b} barışı: {n} il ilhak edildi."),
            (Self::En, 0) => format!("{a} and {b} signed white peace."),
            (Self::En, n) => format!("Peace {a} - {b}: {n} province(s) annexed."),
        }
    }

    pub fn msg_peace_offered_ev(self, by: &str) -> String {
        match self {
            Self::Tr => format!("{by} barış teklif ediyor (ülke panelinden yanıtlayın)."),
            Self::En => format!("{by} offers peace (respond in country panel)."),
        }
    }

    pub fn msg_prov_won(self, prov: &str) -> String {
        match self {
            Self::Tr => format!("{prov} ele geçirildi."),
            Self::En => format!("Captured {prov}."),
        }
    }

    pub fn msg_prov_lost(self, prov: &str) -> String {
        match self {
            Self::Tr => format!("{prov} kaybedildi."),
            Self::En => format!("Lost {prov}."),
        }
    }

    pub fn msg_provs_won_group(self, names: &[&str], total: usize) -> String {
        if total == 1
            && let Some(first) = names.first()
        {
            return self.msg_prov_won(first);
        }
        let list = format_group_list(names, total);
        match self {
            Self::Tr => format!("{total} il ele geçirildi: {list}"),
            Self::En => format!("Captured {total} provinces: {list}"),
        }
    }

    pub fn msg_provs_lost_group(self, names: &[&str], total: usize) -> String {
        if total == 1
            && let Some(first) = names.first()
        {
            return self.msg_prov_lost(first);
        }
        let list = format_group_list(names, total);
        match self {
            Self::Tr => format!("{total} il kaybedildi: {list}"),
            Self::En => format!("Lost {total} provinces: {list}"),
        }
    }

    pub fn msg_capitulated(self, country: &str) -> String {
        match self {
            Self::Tr => format!("{country} teslim oldu!"),
            Self::En => format!("{country} capitulated!"),
        }
    }

    pub fn msg_capitulated_group(self, names: &[&str], total: usize) -> String {
        if total == 1
            && let Some(first) = names.first()
        {
            return self.msg_capitulated(first);
        }
        let list = format_group_list(names, total);
        match self {
            Self::Tr => format!("{total} ülke teslim oldu: {list}"),
            Self::En => format!("{total} countries capitulated: {list}"),
        }
    }

    pub fn msg_coalition(self, a: &str, b: &str) -> String {
        match self {
            Self::Tr => format!("{a} ve {b} savunma ittifakı kurdu."),
            Self::En => format!("{a} and {b} formed a defensive pact."),
        }
    }

    pub fn msg_border_recruited(self, troops: u32, provinces: usize) -> String {
        match self {
            Self::Tr => format!("{provinces} sınır ilinde +{troops} asker alındı."),
            Self::En => format!("Recruited +{troops} troops across {provinces} border province(s)."),
        }
    }

    pub fn msg_front_attacked(self, troops: u32, attacks: usize) -> String {
        match self {
            Self::Tr => format!("{attacks} cephe saldırısı başlatıldı ({troops} asker)."),
            Self::En => format!("Launched {attacks} front attack(s) ({troops} troops)."),
        }
    }

    pub fn msg_no_border_provinces(self) -> &'static str {
        match self {
            Self::Tr => "Bu ülkeye komşu uygun iliniz yok.",
            Self::En => "No eligible provinces border this country.",
        }
    }

    pub fn msg_no_front_attacks(self) -> &'static str {
        match self {
            Self::Tr => "Açıkça üstün olduğunuz bir cephe hattı yok.",
            Self::En => "No front stack has a clear advantage to attack.",
        }
    }

    pub fn msg_autosaved(self) -> &'static str {
        match self {
            Self::Tr => "Otomatik kayıt alındı.",
            Self::En => "Autosaved.",
        }
    }

    pub fn autosave_short(self) -> &'static str {
        match self {
            Self::Tr => "Otomatik kayıt alındı",
            Self::En => "Autosaved",
        }
    }

    pub fn sim_error_text(self, err: &crate::sim::SimError) -> &'static str {
        use crate::sim::SimError::*;
        match (self, err) {
            (Self::Tr, NotOwnerOrOccupied) => "Yalnızca kendi işgal edilmemiş ilinizde asker alabilirsiniz.",
            (Self::Tr, NotController) => "Bu il sizin kontrolünüzde değil.",
            (Self::Tr, InsufficientTroops { .. }) => "Yeterli asker yok.",
            (Self::Tr, InsufficientFunds) => "Yeterli altın yok.",
            (Self::Tr, InsufficientManpower) => "Yeterli insan gücü yok.",
            (Self::Tr, NotAdjacent) => "Hedef komşu veya kıyı menzilinde değil.",
            (Self::Tr, NotAtWar) => "Saldırmak için önce savaş ilan edin.",
            (Self::Tr, AlreadyAtWar) => "Zaten savaştasınız.",
            (Self::Tr, TruceActive { .. }) => "Ateşkes sürüyor.",
            (Self::Tr, Allied) => "Müttefikinize savaş ilan edemezsiniz.",
            (Self::Tr, PeaceRefused) => "Karşı taraf barış teklifini reddetti.",
            (Self::Tr, NothingToAnnex) => "İlhak edilecek işgal ili yok.",
            (Self::Tr, ZeroAmount) => "Miktar sıfır olamaz.",
            (Self::Tr, SameCountry) => "Aynı ülke.",
            (Self::Tr, CountryDead(_)) => "Ülke artık mevcut değil.",
            (Self::Tr, InvalidProvince(_) | InvalidCountry(_)) => "Geçersiz hedef.",
            (Self::En, NotOwnerOrOccupied) => "You can only recruit in an owned unoccupied province.",
            (Self::En, NotController) => "You do not control this province.",
            (Self::En, InsufficientTroops { .. }) => "Not enough troops.",
            (Self::En, InsufficientFunds) => "Not enough gold.",
            (Self::En, InsufficientManpower) => "Not enough manpower.",
            (Self::En, NotAdjacent) => "Target is not adjacent or in sea range.",
            (Self::En, NotAtWar) => "Declare war before attacking.",
            (Self::En, AlreadyAtWar) => "Already at war.",
            (Self::En, TruceActive { .. }) => "A truce is active.",
            (Self::En, Allied) => "Cannot declare war on an ally.",
            (Self::En, PeaceRefused) => "Enemy refused the peace offer.",
            (Self::En, NothingToAnnex) => "No occupied provinces to annex.",
            (Self::En, ZeroAmount) => "Amount cannot be zero.",
            (Self::En, SameCountry) => "Same country.",
            (Self::En, CountryDead(_)) => "Country no longer exists.",
            (Self::En, InvalidProvince(_) | InvalidCountry(_)) => "Invalid target.",
        }
    }
}
