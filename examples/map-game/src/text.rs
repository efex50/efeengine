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
            Self::Tr => "WASD/Oklar: kaydır · Sol: seç · Sağ: taşı/saldır · Shift: çoklu · Boşluk/1-3: hız",
            Self::En => "WASD/Arrows: pan · Left: select · Right: move/attack · Shift: multi · Space/1-3: speed",
        }
    }

    pub fn difficulty_label(self, d: crate::sim::Difficulty) -> &'static str {
        match (self, d) {
            (Self::Tr, crate::sim::Difficulty::Easy) => "Kolay",
            (Self::Tr, crate::sim::Difficulty::Normal) => "Normal",
            (Self::Tr, crate::sim::Difficulty::Hard) => "Zor",
            (Self::En, crate::sim::Difficulty::Easy) => "Easy",
            (Self::En, crate::sim::Difficulty::Normal) => "Normal",
            (Self::En, crate::sim::Difficulty::Hard) => "Hard",
        }
    }

    pub fn game_title(self) -> &'static str {
        match self {
            Self::Tr => "Harita Strateji",
            Self::En => "Map Strategy",
        }
    }

    pub fn start_pick_country(self) -> &'static str {
        match self {
            Self::Tr => "Başlamak için haritada bir ülkeye tıklayın",
            Self::En => "Click a country on the map to choose it",
        }
    }

    pub fn difficulty(self) -> &'static str {
        match self {
            Self::Tr => "Zorluk",
            Self::En => "Difficulty",
        }
    }

    pub fn start_game(self) -> &'static str {
        match self {
            Self::Tr => "Başla",
            Self::En => "Start",
        }
    }

    pub fn continue_game(self) -> &'static str {
        match self {
            Self::Tr => "Devam Et",
            Self::En => "Continue",
        }
    }

    pub fn menu_button(self) -> &'static str {
        match self {
            Self::Tr => "Menü",
            Self::En => "Menu",
        }
    }

    pub fn pause_label(self, paused: bool) -> &'static str {
        match (self, paused) {
            (Self::Tr, true) => "Başlat",
            (Self::Tr, false) => "Duraklat",
            (Self::En, true) => "Play",
            (Self::En, false) => "Pause",
        }
    }

    pub fn paused_hint(self, touch: bool) -> &'static str {
        match (self, touch) {
            (Self::Tr, true) => "Duraklatıldı — Başlat veya 1/2/3'e dokunun.",
            (Self::Tr, false) => "Duraklatıldı — Boşluk veya 1-3 ile zamanı başlatın.",
            (Self::En, true) => "Paused — tap Play or 1/2/3 to start.",
            (Self::En, false) => "Paused — press Space or 1-3 to start time.",
        }
    }

    pub fn money_short(self) -> &'static str {
        match self {
            Self::Tr => "Altın",
            Self::En => "Gold",
        }
    }

    pub fn manpower_short(self) -> &'static str {
        match self {
            Self::Tr => "İG",
            Self::En => "MP",
        }
    }

    pub fn army_short(self) -> &'static str {
        match self {
            Self::Tr => "Ordu",
            Self::En => "Army",
        }
    }

    pub fn value_label(self) -> &'static str {
        match self {
            Self::Tr => "Değer",
            Self::En => "Value",
        }
    }

    pub fn troops_label(self) -> &'static str {
        match self {
            Self::Tr => "Asker",
            Self::En => "Troops",
        }
    }

    pub fn coastal_badge(self) -> &'static str {
        match self {
            Self::Tr => "Kıyı",
            Self::En => "Coastal",
        }
    }

    pub fn integration_label(self) -> &'static str {
        match self {
            Self::Tr => "Bütünleşme",
            Self::En => "Integration",
        }
    }

    pub fn recruit_title(self) -> &'static str {
        match self {
            Self::Tr => "Asker Al",
            Self::En => "Recruit",
        }
    }

    pub fn max_short(self) -> &'static str {
        match self {
            Self::Tr => "Maks",
            Self::En => "Max",
        }
    }

    pub fn move_mode_button(self, active: bool) -> &'static str {
        match (self, active) {
            (Self::Tr, true) => "Hedef Seç (İptal)",
            (Self::Tr, false) => "Taşı / Saldır",
            (Self::En, true) => "Pick Target (Cancel)",
            (Self::En, false) => "Move / Attack",
        }
    }

    pub fn move_mode_hint(self) -> &'static str {
        match self {
            Self::Tr => "Komşu veya kıyıdaki bir hedef ile dokunun/tıklayın.",
            Self::En => "Tap/click a neighbouring or reachable coastal province.",
        }
    }

    pub fn multi_selected(self, count: usize) -> String {
        match self {
            Self::Tr => format!("{count} il seçili"),
            Self::En => format!("{count} provinces selected"),
        }
    }

    pub fn move_target_button(self) -> &'static str {
        match self {
            Self::Tr => "Buraya Taşı / Saldır",
            Self::En => "Move / Attack Here",
        }
    }

    pub fn battle_status(self, attackers: u32, defenders: u32, sea: bool) -> String {
        match (self, sea) {
            (Self::Tr, true) => format!("Deniz çıkarması: {attackers} / {defenders}"),
            (Self::Tr, false) => format!("Çatışma: {attackers} / {defenders}"),
            (Self::En, true) => format!("Sea landing: {attackers} / {defenders}"),
            (Self::En, false) => format!("Battle: {attackers} / {defenders}"),
        }
    }

    pub fn relation_label(self) -> &'static str {
        match self {
            Self::Tr => "İlişki",
            Self::En => "Relation",
        }
    }

    pub fn aggression_label(self) -> &'static str {
        match self {
            Self::Tr => "Saldırganlık",
            Self::En => "Aggression",
        }
    }

    pub fn strength_label(self) -> &'static str {
        match self {
            Self::Tr => "Güç",
            Self::En => "Strength",
        }
    }

    pub fn diplomacy_status(self, at_war: bool, allied: bool, truce_date: Option<&str>) -> String {
        if at_war {
            return match self {
                Self::Tr => "Savaşta".into(),
                Self::En => "At War".into(),
            };
        }
        if allied {
            return match self {
                Self::Tr => "Savunma Müttefiki".into(),
                Self::En => "Defensive Ally".into(),
            };
        }
        if let Some(d) = truce_date {
            return match self {
                Self::Tr => format!("Ateşkes ({d})"),
                Self::En => format!("Truce ({d})"),
            };
        }
        match self {
            Self::Tr => "Barış".into(),
            Self::En => "Peace".into(),
        }
    }

    pub fn declare_war(self) -> &'static str {
        match self {
            Self::Tr => "Savaş İlan Et",
            Self::En => "Declare War",
        }
    }

    pub fn war_score_label(self, score: i32) -> String {
        match self {
            Self::Tr => format!("Savaş skoru: {score:+}"),
            Self::En => format!("War score: {score:+}"),
        }
    }

    pub fn will_accept(self, accept: bool) -> &'static str {
        match (self, accept) {
            (Self::Tr, true) => "Kabul eder",
            (Self::Tr, false) => "Reddeder",
            (Self::En, true) => "Accepts",
            (Self::En, false) => "Refuses",
        }
    }

    pub fn white_peace(self) -> &'static str {
        match self {
            Self::Tr => "Beyaz Barış",
            Self::En => "White Peace",
        }
    }

    pub fn annex_occupied_peace(self, count: usize) -> String {
        match self {
            Self::Tr => format!("İşgalleri İlhak ({count})"),
            Self::En => format!("Annex Occupied ({count})"),
        }
    }

    pub fn incoming_peace_offer(self, is_annex: bool) -> &'static str {
        match (self, is_annex) {
            (Self::Tr, true) => "Teklif: İşgalleri ilhak barışı",
            (Self::Tr, false) => "Teklif: Beyaz barış",
            (Self::En, true) => "Offer: Annex occupied peace",
            (Self::En, false) => "Offer: White peace",
        }
    }

    pub fn accept_btn(self) -> &'static str {
        match self {
            Self::Tr => "Kabul Et",
            Self::En => "Accept",
        }
    }

    pub fn reject_btn(self) -> &'static str {
        match self {
            Self::Tr => "Reddet",
            Self::En => "Reject",
        }
    }

    pub fn victory_title(self) -> &'static str {
        match self {
            Self::Tr => "Zafer!",
            Self::En => "Victory!",
        }
    }

    pub fn defeat_title(self) -> &'static str {
        match self {
            Self::Tr => "Yenilgi",
            Self::En => "Defeat",
        }
    }

    pub fn victory_body(self, share_pct: u32, provs: usize) -> String {
        match self {
            Self::Tr => format!("Dünya değerinin %{share_pct} kadarına ulaştınız ({provs} il)."),
            Self::En => format!("You reached {share_pct}% of world value ({provs} provinces)."),
        }
    }

    pub fn defeat_body(self, date: &str) -> String {
        match self {
            Self::Tr => format!("{date} tarihinde hiç iliniz kalmadı."),
            Self::En => format!("No provinces left on {date}."),
        }
    }

    pub fn continue_forever(self) -> &'static str {
        match self {
            Self::Tr => "Sonsuza Kadar Devam",
            Self::En => "Continue Forever",
        }
    }

    pub fn new_game(self) -> &'static str {
        match self {
            Self::Tr => "Yeni Oyun",
            Self::En => "New Game",
        }
    }

    pub fn msg_save_version_mismatch(self, found: u32, expected: u32) -> String {
        match self {
            Self::Tr => format!("Eski/uyumsuz kayıt sürümü (v{found}, gerekli: v{expected})."),
            Self::En => format!("Old/incompatible save version (v{found}, expected v{expected})."),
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

    pub fn msg_capitulated(self, country: &str) -> String {
        match self {
            Self::Tr => format!("{country} teslim oldu!"),
            Self::En => format!("{country} capitulated!"),
        }
    }

    pub fn msg_coalition(self, a: &str, b: &str) -> String {
        match self {
            Self::Tr => format!("{a} ve {b} savunma ittifakı kurdu."),
            Self::En => format!("{a} and {b} formed a defensive pact."),
        }
    }

    pub fn msg_autosaved(self) -> &'static str {
        match self {
            Self::Tr => "Otomatik kayıt alındı.",
            Self::En => "Autosaved.",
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

    pub fn format_date(self, d: crate::sim::GameDate) -> String {
        let months_tr = ["Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara"];
        let months_en = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let idx = (d.month.saturating_sub(1) as usize).min(11);
        let m = match self {
            Self::Tr => months_tr[idx],
            Self::En => months_en[idx],
        };
        format!("{} {m} {}", d.day, d.year)
    }

    pub fn world_share_short(self, pct: u32) -> String {
        match self {
            Self::Tr => format!("Dünya: %{pct}"),
            Self::En => format!("World: {pct}%"),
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
