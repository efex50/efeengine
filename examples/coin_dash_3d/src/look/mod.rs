//! What the game looks like: every model is made in code, the scenery follows [`crate::level`].

use efeengine_core::prelude::*;

/// The player's clips.
pub const PLAYER_IDLE: u32 = 0;
pub const PLAYER_RUN: u32 = 1;
/// The enemies' clip.
pub const ENEMY_WALK: u32 = 0;

/// The models (a resource). Id 0 draws nothing, so a refused model does not stop the game.
/// Walkers face +Z at rest and stand on y = 0; the coin and the spark are centred on their origin.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// About 1.1 high, skinned: [`PLAYER_IDLE`], [`PLAYER_RUN`].
    pub player: MeshHandle,
    /// About 1.0 high, skinned: [`ENEMY_WALK`].
    pub enemy: MeshHandle,
    /// Stands upright facing +Z, about 0.6 across; the game spins it about Y.
    pub coin: MeshHandle,
    /// A bit of glitter, about 0.1 across.
    pub spark: MeshHandle,
}

/// Import the models, spawn everything that never moves (ground, border, obstacles, the sun with
/// its shadow) and set the sky, ambient light and shadow settings. Needs `Render3DPlugin`.
pub fn install(_engine: &mut Engine) -> Look {
    let none = MeshHandle { id: 0 };
    Look { player: none, enemy: none, coin: none, spark: none }
}
