//! Every word the game shows, in English and Turkish.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Tr,
}

/// The words of one language.
pub struct Words {
    pub title: &'static str,
    pub play: &'static str,
    pub sound_on: &'static str,
    pub sound_off: &'static str,
    pub how: &'static str,
    /// The same on a touch device.
    pub how_touch: &'static str,
    pub paused: &'static str,
    pub resume: &'static str,
    pub main_menu: &'static str,
    pub pause: &'static str,
    pub score: &'static str,
    pub best: &'static str,
    pub round: &'static str,
    pub coins: &'static str,
}

const EN: Words = Words {
    title: "Coin Dash 3D",
    play: "Play",
    sound_on: "Sound: On",
    sound_off: "Sound: Off",
    how: "Move: WASD, arrows, stick or drag",
    how_touch: "Drag your thumb to move",
    paused: "Paused",
    resume: "Resume",
    main_menu: "Main menu",
    pause: "Pause",
    score: "Score",
    best: "Best",
    round: "Round",
    coins: "Coins left",
};

const TR: Words = Words {
    title: "Coin Dash 3D",
    play: "Oyna",
    sound_on: "Ses: Açık",
    sound_off: "Ses: Kapalı",
    how: "Yürü: WASD, oklar, kol veya sürükle",
    how_touch: "Yürümek için parmağını sürükle",
    paused: "Duraklatıldı",
    resume: "Devam et",
    main_menu: "Ana menü",
    pause: "Duraklat",
    score: "Puan",
    best: "Rekor",
    round: "Tur",
    coins: "Kalan altın",
};

impl Lang {
    /// From a language tag or locale name: `tr-TR`, `tr_TR.UTF-8`.
    pub fn from_tag(tag: &str) -> Self {
        if tag.to_ascii_lowercase().starts_with("tr") { Self::Tr } else { Self::En }
    }

    /// The browser's or the system's language.
    pub fn from_host() -> Self {
        #[cfg(target_arch = "wasm32")]
        let tag = web_sys::window().and_then(|w| w.navigator().language());
        #[cfg(not(target_arch = "wasm32"))]
        let tag = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
        tag.map_or(Self::En, |t| Self::from_tag(&t))
    }

    pub fn words(self) -> &'static Words {
        match self {
            Self::En => &EN,
            Self::Tr => &TR,
        }
    }
}
