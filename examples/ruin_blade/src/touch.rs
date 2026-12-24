//! On-screen buttons for touch devices. They show on a touch-first device, or once a finger
//! touches the canvas, and work alongside the keyboard; any number can be held at once.
//!
//! The gameplay and menu systems ask [`TouchPad`] next to their keys. Positions are logical
//! pixels from the window's top left corner.

use efeengine_core::input::{InputEvent, InputEventKind, TouchPhase};
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Rect2D, Text2D};

use crate::Game;
use crate::ui::{Menu, Screen};

/// World units a touch-first screen shows from top to bottom: a phone has too many pixels for
/// the desktop zoom to be readable.
const TOUCH_VIEW_HEIGHT: f32 = 240.0;
/// A window lower than this (logical pixels) gets the two-column shop.
const SHORT: f32 = 540.0;
/// A finger may miss a button's edge by this share of its radius.
const SLOP: f32 = 1.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Jump,
    Sword,
    Magic,
    Shop,
    Pause,
}

pub const BUTTONS: [Button; 7] = [Button::Left, Button::Right, Button::Jump, Button::Sword, Button::Magic, Button::Shop, Button::Pause];

impl Button {
    /// Centre and radius in a window of `size`.
    pub fn place(self, size: Vec2) -> (Vec2, f32) {
        let (w, h) = (size.x, size.y);
        match self {
            Button::Left => (vec2(76.0, h - 62.0), 40.0),
            Button::Right => (vec2(168.0, h - 62.0), 40.0),
            Button::Jump => (vec2(w - 76.0, h - 62.0), 42.0),
            Button::Sword => (vec2(w - 172.0, h - 62.0), 40.0),
            Button::Magic => (vec2(w - 76.0, h - 156.0), 40.0),
            Button::Shop => (vec2(w - 172.0, h - 156.0), 36.0),
            // below the page's fullscreen button
            Button::Pause => (vec2(w - 36.0, 80.0), 24.0),
        }
    }

    fn label(self) -> (&'static str, f32) {
        match self {
            Button::Left => ("<", 34.0),
            Button::Right => (">", 34.0),
            Button::Jump => ("JUMP", 16.0),
            Button::Sword => ("SWORD", 15.0),
            Button::Magic => ("MAGIC", 15.0),
            Button::Shop => ("SHOP", 15.0),
            Button::Pause => ("II", 18.0),
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The button under `at`, the nearest where two are in reach. `shop` is whether that one shows.
pub fn button_at(at: Vec2, size: Vec2, shop: bool) -> Option<Button> {
    BUTTONS
        .into_iter()
        .filter(|&b| shop || b != Button::Shop)
        .filter_map(|b| {
            let (centre, radius) = b.place(size);
            let distance = at.distance(centre) / radius;
            (distance <= SLOP).then_some((b, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(b, _)| b)
}

/// Which buttons are held, and which went down this frame.
#[derive(Default)]
pub struct TouchPad {
    /// Show the buttons: a touch-first device, or a finger was seen.
    pub visible: bool,
    /// A touch-first device: also zooms the camera in.
    pub touch_first: bool,
    /// Too low for the tall menus, as a phone in landscape is.
    pub short: bool,
    held: u8,
    pressed: u8,
    /// The shapes and labels on screen, spawned when first needed.
    shapes: Vec<(Entity, Entity)>,
}

impl TouchPad {
    pub fn held(&self, b: Button) -> bool {
        self.held & b.bit() != 0
    }

    pub fn just_pressed(&self, b: Button) -> bool {
        self.pressed & b.bit() != 0
    }

    /// Camera zoom (physical pixels per world unit) for a window `height` pixels high.
    pub fn zoom(&self, desktop: f32, height: u32) -> f32 {
        if self.touch_first { (height as f32 / TOUCH_VIEW_HEIGHT).max(desktop) } else { desktop }
    }
}

#[cfg(target_family = "wasm")]
fn coarse_pointer() -> bool {
    web_sys::window().and_then(|w| w.match_media("(pointer: coarse)").ok().flatten()).is_some_and(|m| m.matches())
}

#[cfg(not(target_family = "wasm"))]
fn coarse_pointer() -> bool {
    false
}

fn read(cx: &mut Ctx<'_>) {
    let scale = (cx.window.scale_factor as f32).max(0.01);
    let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / scale;
    let playing = cx.resources.get::<Menu>().is_none_or(|m| m.screen == Screen::Playing);
    let shop = cx.resources.get::<Game>().is_some_and(|g| g.near_merchant);
    let touched = |e: &InputEvent| match e.kind {
        InputEventKind::Touch { phase: TouchPhase::Started, pos, .. } => Some(pos),
        _ => None,
    };
    // A tap can start and end within one frame, so the events count as well as what is still held.
    let started: Vec<(f32, f32)> = cx.input.events().iter().filter_map(touched).collect();
    let down: Vec<(f32, f32)> = cx.input.touches().map(|(_, pos)| pos).chain(started.iter().copied()).collect();
    let mut held = 0;
    if playing {
        for (x, y) in down {
            held |= button_at(vec2(x, y) / scale, size, shop).map_or(0, Button::bit);
        }
    }
    if let Some(pad) = cx.resources.get_mut::<TouchPad>() {
        pad.visible |= !started.is_empty();
        pad.short = size.y < SHORT;
        pad.pressed = held & !pad.held;
        pad.held = held;
    }
}

fn draw(cx: &mut Ctx<'_>) {
    let Some(mut pad) = cx.resources.remove::<TouchPad>() else { return };
    if pad.visible && pad.shapes.is_empty() {
        let spawn = |_| {
            let at = Anchor2D::point(Vec2::ZERO);
            (cx.world.spawn((at, Rect2D::default())), cx.world.spawn((at, Text2D { bold: true, ..Default::default() })))
        };
        pad.shapes = BUTTONS.iter().map(spawn).collect();
    }
    let playing = cx.resources.get::<Menu>().is_none_or(|m| m.screen == Screen::Playing);
    let (camera, shop) = cx.resources.get::<Game>().map_or((None, false), |g| (Some(g.camera), g.near_merchant));
    let camera = camera.and_then(|e| {
        let at = cx.world.get::<&Transform>(e).ok()?.position;
        Some((at, cx.world.get::<&Camera>(e).ok()?.zoom))
    });
    if let Some((camera, zoom)) = camera {
        let scale = (cx.window.scale_factor as f32).max(0.01);
        let size = vec2(cx.window.size.0 as f32, cx.window.size.1 as f32) / scale;
        for (&button, &(shape, label)) in BUTTONS.iter().zip(&pad.shapes) {
            let (centre, radius) = button.place(size);
            let from_middle = (centre - size / 2.0) * scale / zoom;
            let anchor = Anchor2D::point(camera + vec2(from_middle.x, -from_middle.y));
            let shown = playing && (shop || button != Button::Shop);
            let alpha = |a: f32| if shown { a } else { 0.0 };
            let fill = if pad.held(button) { [0.55, 0.62, 1.0, alpha(0.6)] } else { [0.05, 0.06, 0.12, alpha(0.45)] };
            if let Ok((a, rect)) = cx.world.query_one_mut::<(&mut Anchor2D, &mut Rect2D)>(shape) {
                *a = anchor;
                *rect = Rect2D {
                    size: Vec2::splat(radius * 2.0),
                    color: fill,
                    radius,
                    border: if shown { 2.0 } else { 0.0 },
                    border_color: [0.85, 0.88, 1.0, alpha(0.55)],
                };
            }
            if let Ok((a, text)) = cx.world.query_one_mut::<(&mut Anchor2D, &mut Text2D)>(label) {
                let (name, size) = button.label();
                *a = anchor;
                text.text = if shown { name.into() } else { String::new() };
                text.size = size;
                text.color = [0.95, 0.96, 1.0, 0.9];
            }
        }
    }
    cx.resources.insert(pad);
}

pub fn setup(engine: &mut Engine) {
    let touch_first = coarse_pointer();
    engine.insert_resource(TouchPad { visible: touch_first, touch_first, ..Default::default() });
    engine.add_system(Stage::PreUpdate, read).order(order::LATE).name("ruin_blade_touch");
    // after the camera moved
    engine.add_system(Stage::PostUpdate, draw).name("ruin_blade_touch_draw");
}
