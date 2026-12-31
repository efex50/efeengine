//! The render extract system: world -> [`RenderFrame`].

use glam::{Affine2, Affine3A, Mat4, Vec2};
use hecs::Entity;

use super::camera3d::{camera_matrices_3d, perspective};
use super::frame::{CameraView, MeshInstance, RenderFrame, RenderWarnings, SpriteInstance, WindowFrame};
use super::nine::{NineEdges, NinePart, NineSlice, nine_slice};
use super::textures::Textures;
use crate::engine::components::{
    Camera, EditorOnly, GlobalTransform, GlobalTransform3D, MeshHandle, NineSlice2D, Sprite, TextureHandle, Transform, Transform3D,
    Visibility,
};
use crate::engine::input::WindowId;
use crate::engine::schedule::Ctx;

fn mat(m: Mat4) -> [[f32; 4]; 4] {
    m.to_cols_array_2d()
}

fn world_affine(g: Option<&GlobalTransform>, t: Option<&Transform>) -> Affine2 {
    match (g, t) {
        (Some(g), _) => g.affine(),
        (None, Some(t)) => t.affine(),
        (None, None) => Affine2::IDENTITY,
    }
}

/// The pose of an entity that lives in 3D, `None` for a 2D one.
fn world_3d(g: Option<&GlobalTransform3D>, t: Option<&Transform3D>) -> Option<Affine3A> {
    g.map(GlobalTransform3D::affine).or_else(|| t.map(Transform3D::affine))
}

/// Where a camera is: the lifted 2D pose, or a real 3D one (perspective cameras only).
#[derive(Clone, Copy)]
enum Pose {
    Flat(Affine2),
    Spatial(Affine3A),
}

fn lift(a: Affine2) -> [[f32; 4]; 4] {
    mat(GlobalTransform::from_affine(a).to_mat4())
}

/// Orthographic, centred, y up; view-space z in [-far, -near] (looking down -z) maps to the
/// clip depth [0, 1].
fn orthographic(hw: f32, hh: f32, near: f32, far: f32) -> Mat4 {
    let d = if (far - near).abs() < 1e-6 { 1e-6 } else { far - near };
    Mat4::from_cols(
        glam::vec4(1.0 / hw, 0.0, 0.0, 0.0),
        glam::vec4(0.0, 1.0 / hh, 0.0, 0.0),
        glam::vec4(0.0, 0.0, -1.0 / d, 0.0),
        glam::vec4(0.0, 0.0, -near / d, 1.0),
    )
}

/// View and projection of `cam` at `position`/`rotation` for a `viewport` in pixels.
/// Public so tests and tools can reproduce what the extract builds.
pub fn camera_matrices(cam: &Camera, position: Vec2, rotation: f32, viewport: (u32, u32)) -> (Mat4, Mat4) {
    let (w, h) = (viewport.0.max(1) as f32, viewport.1.max(1) as f32);
    let view = Mat4::from_rotation_z(-rotation) * Mat4::from_translation((-position).extend(0.0));
    let projection = if cam.kind == Camera::PERSPECTIVE {
        let near = cam.near.max(1e-3);
        perspective(cam.fov_y.clamp(1e-3, 3.1), w / h, near, cam.far.max(near + 1e-3))
    } else {
        let zoom = if cam.zoom.is_finite() && cam.zoom > 0.0 { cam.zoom } else { 1.0 };
        let (hw, hh) = (w * 0.5 / zoom, h * 0.5 / zoom);
        orthographic(hw, hh, cam.near, cam.far)
    };
    (view, projection)
}

fn push_nine_slice(
    e: Entity,
    s: &Sprite,
    ns: &NineSlice2D,
    base: Affine2,
    tex_px: (u32, u32),
    parts: &mut Vec<NinePart>,
    out: &mut Vec<SpriteInstance>,
) {
    let size = if s.auto_size != 0 { Vec2::new(tex_px.0 as f32, tex_px.1 as f32) } else { s.size };
    let du = s.uv_max.x - s.uv_min.x;
    let dv = s.uv_max.y - s.uv_min.y;
    let region = [du.abs() * tex_px.0 as f32, dv.abs() * tex_px.1 as f32];
    let slice = NineSlice {
        insets: ns.insets,
        scale: ns.scale,
        edges: if ns.repeat != 0 { NineEdges::Repeat } else { NineEdges::Stretch },
        center: ns.hollow == 0,
    };
    nine_slice(size.to_array(), region, &slice, parts);
    let (flip_x, flip_y) = (s.flip & Sprite::FLIP_X != 0, s.flip & Sprite::FLIP_Y != 0);
    let half = size * 0.5;
    out.reserve(parts.len());
    for p in parts.iter() {
        let mut lx = p.rect.x + p.rect.w * 0.5 - half.x;
        let mut ly = half.y - (p.rect.y + p.rect.h * 0.5);
        if flip_x {
            lx = -lx;
        }
        if flip_y {
            ly = -ly;
        }
        out.push(SpriteInstance {
            entity: e,
            world: lift(base * Affine2::from_translation(Vec2::new(lx, ly))),
            size: [p.rect.w, p.rect.h],
            uv_min: [s.uv_min.x + du * p.uv[0], s.uv_min.y + dv * p.uv[1]],
            uv_max: [s.uv_min.x + du * p.uv[2], s.uv_min.y + dv * p.uv[3]],
            color: s.color,
            texture: s.texture,
            layer: s.layer,
            flip: s.flip,
        });
    }
}

fn extract_sprites(cx: &Ctx<'_>, out: &mut Vec<SpriteInstance>) {
    let textures = cx.resources.get::<Textures>();
    let mut parts: Vec<NinePart> = Vec::new();
    for (e, s, g, t, v, ns) in
        &mut cx.world.query::<(Entity, &Sprite, Option<&GlobalTransform>, Option<&Transform>, Option<&Visibility>, Option<&NineSlice2D>)>()
    {
        if v.is_some_and(|v| v.visible == 0) {
            continue;
        }
        let tex_px = if s.auto_size != 0 || (ns.is_some() && s.texture != TextureHandle::NONE) {
            textures.as_ref().and_then(|t| t.size(s.texture))
        } else {
            None
        };
        let base = world_affine(g, t);
        if let (Some(ns), Some(px)) = (ns, tex_px)
            && s.texture != TextureHandle::NONE
        {
            push_nine_slice(e, s, ns, base, px, &mut parts, out);
        } else {
            let size = if s.auto_size != 0 { tex_px.map_or(Vec2::ONE, |(w, h)| Vec2::new(w as f32, h as f32)) } else { s.size };
            out.push(SpriteInstance {
                entity: e,
                world: lift(base),
                size: size.to_array(),
                uv_min: s.uv_min.to_array(),
                uv_max: s.uv_max.to_array(),
                color: s.color,
                texture: s.texture,
                layer: s.layer,
                flip: s.flip,
            });
        }
    }
    out.sort_by_key(|s| (s.layer, s.entity.id()));
}

/// Build `RenderFrame` from the world and the texture store. Registered by the engine in
/// `Stage::RenderExtract`.
pub fn render_extract(cx: &mut Ctx<'_>) {
    let mut frame = cx.resources.remove::<RenderFrame>().unwrap_or_default();
    let mut warnings = cx.resources.remove::<RenderWarnings>().unwrap_or_default();
    frame.d2.sprites.clear();
    frame.d2.draw.clear();
    frame.d3.meshes.clear();
    frame.d3.data = None;
    frame.frame = cx.time.frame();
    frame.time = cx.time.elapsed();

    // ---- cameras: per window and kind, the active one with the lowest entity id ----
    // Index 0 = the main window, then the secondary windows in id order.
    let ids: Vec<WindowId> = cx.windows.iter().map(|(id, _)| id).collect();
    let mut chosen: Vec<[Option<(Entity, Camera, Pose)>; 2]> = ids.iter().map(|_| [None, None]).collect();
    let mut active: Vec<[usize; 2]> = ids.iter().map(|_| [0, 0]).collect();
    // An `EditorOnly` camera (the in-game editor's) beats the game's cameras of its window.
    let mut editor_won: Vec<[bool; 2]> = ids.iter().map(|_| [false, false]).collect();
    for (e, cam, g, t, g3, t3, tool) in &mut cx.world.query::<(
        Entity,
        &Camera,
        Option<&GlobalTransform>,
        Option<&Transform>,
        Option<&GlobalTransform3D>,
        Option<&Transform3D>,
        Option<&EditorOnly>,
    )>() {
        if cam.active == 0 {
            continue;
        }
        // A camera aimed at a window that does not exist draws nowhere.
        let Some(w) = ids.iter().position(|id| id.0 == cam.target) else { continue };
        let k = usize::from(cam.kind == Camera::PERSPECTIVE);
        active[w][k] += 1;
        let tool = tool.is_some();
        let better =
            chosen[w][k].as_ref().is_none_or(|(c, _, _)| (tool && !editor_won[w][k]) || (tool == editor_won[w][k] && e.id() < c.id()));
        if better {
            let spatial = if k == 1 { world_3d(g3, t3) } else { None };
            chosen[w][k] = Some((e, *cam, spatial.map_or_else(|| Pose::Flat(world_affine(g, t)), Pose::Spatial)));
            editor_won[w][k] = tool;
        }
    }
    for (w, a) in active.iter().enumerate() {
        for (k, n) in a.iter().enumerate() {
            if editor_won[w][k] {
                continue;
            }
            let flag = if k == 0 { &mut warnings.multiple_cameras } else { &mut warnings.multiple_cameras_3d };
            if *n > 1 && !*flag {
                *flag = true;
                crate::global_warn(&format!(
                    "{n} {} cameras are active for window {}; only the one with the lowest entity id is used (the rest are ignored)",
                    if k == 0 { "2D" } else { "3D" },
                    ids[w].0
                ));
            }
        }
    }
    let mut invalid = None;
    let mut view_of = |viewport: (u32, u32), (entity, cam, pose): (Entity, Camera, Pose)| {
        let (position, rotation, view, projection) = match pose {
            Pose::Flat(a) => {
                let g = GlobalTransform::from_affine(a);
                let (view, projection) = camera_matrices(&cam, g.position(), g.rotation(), viewport);
                (g.position(), g.rotation(), view, projection)
            }
            // A viewport not known yet counts as 1x1, as for the 2D pose.
            Pose::Spatial(world) => match camera_matrices_3d(&cam, world, (viewport.0.max(1), viewport.1.max(1))) {
                Ok((view, projection)) => {
                    (Vec2::new(world.translation.x, world.translation.y), view.y_axis.x.atan2(view.x_axis.x), view, projection)
                }
                Err(error) => {
                    invalid = Some((entity, error));
                    return None;
                }
            },
        };
        Some(CameraView {
            entity,
            position,
            rotation,
            zoom: cam.zoom,
            kind: cam.kind,
            target: cam.target,
            near: cam.near,
            far: cam.far,
            fov_y: cam.fov_y,
            clear_color: cam.clear_color,
            viewport,
            view: mat(view),
            projection: mat(projection),
            view_projection: mat(projection * view),
        })
    };
    let mut per_window: Vec<(Option<CameraView>, usize, Option<CameraView>, usize)> = Vec::with_capacity(ids.len());
    for (w, [c2, c3]) in chosen.into_iter().enumerate() {
        let viewport = cx.windows.get(ids[w]).map_or((0, 0), |s| s.size);
        per_window.push((
            c2.and_then(|c| view_of(viewport, c)),
            active[w][0].saturating_sub(1),
            c3.and_then(|c| view_of(viewport, c)),
            active[w][1].saturating_sub(1),
        ));
    }
    if let Some((e, error)) = invalid
        && !warnings.invalid_camera_3d
    {
        warnings.invalid_camera_3d = true;
        crate::global_warn(&format!("3D camera {e:?} draws nothing: {error}"));
    }
    {
        let (c2, i2, c3, i3) = per_window.remove(0);
        frame.d2.camera = c2;
        frame.d2.ignored_cameras = i2;
        frame.d3.camera = c3;
        frame.d3.ignored_cameras = i3;
    }
    // One entry per open secondary window, in id order (rebuilt every frame).
    frame.windows.clear();
    for (id, (c2, i2, c3, i3)) in ids.iter().skip(1).zip(per_window) {
        let mut wf = WindowFrame { window: id.0, ..Default::default() };
        wf.d2.camera = c2;
        wf.d2.ignored_cameras = i2;
        wf.d3.camera = c3;
        wf.d3.ignored_cameras = i3;
        frame.windows.push(wf);
    }

    // ---- sprites ----
    extract_sprites(cx, &mut frame.d2.sprites);
    for w in &mut frame.windows {
        if w.d2.camera.is_some() {
            w.d2.sprites.clone_from(&frame.d2.sprites);
        }
    }

    // ---- debug draw: queued shapes -> screen pixels (one frame of life) ----
    if let Some(dd) = cx.resources.get_mut::<super::DebugDraw2D>() {
        dd.flush_into(frame.d2.camera.as_ref(), &mut frame.d2.draw);
        for w in &mut frame.windows {
            w.d2.draw.clear();
            if w.d2.camera.is_some() {
                dd.flush_window_into(w.window, w.d2.camera.as_ref(), &mut w.d2.draw);
            }
        }
        dd.discard();
    }

    // ---- meshes ----
    for (e, m, g, t, g3, t3, v) in &mut cx.world.query::<(
        Entity,
        &MeshHandle,
        Option<&GlobalTransform>,
        Option<&Transform>,
        Option<&GlobalTransform3D>,
        Option<&Transform3D>,
        Option<&Visibility>,
    )>() {
        if v.is_some_and(|v| v.visible == 0) {
            continue;
        }
        let world = match world_3d(g3, t3) {
            // Flattened (a zero scale) or not finite: no normal matrix exists, so it is not drawn.
            Some(a) if !(a.is_finite() && a.matrix3.determinant().is_normal()) => continue,
            Some(a) => mat(Mat4::from(a)),
            None => lift(world_affine(g, t)),
        };
        frame.d3.meshes.push(MeshInstance { entity: e, mesh: *m, world });
    }
    frame.d3.meshes.sort_by_key(|m| m.entity.id());
    for w in &mut frame.windows {
        if w.d3.camera.is_some() {
            w.d3.meshes.clone_from(&frame.d3.meshes);
        }
    }

    // ---- textures: drained, delivered once ----
    frame.textures = match cx.resources.get_mut::<Textures>() {
        Some(t) => t.drain_changes(),
        None => Default::default(),
    };

    cx.resources.insert(warnings);
    cx.resources.insert(frame);
}
