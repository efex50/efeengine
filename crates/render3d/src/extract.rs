//! World -> [`Scene3DFrame`], attached to `Frame3D.data` of the main and the secondary windows.

use std::collections::HashSet;
use std::sync::Arc;

use efeengine_core::glam::{Affine3A, Vec3};
use efeengine_core::prelude::*;
use efeengine_core::render::{Frame3DData, RenderFrame};

use crate::assets::Assets3D;
use crate::components::{AnimationPlayer, DirectionalLight, MaterialHandle, PointLight, ShadowCaster, ShadowConfig, ShadowLight};
use crate::contract::{AnimationLayers, ExtractedLight, LightKind, Scene3DFrame};
use crate::prepare::PoseBuilder;
use crate::settings::Render3DSettings;

/// The last payload, so that its vectors are reused once the frame has let go of it, and the
/// pose evaluation's buffers.
#[derive(Default)]
struct PayloadCache {
    scene: Arc<Scene3DFrame>,
    poses: PoseBuilder,
    /// Entities posed already: the windows list the same meshes.
    posed: HashSet<Entity>,
}

/// Runs in `RenderExtract` after the core extraction (`order::USER + 100`). It must not drain or
/// consume `TextureChanges`: the asset snapshot is all the renderer needs.
///
/// Without an active 3D camera no renderer is called, so nothing is extracted.
pub fn scene_extract(cx: &mut Ctx<'_>) {
    let drawn = cx.resources.get::<RenderFrame>().is_some_and(|f| f.d3.camera.is_some() || f.windows.iter().any(|w| w.d3.camera.is_some()));
    if !drawn {
        // Also lets go of the asset snapshot.
        cx.resources.remove::<PayloadCache>();
        return;
    }

    let mut cache = cx.resources.remove::<PayloadCache>().unwrap_or_default();
    if Arc::get_mut(&mut cache.scene).is_none() {
        cache.scene = Arc::default();
    }
    if let Some(scene) = Arc::get_mut(&mut cache.scene) {
        fill(cx, scene);
        pose(cx, scene, &mut cache.poses, &mut cache.posed);
    }

    let data: Arc<dyn Frame3DData> = cache.scene.clone();
    if let Some(frame) = cx.resources.get_mut::<RenderFrame>() {
        if frame.d3.camera.is_some() {
            frame.d3.data = Some(data.clone());
        }
        for window in &mut frame.windows {
            if window.d3.camera.is_some() {
                window.d3.data = Some(data.clone());
            }
        }
    }
    cx.resources.insert(cache);
}

fn fill(cx: &mut Ctx<'_>, scene: &mut Scene3DFrame) {
    scene.frame = cx.time.frame();
    scene.assets = cx.resources.get::<Assets3D>().map(|a| a.snapshot()).unwrap_or_default();
    scene.settings = cx.resources.get::<Render3DSettings>().map(|s| s.frame).unwrap_or_default();
    #[cfg(feature = "shader-registry")]
    {
        scene.shaders = cx.resources.get::<crate::shader::ShaderRegistry>().map(|r| r.snapshot()).unwrap_or_default();
    }
    scene.live_windows.clear();
    scene.live_windows.extend(cx.windows.iter().map(|(id, _)| id.0));

    scene.overrides.clear();
    for (entity, material, _) in &mut cx.world.query::<(Entity, &MaterialHandle, &MeshHandle)>() {
        if material.id != 0 {
            scene.overrides.push((entity, *material));
        }
    }
    scene.overrides.sort_unstable_by_key(|(e, _)| e.id());

    scene.non_casters.clear();
    for (entity, caster) in &mut cx.world.query::<(Entity, &ShadowCaster)>() {
        if caster.enabled == 0 {
            scene.non_casters.push(entity);
        }
    }
    scene.non_casters.sort_unstable_by_key(|e| e.id());

    scene.lights.clear();
    scene.shadow_light = None;
    scene.point_shadow_lights.clear();
    for (entity, light, casts, pose, visibility) in
        &mut cx.world.query::<(Entity, &DirectionalLight, Option<&ShadowLight>, Pose<'_>, Option<&Visibility>)>()
    {
        if light.enabled == 0 || hidden(visibility) {
            continue;
        }
        let Some(direction) = world(pose).transform_vector3(Vec3::NEG_Z).try_normalize() else { continue };
        let kind = LightKind::Directional { direction: direction.to_array() };
        let shines = push(&mut scene.lights, entity, light.color, light.intensity, kind);
        if shines && casts.is_some_and(|c| c.enabled != 0) && scene.shadow_light.is_none_or(|had| entity.id() < had.id()) {
            scene.shadow_light = Some(entity);
        }
    }
    for (entity, light, casts, pose, visibility) in
        &mut cx.world.query::<(Entity, &PointLight, Option<&ShadowLight>, Pose<'_>, Option<&Visibility>)>()
    {
        let position = Vec3::from(world(pose).translation);
        if light.enabled == 0 || hidden(visibility) || !(light.range > 0.0 && light.range.is_finite() && position.is_finite()) {
            continue;
        }
        let kind = LightKind::Point { position: position.to_array(), range: light.range };
        let shines = push(&mut scene.lights, entity, light.color, light.intensity, kind);
        if shines && casts.is_some_and(|c| c.enabled != 0) {
            scene.point_shadow_lights.push(entity);
        }
    }
    scene.point_shadow_lights.sort_unstable_by_key(|e| e.id());
    scene.shadow_configs.clear();
    for (entity, cfg) in &mut cx.world.query::<(Entity, &ShadowConfig)>() {
        scene.shadow_configs.push((entity, *cfg));
    }
    scene.shadow_configs.sort_unstable_by_key(|(e, _)| e.id());
    scene.lights.sort_unstable_by_key(|l| l.entity.id());
}

/// The poses of the meshes the core extraction listed, which are the visible ones.
fn pose(cx: &mut Ctx<'_>, scene: &mut Scene3DFrame, builder: &mut PoseBuilder, posed: &mut HashSet<Entity>) {
    builder.begin(&mut scene.poses);
    posed.clear();
    // static models cost nothing here
    if scene.assets.models.values().all(|m| m.model.rig.is_empty()) {
        return;
    }
    let Some(frame) = cx.resources.get::<RenderFrame>() else { return };
    let meshes = frame.d3.meshes.iter().chain(frame.windows.iter().flat_map(|w| &w.d3.meshes));
    for mesh in meshes {
        let Some(published) = scene.assets.models.get(&mesh.mesh.id).filter(|m| !m.model.rig.is_empty()) else { continue };
        if posed.insert(mesh.entity) {
            let player = cx.world.get::<&AnimationPlayer>(mesh.entity).ok();
            let layers = cx.world.get::<&AnimationLayers>(mesh.entity).ok();
            builder.add_layered(&mut scene.poses, mesh.entity, mesh.mesh.id, published, player.as_deref(), layers.as_deref());
        }
    }
    builder.finish(&mut scene.poses);
}

/// The components that can place a light, best first.
type Pose<'a> = (Option<&'a GlobalTransform3D>, Option<&'a Transform3D>, Option<&'a GlobalTransform>, Option<&'a Transform>);

/// As for meshes: the 3D pose, else the 2D one lifted into the z = 0 plane.
fn world((g3, t3, g2, t2): (Option<&GlobalTransform3D>, Option<&Transform3D>, Option<&GlobalTransform>, Option<&Transform>)) -> Affine3A {
    if let Some(a) = g3.map(GlobalTransform3D::affine).or_else(|| t3.map(Transform3D::affine)) {
        return a;
    }
    let position = g2.map(GlobalTransform::position).or_else(|| t2.map(|t| t.position)).unwrap_or_default();
    Affine3A::from_translation(position.extend(0.0))
}

fn hidden(v: Option<&Visibility>) -> bool {
    v.is_some_and(|v| v.visible == 0)
}

/// Lights that add nothing (or garbage) do not take a slot.
fn push(lights: &mut Vec<ExtractedLight>, entity: Entity, color: [f32; 3], intensity: f32, kind: LightKind) -> bool {
    let shines = intensity > 0.0 && intensity.is_finite() && color.iter().all(|c| c.is_finite());
    if shines {
        lights.push(ExtractedLight { entity, color, intensity, kind });
    }
    shines
}
