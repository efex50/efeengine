//! Classic CS 1.6 weapon specifications, economy, recoil, and equipment data.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WeaponId {
    Knife = 0,
    Glock18 = 1,
    Usp = 2,
    Deagle = 3,
    Mp5 = 4,
    Ak47 = 5,
    M4a1 = 6,
    Awp = 7,
    HeGrenade = 8,
    Flashbang = 9,
    SmokeGrenade = 10,
    C4 = 11,
}

impl WeaponId {
    pub const ALL: [WeaponId; 12] = [
        Self::Knife,
        Self::Glock18,
        Self::Usp,
        Self::Deagle,
        Self::Mp5,
        Self::Ak47,
        Self::M4a1,
        Self::Awp,
        Self::HeGrenade,
        Self::Flashbang,
        Self::SmokeGrenade,
        Self::C4,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Knife,
            1 => Self::Glock18,
            2 => Self::Usp,
            3 => Self::Deagle,
            4 => Self::Mp5,
            5 => Self::Ak47,
            6 => Self::M4a1,
            7 => Self::Awp,
            8 => Self::HeGrenade,
            9 => Self::Flashbang,
            10 => Self::SmokeGrenade,
            11 => Self::C4,
            _ => Self::Knife,
        }
    }

    pub fn spec(self) -> &'static WeaponSpec {
        &SPECS[self as usize]
    }

    pub fn slot(self) -> WeaponSlot {
        self.spec().slot
    }

    pub fn is_grenade(self) -> bool {
        matches!(self, Self::HeGrenade | Self::Flashbang | Self::SmokeGrenade)
    }

    pub fn is_gun(self) -> bool {
        matches!(
            self,
            Self::Glock18 | Self::Usp | Self::Deagle | Self::Mp5 | Self::Ak47 | Self::M4a1 | Self::Awp
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WeaponSlot {
    Primary = 1,
    Secondary = 2,
    Melee = 3,
    Grenade = 4,
    Bomb = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BuyItem {
    None = 0,
    Glock18 = 1,
    Usp = 2,
    Deagle = 3,
    Mp5 = 4,
    Ak47 = 5,
    M4a1 = 6,
    Awp = 7,
    Kevlar = 8,
    KevlarHelmet = 9,
    DefuseKit = 10,
    HeGrenade = 11,
    Flashbang = 12,
    SmokeGrenade = 13,
    PrimaryAmmo = 14,
}

impl BuyItem {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Glock18,
            2 => Self::Usp,
            3 => Self::Deagle,
            4 => Self::Mp5,
            5 => Self::Ak47,
            6 => Self::M4a1,
            7 => Self::Awp,
            8 => Self::Kevlar,
            9 => Self::KevlarHelmet,
            10 => Self::DefuseKit,
            11 => Self::HeGrenade,
            12 => Self::Flashbang,
            13 => Self::SmokeGrenade,
            14 => Self::PrimaryAmmo,
            _ => Self::None,
        }
    }

    pub fn price(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Glock18 => 400,
            Self::Usp => 500,
            Self::Deagle => 650,
            Self::Mp5 => 1500,
            Self::Ak47 => 2500,
            Self::M4a1 => 3100,
            Self::Awp => 4750,
            Self::Kevlar => 650,
            Self::KevlarHelmet => 1000,
            Self::DefuseKit => 400,
            Self::HeGrenade => 300,
            Self::Flashbang => 200,
            Self::SmokeGrenade => 300,
            Self::PrimaryAmmo => 60,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Glock18 => "Glock-18",
            Self::Usp => "USP .45",
            Self::Deagle => "Desert Eagle",
            Self::Mp5 => "MP5 Navy",
            Self::Ak47 => "AK-47",
            Self::M4a1 => "M4A1",
            Self::Awp => "AWP",
            Self::Kevlar => "Kevlar Vest",
            Self::KevlarHelmet => "Kevlar + Helmet",
            Self::DefuseKit => "Defuse Kit",
            Self::HeGrenade => "HE Grenade",
            Self::Flashbang => "Flashbang",
            Self::SmokeGrenade => "Smoke Grenade",
            Self::PrimaryAmmo => "Ammo Refill",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WeaponSpec {
    pub id: WeaponId,
    pub name: &'static str,
    pub short_name: &'static str,
    pub slot: WeaponSlot,
    pub price: u32,
    pub kill_reward: u32,
    pub damage: f32,
    pub armor_ratio: f32,
    pub headshot_mult: f32,
    pub range: f32,
    /// Minimum ticks between shots at 60Hz.
    pub fire_interval_ticks: u16,
    pub automatic: bool,
    pub mag_size: u16,
    pub max_reserve: u16,
    pub reload_ticks: u16,
    /// Player max ground speed in m/s while holding this weapon.
    pub move_speed: f32,
    /// Base spread in radians when standing still.
    pub base_spread: f32,
    /// Extra spread per m/s of horizontal movement.
    pub move_spread: f32,
    /// Vertical recoil kick in radians per shot.
    pub recoil_pitch: f32,
    /// Horizontal recoil variance in radians per shot.
    pub recoil_yaw: f32,
    /// Penetration power through thin wood/doors (0.0 = none, 1.0 = full).
    pub wall_penetration: f32,
    /// Can toggle scope zoom with right-click.
    pub has_scope: bool,
}

/// 60Hz tick rate constants.
pub const TICK_RATE: f32 = 60.0;

pub const SPECS: [WeaponSpec; 12] = [
    // Knife: fast melee, high speed (250 u/s ~ 6.25 m/s)
    WeaponSpec {
        id: WeaponId::Knife,
        name: "Knife",
        short_name: "KNIFE",
        slot: WeaponSlot::Melee,
        price: 0,
        kill_reward: 1500,
        damage: 45.0,
        armor_ratio: 0.85,
        headshot_mult: 1.5,
        range: 2.3,
        fire_interval_ticks: 26,
        automatic: true,
        mag_size: 0,
        max_reserve: 0,
        reload_ticks: 0,
        move_speed: 6.25,
        base_spread: 0.0,
        move_spread: 0.0,
        recoil_pitch: 0.0,
        recoil_yaw: 0.0,
        wall_penetration: 0.0,
        has_scope: false,
    },
    // Glock-18
    WeaponSpec {
        id: WeaponId::Glock18,
        name: "Glock-18",
        short_name: "GLOCK",
        slot: WeaponSlot::Secondary,
        price: 400,
        kill_reward: 300,
        damage: 25.0,
        armor_ratio: 0.52,
        headshot_mult: 4.0,
        range: 90.0,
        fire_interval_ticks: 10,
        automatic: false,
        mag_size: 20,
        max_reserve: 120,
        reload_ticks: 132,
        move_speed: 6.1,
        base_spread: 0.008,
        move_spread: 0.005,
        recoil_pitch: 0.018,
        recoil_yaw: 0.007,
        wall_penetration: 0.25,
        has_scope: false,
    },
    // USP .45
    WeaponSpec {
        id: WeaponId::Usp,
        name: "USP .45",
        short_name: "USP",
        slot: WeaponSlot::Secondary,
        price: 500,
        kill_reward: 300,
        damage: 34.0,
        armor_ratio: 0.54,
        headshot_mult: 4.0,
        range: 95.0,
        fire_interval_ticks: 11,
        automatic: false,
        mag_size: 12,
        max_reserve: 100,
        reload_ticks: 150,
        move_speed: 6.1,
        base_spread: 0.005,
        move_spread: 0.0045,
        recoil_pitch: 0.022,
        recoil_yaw: 0.006,
        wall_penetration: 0.30,
        has_scope: false,
    },
    // Desert Eagle
    WeaponSpec {
        id: WeaponId::Deagle,
        name: "Desert Eagle",
        short_name: "DEAGLE",
        slot: WeaponSlot::Secondary,
        price: 650,
        kill_reward: 300,
        damage: 54.0,
        armor_ratio: 0.78,
        headshot_mult: 4.0,
        range: 110.0,
        fire_interval_ticks: 17,
        automatic: false,
        mag_size: 7,
        max_reserve: 35,
        reload_ticks: 132,
        move_speed: 6.0,
        base_spread: 0.006,
        move_spread: 0.009,
        recoil_pitch: 0.052,
        recoil_yaw: 0.014,
        wall_penetration: 0.72,
        has_scope: false,
    },
    // MP5 Navy
    WeaponSpec {
        id: WeaponId::Mp5,
        name: "MP5 Navy",
        short_name: "MP5",
        slot: WeaponSlot::Primary,
        price: 1500,
        kill_reward: 600,
        damage: 26.0,
        armor_ratio: 0.55,
        headshot_mult: 4.0,
        range: 85.0,
        fire_interval_ticks: 5,
        automatic: true,
        mag_size: 30,
        max_reserve: 120,
        reload_ticks: 156,
        move_speed: 6.0,
        base_spread: 0.011,
        move_spread: 0.004,
        recoil_pitch: 0.015,
        recoil_yaw: 0.010,
        wall_penetration: 0.35,
        has_scope: false,
    },
    // AK-47: iconic 1-tap headshot even through helmet
    WeaponSpec {
        id: WeaponId::Ak47,
        name: "AK-47",
        short_name: "AK-47",
        slot: WeaponSlot::Primary,
        price: 2500,
        kill_reward: 300,
        damage: 36.0,
        armor_ratio: 0.775,
        headshot_mult: 4.0,
        range: 140.0,
        fire_interval_ticks: 6,
        automatic: true,
        mag_size: 30,
        max_reserve: 90,
        reload_ticks: 147,
        move_speed: 5.55,
        base_spread: 0.004,
        move_spread: 0.014,
        recoil_pitch: 0.032,
        recoil_yaw: 0.016,
        wall_penetration: 0.80,
        has_scope: false,
    },
    // M4A1: higher fire rate, tighter spray
    WeaponSpec {
        id: WeaponId::M4a1,
        name: "M4A1",
        short_name: "M4A1",
        slot: WeaponSlot::Primary,
        price: 3100,
        kill_reward: 300,
        damage: 33.0,
        armor_ratio: 0.70,
        headshot_mult: 4.0,
        range: 140.0,
        fire_interval_ticks: 5,
        automatic: true,
        mag_size: 30,
        max_reserve: 90,
        reload_ticks: 165,
        move_speed: 5.75,
        base_spread: 0.0035,
        move_spread: 0.011,
        recoil_pitch: 0.025,
        recoil_yaw: 0.012,
        wall_penetration: 0.75,
        has_scope: false,
    },
    // AWP: one-shot body & head, deadly scoped, inaccurate hipfire
    WeaponSpec {
        id: WeaponId::Awp,
        name: "AWP",
        short_name: "AWP",
        slot: WeaponSlot::Primary,
        price: 4750,
        kill_reward: 100,
        damage: 115.0,
        armor_ratio: 0.975,
        headshot_mult: 4.0,
        range: 220.0,
        fire_interval_ticks: 84,
        automatic: false,
        mag_size: 10,
        max_reserve: 30,
        reload_ticks: 195,
        move_speed: 5.25,
        base_spread: 0.0005,
        move_spread: 0.022,
        recoil_pitch: 0.09,
        recoil_yaw: 0.02,
        wall_penetration: 0.95,
        has_scope: true,
    },
    // HE Grenade
    WeaponSpec {
        id: WeaponId::HeGrenade,
        name: "HE Grenade",
        short_name: "HE",
        slot: WeaponSlot::Grenade,
        price: 300,
        kill_reward: 300,
        damage: 98.0,
        armor_ratio: 0.65,
        headshot_mult: 1.0,
        range: 7.5,
        fire_interval_ticks: 40,
        automatic: false,
        mag_size: 1,
        max_reserve: 0,
        reload_ticks: 0,
        move_speed: 6.25,
        base_spread: 0.0,
        move_spread: 0.0,
        recoil_pitch: 0.0,
        recoil_yaw: 0.0,
        wall_penetration: 0.0,
        has_scope: false,
    },
    // Flashbang
    WeaponSpec {
        id: WeaponId::Flashbang,
        name: "Flashbang",
        short_name: "FLASH",
        slot: WeaponSlot::Grenade,
        price: 200,
        kill_reward: 300,
        damage: 0.0,
        armor_ratio: 1.0,
        headshot_mult: 1.0,
        range: 22.0,
        fire_interval_ticks: 40,
        automatic: false,
        mag_size: 1,
        max_reserve: 0,
        reload_ticks: 0,
        move_speed: 6.25,
        base_spread: 0.0,
        move_spread: 0.0,
        recoil_pitch: 0.0,
        recoil_yaw: 0.0,
        wall_penetration: 0.0,
        has_scope: false,
    },
    // Smoke Grenade
    WeaponSpec {
        id: WeaponId::SmokeGrenade,
        name: "Smoke Grenade",
        short_name: "SMOKE",
        slot: WeaponSlot::Grenade,
        price: 300,
        kill_reward: 300,
        damage: 0.0,
        armor_ratio: 1.0,
        headshot_mult: 1.0,
        range: 5.5,
        fire_interval_ticks: 40,
        automatic: false,
        mag_size: 1,
        max_reserve: 0,
        reload_ticks: 0,
        move_speed: 6.25,
        base_spread: 0.0,
        move_spread: 0.0,
        recoil_pitch: 0.0,
        recoil_yaw: 0.0,
        wall_penetration: 0.0,
        has_scope: false,
    },
    // C4 Explosive
    WeaponSpec {
        id: WeaponId::C4,
        name: "C4 Explosive",
        short_name: "C4",
        slot: WeaponSlot::Bomb,
        price: 0,
        kill_reward: 0,
        damage: 500.0,
        armor_ratio: 1.0,
        headshot_mult: 1.0,
        range: 28.0,
        fire_interval_ticks: 30,
        automatic: false,
        mag_size: 1,
        max_reserve: 0,
        reload_ticks: 0,
        move_speed: 6.25,
        base_spread: 0.0,
        move_spread: 0.0,
        recoil_pitch: 0.0,
        recoil_yaw: 0.0,
        wall_penetration: 0.0,
        has_scope: false,
    },
];

/// Compute HP and armor damage following CS 1.6 armor/helmet formulas.
pub fn compute_damage(
    weapon: WeaponId,
    distance: f32,
    headshot: bool,
    armor: u16,
    helmet: bool,
    wall_factor: f32,
) -> (u16, u16) {
    let spec = weapon.spec();
    let falloff = (1.0 - (distance / spec.range).clamp(0.0, 1.0) * 0.35).max(0.45);
    let mut dmg = spec.damage * falloff * wall_factor;
    if headshot {
        dmg *= spec.headshot_mult;
    }

    let armored = if headshot { helmet && armor > 0 } else { armor > 0 };
    if !armored {
        return (dmg.round().max(1.0) as u16, 0);
    }

    let hp_dmg = dmg * spec.armor_ratio;
    let armor_dmg = ((dmg - hp_dmg) * 0.5).round().max(1.0) as u16;
    let actual_armor = armor_dmg.min(armor);
    (hp_dmg.round().max(1.0) as u16, actual_armor)
}
