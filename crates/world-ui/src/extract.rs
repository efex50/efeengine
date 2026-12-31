//! The per-frame systems. [`animate`] advances bar and floating animations and despawns finished
//! labels; [`run`] copies what the overlay needs into a [`Snapshot`]: owned data, no world borrows,
//! so drawing does not touch the ECS.

use std::collections::{HashMap, HashSet};

use efeengine_core::prelude::*;
use efeengine_core::render::{CameraView, NineSlice, RenderFrame, Textures};

use crate::components::{
    Anchor, Anchor2D, Anchor3D, Bar2D, Color, Container2D, Depth3D, DistanceScale, Fill, Floating2D, Order2D, Rect2D, Sprite2D, Target3D,
    Text2D,
};
use crate::occlusion::{OcclusionCheck, OcclusionQuery3D};
use crate::project::{CamView, CamView3D, is_in_front};

/// A [`Fill`] copied out of the world with any 9-slice texture's current pixel size resolved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExtractedFill {
    Color(Color),
    Nine { texture: TextureHandle, slice: NineSlice, tint: Color, tex_size: Option<(u32, u32)> },
}

/// One element with its colours and sizes copied out of the world.
#[derive(Clone, Debug)]
pub enum Item {
    Text { key: Entity, text: String, size: f32, color: Color, bold: bool },
    Rect { size: Vec2, color: Color, radius: f32, border: f32, border_color: Color },
    Bar { size: Vec2, shown: f32, ghost: f32, back: ExtractedFill, fill: ExtractedFill, ghost_color: Color, vertical: bool },
    Sprite { texture: TextureHandle, size: Vec2, tint: Color },
    Container { vertical: bool, gap: f32, padding: f32, background: Option<ExtractedFill>, children: Vec<Item> },
}

/// Where a root element is anchored in world space (already resolved to a point).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RootAnchorSnapshot {
    /// Projected through the window's 2D camera.
    Flat { world: Vec2 },
    /// Projected through the window's 3D camera.
    Spatial { world: Vec3, distance_scale: Option<DistanceScale> },
}

/// A root element: where it is anchored (already a world point), its offset, fade and occlusion.
#[derive(Clone, Debug)]
pub struct Root {
    #[cfg(test)]
    pub entity: Entity,
    pub anchor: RootAnchorSnapshot,
    pub offset: Vec2,
    /// 1 unless the element is floating and fading out.
    pub alpha: f32,
    /// Per-window occlusion visibility multiplier in `0.0..=1.0`. Empty when occlusion is off or
    /// no [`OcclusionQuery3D`] resource is installed.
    pub visibility: Vec<(u32, f32)>,
    pub item: Item,
}

impl Root {
    /// Occlusion visibility multiplier for `window` (`1.0` when occlusion is not active for it).
    pub fn visibility_for(&self, window: u32) -> f32 {
        self.visibility.iter().find(|(w, _)| *w == window).map_or(1.0, |(_, v)| *v)
    }
}

/// Everything one frame of the overlay needs.
#[derive(Default, Debug)]
pub struct Snapshot {
    /// One entry per window that has an active 2D camera.
    pub cameras: Vec<(u32, CamView)>,
    /// One entry per window that has an active 3D camera.
    pub cameras_3d: Vec<(u32, CamView3D)>,
    pub roots: Vec<Root>,
    /// Smoothed occlusion visibility per `(window, ui_entity)` from the previous frame.
    occlusion_state: HashMap<(u32, Entity), f32>,
}

/// Moves `value` toward `target` by at most `step`.
pub fn approach(value: f32, target: f32, step: f32) -> f32 {
    if value < target { (value + step).min(target) } else { (value - step).max(target) }
}

/// Advances bars and floating labels and despawns expired labels. Runs in `PostUpdate`.
pub fn animate(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta().max(0.0);

    for bar in cx.world.query_mut::<&mut Bar2D>() {
        bar.shown = approach(bar.shown, bar.fraction, bar.speed * dt);
        if bar.ghost < bar.shown {
            bar.ghost = bar.shown;
        } else {
            bar.ghost = approach(bar.ghost, bar.shown, bar.speed * 0.5 * dt);
        }
    }

    let mut expired = Vec::new();
    for (e, a2, a3, float) in cx.world.query_mut::<(Entity, Option<&mut Anchor2D>, Option<&mut Anchor3D>, &mut Floating2D)>() {
        if a2.is_none() && a3.is_none() {
            continue;
        }
        float.age += dt;
        if let Some(anchor) = a2 {
            anchor.offset.y -= float.rise * dt;
        }
        if let Some(anchor) = a3 {
            anchor.offset.y -= float.rise * dt;
        }
        if float.age >= float.life {
            expired.push(e);
        }
    }
    for e in expired {
        cx.commands.despawn(e);
    }
}

enum RootAnchor {
    Flat(Anchor2D),
    Spatial(Anchor3D),
}

/// Refreshes the snapshot. Runs in `RenderExtract` after the engine's own extract, so anchors and
/// cameras are read from the same state as the sprites and meshes of that frame: transforms are
/// propagated and anything that adjusts `GlobalTransform` / `GlobalTransform3D` afterwards has run.
pub fn run(cx: &mut Ctx<'_>, snap: &mut Snapshot) {
    let (cams_2d, cams_3d) = cx.resources.get::<RenderFrame>().map(|f| (cameras_2d(&f), cameras_3d(&f))).unwrap_or_default();
    snap.cameras = cams_2d;
    snap.cameras_3d = cams_3d;

    // Children of a container are drawn by it, never as roots of their own.
    let mut nested: HashSet<Entity> = HashSet::new();
    for container in &mut cx.world.query::<&Container2D>() {
        nested.extend(container.children.iter().copied());
    }

    let mut entries: Vec<(Order2D, Entity, RootAnchor)> = cx
        .world
        .query::<(Entity, &Anchor2D, Option<&Order2D>)>()
        .iter()
        .map(|(e, a, o)| (o.copied().unwrap_or_default(), e, RootAnchor::Flat(*a)))
        .collect();
    entries.extend(
        cx.world
            .query::<(Entity, &Anchor3D, Option<&Order2D>)>()
            .without::<&Anchor2D>()
            .iter()
            .map(|(e, a, o)| (o.copied().unwrap_or_default(), e, RootAnchor::Spatial(*a))),
    );
    // Stable: elements of the same order keep the order of the query.
    entries.sort_by_key(|(order, ..)| *order);

    let dt = cx.time.delta().max(0.0);
    let textures = cx.resources.get::<Textures>();
    let mut pending_occlusion: Vec<(usize, Entity, Option<Entity>, Vec3, Depth3D)> = Vec::new();

    snap.roots.clear();
    for (_, e, anchor) in entries {
        if nested.contains(&e) {
            continue;
        }
        let (root_anchor, offset, spatial_meta) = match anchor {
            RootAnchor::Flat(a) => {
                let world_pos = match a.target {
                    Anchor::Point(p) => p,
                    Anchor::Entity(t) => match pose(cx.world, t) {
                        Some((p, _)) => p,
                        None => continue,
                    },
                };
                (RootAnchorSnapshot::Flat { world: world_pos }, a.offset, None)
            }
            RootAnchor::Spatial(a) => {
                let (base, target_entity) = match a.target {
                    Target3D::Point(p) => (p, None),
                    Target3D::Entity(t) => match pose_3d(cx.world, t) {
                        Some(p) => (p, Some(t)),
                        None => continue,
                    },
                };
                let world_pos = base + a.world_offset;
                let depth = cx.world.get::<&Depth3D>(e).ok().map(|d| *d);
                let distance_scale = depth.and_then(|d| d.distance_scale);
                let meta = depth.filter(|d| d.occlude).map(|d| (target_entity, world_pos, d));
                (RootAnchorSnapshot::Spatial { world: world_pos, distance_scale }, a.offset, meta)
            }
        };
        let alpha = match cx.world.get::<&Floating2D>(e) {
            Ok(f) => (1.0 - f.age / f.life).clamp(0.0, 1.0),
            Err(_) => 1.0,
        };
        let Some(item) = item_of(cx.world, textures.as_deref(), e, 0) else { continue };
        let idx = snap.roots.len();
        snap.roots.push(Root {
            #[cfg(test)]
            entity: e,
            anchor: root_anchor,
            offset,
            alpha,
            visibility: Vec::new(),
            item,
        });
        if let Some((target_entity, world_pos, depth)) = spatial_meta {
            pending_occlusion.push((idx, e, target_entity, world_pos, depth));
        }
    }

    // Only touch the occlusion query resource when at least one element opts in and a 3D camera exists.
    if pending_occlusion.is_empty() || snap.cameras_3d.is_empty() {
        snap.occlusion_state.clear();
        return;
    }
    let Some(query) = cx.resources.get::<OcclusionQuery3D>().map(|q| q.clone()) else {
        snap.occlusion_state.clear();
        return;
    };

    let mut next_state: HashMap<(u32, Entity), f32> = HashMap::with_capacity(pending_occlusion.len() * snap.cameras_3d.len());
    for (idx, ui_entity, target_entity, world_pos, depth) in pending_occlusion {
        let occ_a = if depth.occluded_alpha.is_finite() { depth.occluded_alpha.clamp(0.0, 1.0) } else { 0.0 };
        let fade_speed = if depth.fade_speed.is_finite() && depth.fade_speed > 0.0 { depth.fade_speed } else { 0.0 };
        let vis_list = &mut snap.roots[idx].visibility;
        vis_list.reserve(snap.cameras_3d.len());
        for &(window, ref cam) in &snap.cameras_3d {
            if !is_in_front(cam, world_pos) {
                continue;
            }
            let delta = world_pos - cam.eye;
            let distance = delta.length();
            let raw_vis = if !distance.is_finite() || distance <= 1e-5 {
                1.0
            } else {
                let check = OcclusionCheck {
                    window,
                    eye: cam.eye,
                    target: world_pos,
                    direction: delta / distance,
                    distance,
                    target_entity,
                    ui_entity,
                };
                query.visibility(cx.world, cx.resources, &check)
            };
            let target_vis = occ_a + (1.0 - occ_a) * raw_vis;
            let key = (window, ui_entity);
            let vis = if fade_speed > 0.0 {
                let prev = snap.occlusion_state.get(&key).copied().unwrap_or(target_vis);
                approach(prev, target_vis, fade_speed * dt)
            } else {
                target_vis
            };
            next_state.insert(key, vis);
            vis_list.push((window, vis));
        }
    }
    snap.occlusion_state = next_state;
}

/// World position and rotation of a 2D entity: the global transform when there is one, else the
/// local `Transform`.
pub fn pose(world: &World, e: Entity) -> Option<(Vec2, f32)> {
    if let Ok(g) = world.get::<&GlobalTransform>(e) {
        return Some((g.position(), g.rotation()));
    }
    world.get::<&Transform>(e).ok().map(|t| (t.position, t.rotation))
}

/// World position of a 3D entity: `GlobalTransform3D` when there is one, else `Transform3D`.
pub fn pose_3d(world: &World, e: Entity) -> Option<Vec3> {
    if let Ok(g) = world.get::<&GlobalTransform3D>(e) {
        return Some(g.position());
    }
    world.get::<&Transform3D>(e).ok().map(|t| Vec3::from_array(t.position))
}

/// The 2D camera the renderer uses for each window.
fn cameras_2d(frame: &RenderFrame) -> Vec<(u32, CamView)> {
    let view = |window: u32, c: &CameraView| (window, CamView { position: c.position, rotation: c.rotation, zoom: c.zoom });
    let main = frame.d2.camera.as_ref().map(|c| view(0, c));
    let extra = frame.windows.iter().filter_map(|w| w.d2.camera.as_ref().map(|c| view(w.window, c)));
    main.into_iter().chain(extra).collect()
}

/// The 3D camera the renderer uses for each window.
fn cameras_3d(frame: &RenderFrame) -> Vec<(u32, CamView3D)> {
    let view = |window: u32, c: &CameraView| (window, CamView3D::from_camera_view(c));
    let main = frame.d3.camera.as_ref().map(|c| view(0, c));
    let extra = frame.windows.iter().filter_map(|w| w.d3.camera.as_ref().map(|c| view(w.window, c)));
    main.into_iter().chain(extra).collect()
}

/// Resolves a [`Fill`]'s current texture pixel size from `textures`, if any.
fn resolve_fill(fill: Fill, textures: Option<&Textures>) -> ExtractedFill {
    match fill {
        Fill::Color(c) => ExtractedFill::Color(c),
        Fill::Nine { texture, slice, tint } => {
            let tex_size = (texture != TextureHandle::NONE).then(|| textures.and_then(|t| t.size(texture))).flatten();
            ExtractedFill::Nine { texture, slice, tint, tex_size }
        }
    }
}

/// Copies an entity's element into an [`Item`]. A container copies its children too; `depth`
/// stops a cycle of containers.
fn item_of(world: &World, textures: Option<&Textures>, e: Entity, depth: u32) -> Option<Item> {
    if depth > 16 {
        return None;
    }
    if let Ok(t) = world.get::<&Text2D>(e) {
        return Some(Item::Text { key: e, text: t.text.clone(), size: t.size, color: t.color, bold: t.bold });
    }
    if let Ok(r) = world.get::<&Rect2D>(e) {
        return Some(Item::Rect { size: r.size, color: r.color, radius: r.radius, border: r.border, border_color: r.border_color });
    }
    if let Ok(b) = world.get::<&Bar2D>(e) {
        return Some(Item::Bar {
            size: b.size,
            shown: b.shown,
            ghost: b.ghost,
            back: resolve_fill(b.back, textures),
            fill: resolve_fill(b.fill, textures),
            ghost_color: b.ghost_color,
            vertical: b.vertical,
        });
    }
    if let Ok(s) = world.get::<&Sprite2D>(e) {
        return Some(Item::Sprite { texture: s.texture, size: s.size, tint: s.tint });
    }
    if let Ok(c) = world.get::<&Container2D>(e) {
        let children = c.children.iter().filter_map(|&k| item_of(world, textures, k, depth + 1)).collect();
        return Some(Item::Container {
            vertical: c.vertical,
            gap: c.gap,
            padding: c.padding,
            background: c.background.map(|bg| resolve_fill(bg, textures)),
            children,
        });
    }
    None
}
