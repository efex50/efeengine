//! Player-facing Turkish and English text table (Turkish by default).

mod events;
mod ui;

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

    pub fn close(self) -> &'static str {
        match self {
            Self::Tr => "Kapat",
            Self::En => "Close",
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

    #[test]
    fn grouped_notifications_and_help_lines_match_contract() {
        assert_eq!(Lang::Tr.msg_provs_lost_group(&["Gaziantep", "Şırnak", "Kilis"], 3), "3 il kaybedildi: Gaziantep, Şırnak, Kilis");
        assert_eq!(Lang::Tr.msg_provs_lost_group(&["Gaziantep", "Şırnak", "Kilis"], 5), "5 il kaybedildi: Gaziantep, Şırnak, Kilis (+2)");
        assert_eq!(Lang::En.msg_provs_lost_group(&["Rome", "Milan"], 2), "Lost 2 provinces: Rome, Milan");
        assert_eq!(Lang::Tr.msg_provs_lost_group(&["Ankara"], 1), "Ankara kaybedildi.");
        assert_eq!(Lang::Tr.help_lines().len(), 7);
        assert_eq!(Lang::En.help_lines().len(), 7);
    }
}
