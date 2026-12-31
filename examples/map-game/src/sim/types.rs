//! Core simulation enums and value types shared across simulation submodules and the UI.

use serde::{Deserialize, Serialize};

use super::diplomacy::PeaceKind;

/// Calendar year of `day == 0`.
pub const START_YEAR: u32 = 2026;
/// Days per month in a non-leap Gregorian calendar.
const MONTH_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Player-selectable difficulty (primarily AI decision quality and cadence, with small bonuses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Difficulty {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Difficulty {
    pub const ALL: [Difficulty; 3] = [Self::Easy, Self::Normal, Self::Hard];

    /// Days between think turns for each AI country.
    pub fn ai_interval_days(self) -> u32 {
        match self {
            Self::Easy => 12,
            Self::Normal => 7,
            Self::Hard => 5,
        }
    }

    /// Small AI income multiplier (percent).
    pub fn ai_income_pct(self) -> u64 {
        match self {
            Self::Easy => 80,
            Self::Normal => 100,
            Self::Hard => 110,
        }
    }

    /// Small AI combat strength multiplier (percent).
    pub fn ai_combat_pct(self) -> u64 {
        match self {
            Self::Easy => 90,
            Self::Normal => 100,
            Self::Hard => 105,
        }
    }

    /// Minimum strength ratio (`my * 100 / enemy`) for AI frontline attacks.
    pub fn ai_attack_ratio_pct(self) -> u64 {
        match self {
            Self::Easy => 160,
            Self::Normal => 135,
            Self::Hard => 122,
        }
    }

    /// Multiplier on AI war declaration probability (percent).
    pub fn ai_war_chance_mult_pct(self) -> u32 {
        match self {
            Self::Easy => 55,
            Self::Normal => 100,
            Self::Hard => 125,
        }
    }

    /// Extra percent multiplier on required strength ratio when AI considers attacking the player.
    pub fn ai_player_war_extra_ratio(self) -> u64 {
        match self {
            Self::Easy => 100,
            Self::Normal | Self::Hard => 0,
        }
    }

    /// Percent chance an AI candidate targeting the human player is allowed through.
    pub fn ai_player_war_chance_pct(self) -> u32 {
        match self {
            Self::Easy => 10,
            Self::Normal | Self::Hard => 100,
        }
    }

    /// Whether AI withdraws hopeless defending garrisons from active battles.
    pub fn ai_retreats(self) -> bool {
        !matches!(self, Self::Easy)
    }
}

/// Calendar date computed from `day` since `2026-01-01` (365-day year).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameDate {
    pub year: u32,
    /// `1..=12`.
    pub month: u8,
    /// `1..=31`.
    pub day: u8,
}

impl GameDate {
    /// Converts a zero-based simulation day count to a calendar date.
    pub fn from_day(day: u32) -> Self {
        let year = START_YEAR + day / 365;
        let mut rem = day % 365;
        for (idx, &len) in MONTH_DAYS.iter().enumerate() {
            if rem < len {
                return Self { year, month: (idx + 1) as u8, day: (rem + 1) as u8 };
            }
            rem -= len;
        }
        Self { year, month: 12, day: 31 }
    }
}

/// Campaign outcome state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GameOutcome {
    #[default]
    Playing,
    Victory,
    Defeat,
}

/// Command submitted by the player or AI — validated by identical rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimCommand {
    Recruit { country: u16, province: u16, amount: u32 },
    Move { country: u16, from: u16, to: u16, amount: u32 },
    DeclareWar { by: u16, target: u16 },
    OfferPeace { by: u16, target: u16, kind: PeaceKind },
}

/// Typed rejection error returned by [`super::SimState::apply_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimError {
    InvalidProvince(u16),
    InvalidCountry(u16),
    CountryDead(u16),
    NotOwnerOrOccupied,
    NotController,
    ZeroAmount,
    InsufficientTroops { have: u32, need: u32 },
    InsufficientFunds,
    InsufficientManpower,
    NotAdjacent,
    NotAtWar,
    SameCountry,
    AlreadyAtWar,
    TruceActive { until_day: u32 },
    Allied,
    PeaceRefused,
    NothingToAnnex,
}

/// High-level events produced during a day tick or command (used for notifications and autosave).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimEvent {
    WarDeclared { attacker: u16, defender: u16, via_alliance: bool },
    PeaceSigned { by: u16, target: u16, kind: PeaceKind, annexed: u16 },
    PeaceOffered { by: u16, target: u16, kind: PeaceKind },
    ProvinceOccupied { province: u16, attacker: u16, owner: u16 },
    ProvinceLiberated { province: u16, liberator: u16, previous_occupier: u16 },
    CountryCapitulated { country: u16 },
    CoalitionFormed { a: u16, b: u16 },
    MonthChanged { year: u32, month: u8 },
    OutcomeChanged(GameOutcome),
}
