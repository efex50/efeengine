//! Script host function `ui.set_nine_slice` and its flag constants.

use std::sync::{Arc, Mutex};

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::prelude::Engine;

use super::apply::{run, status_ok};
use super::state::{Inner, NS, Op, StyleOp};
use crate::node::ImageId;
use crate::style::NineSliceStyle;

/// Bit flags for `ui.set_nine_slice`.
pub mod nine_flag {
    /// Tile edge strips and the centre instead of stretching them.
    pub const REPEAT: i32 = 1 << 0;
    /// Draw the centre region (when clear, the panel is hollow).
    pub const CENTER: i32 = 1 << 1;
    /// Sample with nearest-neighbour filtering (`image-rendering: pixelated`).
    pub const PIXELATED: i32 = 1 << 2;
}

/// Converts raw script arguments into a sanitized [`NineSliceStyle`].
pub(super) fn parse_nine_slice(texture: i32, left: f32, top: f32, right: f32, bottom: f32, scale: f32, flags: i32) -> NineSliceStyle {
    let inset = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    NineSliceStyle {
        image: ImageId(texture.max(0) as u32),
        insets: [inset(left), inset(top), inset(right), inset(bottom)],
        scale,
        repeat: (flags & nine_flag::REPEAT) != 0,
        center: (flags & nine_flag::CENTER) != 0,
        pixelated: (flags & nine_flag::PIXELATED) != 0,
    }
}

/// Registers `ui.set_nine_slice` on `engine`.
pub(super) fn register(engine: &mut Engine, shared: &Arc<Mutex<Inner>>) -> Result<(), String> {
    let s = shared.clone();
    engine
        .register_host_fn(
            HostFn::new(NS, "set_nine_slice")
                .doc("Set the 9-slice panel image of `widget` (painted instead of its background, under any border). `texture` is an id the game gave the module (negative clamped to 0, same as `ui.image`); `left`, `top`, `right`, `bottom` are border insets in texture pixels (negative/non-finite become 0); `scale` is logical pixels per texture pixel (<= 0/non-finite becomes 1); `flags` bits: 1 (bit 0) repeat, 2 (bit 1) draw centre, 4 (bit 2) pixelated. Returns a status.")
                .param("widget", T::I64)
                .param("texture", T::I32)
                .param("left", T::F32)
                .param("top", T::F32)
                .param("right", T::F32)
                .param("bottom", T::F32)
                .param("scale", T::F32)
                .param("flags", T::I32)
                .result("status", T::I32),
            move |c, a, r| {
                let h = a.i64(0)?;
                let texture = a.i32(1)?;
                let (left, top, right, bottom) = (a.f32(2)?, a.f32(3)?, a.f32(4)?, a.f32(5)?);
                let (scale, flags) = (a.f32(6)?, a.i32(7)?);
                let st = run(c, &s, |g, w| {
                    status_ok(g.lookup(w, "set_nine_slice", h, true).map(|(local, _)| {
                        let ns = parse_nine_slice(texture, left, top, right, bottom, scale, flags);
                        g.push(w, Op::Style { local, change: StyleOp::NineSlice(ns) });
                    }))
                })?;
                r.set_i32(0, st)?;
                Ok(HostOk::Continue)
            },
        )
        .map_err(|e| e.to_string())
}
