//! Button, header, diplomacy, start-screen, help-window, and loader labels in Turkish and English.

use super::Lang;

impl Lang {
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

    pub fn auto_defense_toggle(self, on: bool, compact: bool) -> &'static str {
        match (self, on, compact) {
            (Self::Tr, true, false) => "Oto Sav: Açık",
            (Self::Tr, false, false) => "Oto Sav: Kapalı",
            (Self::Tr, true, true) => "Oto Sav: Aç",
            (Self::Tr, false, true) => "Oto Sav: Kap",
            (Self::En, true, false) => "Auto Def: On",
            (Self::En, false, false) => "Auto Def: Off",
            (Self::En, true, true) => "Auto: On",
            (Self::En, false, true) => "Auto: Off",
        }
    }

    pub fn occupied_lost_badge(self, count: usize) -> String {
        match self {
            Self::Tr => format!("İşgalde: {count}"),
            Self::En => format!("Lost: {count}"),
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

    pub fn help_button(self) -> &'static str {
        match self {
            Self::Tr => "Nasıl oynanır?",
            Self::En => "How to play?",
        }
    }

    pub fn help_title(self) -> &'static str {
        match self {
            Self::Tr => "Nasıl oynanır?",
            Self::En => "How to play?",
        }
    }

    pub fn help_lines(self) -> [&'static str; 7] {
        match self {
            Self::Tr => [
                "Kaydır: orta/sağ tuş sürükle, WASD veya tek parmak.",
                "Yakınlaş: fare tekerleği veya iki parmakla kıstır.",
                "Seç: bir ilin üstüne tıkla ya da dokun. Çoklu seçim: Shift + tık/sürükle.",
                "Taşı / saldır: sağ tıkla ya da Taşı / Saldır düğmesi.",
                "Zaman: Boşluk duraklatır, 1/2/3 hızı değiştirir.",
                "Oto Savunma: sınırları korur, kaybedilen ili geri alır.",
                "Kayıt: F5 kaydet, F9 yükle · Menü'den tekrar açabilirsin.",
            ],
            Self::En => [
                "Pan: drag middle/right mouse, WASD, or one finger.",
                "Zoom: mouse wheel or two-finger pinch.",
                "Select: click/tap a province. Multi: Shift + click/drag.",
                "Move / attack: right-click or use Move / Attack button.",
                "Time: Space pauses, 1/2/3 changes speed.",
                "Auto Defence: guards borders and retakes lost provinces.",
                "Save: F5 save, F9 load · Reopen anytime from Menu.",
            ],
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

    pub fn recruit_on_border(self, country_name: &str, prov_count: usize) -> String {
        match self {
            Self::Tr => format!("{country_name} sınırında asker al ({prov_count})"),
            Self::En => format!("Recruit on {country_name} border ({prov_count})"),
        }
    }

    pub fn attack_along_front(self, count: usize) -> String {
        match self {
            Self::Tr => format!("Cephede saldır ({count})"),
            Self::En => format!("Attack along front ({count})"),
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
}
