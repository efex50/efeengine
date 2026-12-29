//! One view: resolve assets, expand model parts into instances, cull, sort, batch and pick
//! lights. CPU only, deterministic, and free of heap allocation once the scratch is warm.

mod batches;
mod cull;
mod lights;
mod pose;
#[cfg(feature = "shadows")]
mod shadow;

use efeengine_core::glam::Mat4;
#[cfg(feature = "shadows")]
use efeengine_core::glam::Vec3;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{CameraView, MeshInstance};

#[cfg(feature = "sky")]
use crate::contract::Sky;
use crate::contract::{Batch, InstanceGpu, MAX_LIGHTS, PrepareError, PreparedView, Render3DStats, Scene3DFrame, ViewGpu};
#[cfg(feature = "shadows")]
use crate::contract::{LightKind, PreparedShadow};

pub use cull::Frustum;
pub(crate) use pose::evaluate_node_globals;
pub use pose::{PoseBuilder, clip_time};

/// Larger shadow maps are not made, whatever the settings say.
#[cfg(feature = "shadows")]
const MAX_SHADOW_MAP: u32 = 4096;

/// Buffers and warn-once latches kept between frames.
#[derive(Debug)]
pub struct PrepareScratch {
    /// The largest shadow map the device can make.
    pub(crate) max_shadow_map: u32,
    shadow_batches: Vec<Batch>,
    records: batches::Records,
    lights: lights::Ranked,
    instances: Vec<InstanceGpu>,
    batches: Vec<Batch>,
    warned_lights: bool,
    warned_degenerate: bool,
    #[cfg(not(feature = "skinning"))]
    warned_skinning: bool,
}

impl Default for PrepareScratch {
    fn default() -> Self {
        Self {
            max_shadow_map: u32::MAX,
            shadow_batches: Vec::new(),
            records: Default::default(),
            lights: Default::default(),
            instances: Vec::new(),
            batches: Vec::new(),
            warned_lights: false,
            warned_degenerate: false,
            #[cfg(not(feature = "skinning"))]
            warned_skinning: false,
        }
    }
}

impl PrepareScratch {
    /// Instances the next view can hold without allocating, 0 if a view's buffers were not
    /// given back.
    #[doc(hidden)]
    pub fn instance_capacity(&self) -> usize {
        self.instances.capacity()
    }

    /// Give the buffers of a drawn view back, so that the next [`prepare_view`] does not
    /// allocate. Without this it still works, with two allocations per view.
    pub fn recycle(&mut self, view: PreparedView) {
        if view.instances.capacity() > self.instances.capacity() {
            self.instances = view.instances;
        }
        if view.batches.capacity() > self.batches.capacity() {
            self.batches = view.batches;
        }
        if let Some(shadow) = view.shadow
            && shadow.batches.capacity() > self.shadow_batches.capacity()
        {
            self.shadow_batches = shadow.batches;
        }
    }
}

/// Turn one window's camera and meshes into draws. Deterministic: batches are ordered by
/// pipeline, material, geometry, and instances within one by entity id and part index, whatever
/// the order of `meshes`.
pub fn prepare_view(
    camera: &CameraView,
    meshes: &[MeshInstance],
    scene: &Scene3DFrame,
    scratch: &mut PrepareScratch,
) -> Result<PreparedView, PrepareError> {
    let mut stats = Render3DStats::default();
    let frustum = Frustum::new(Mat4::from_cols_array_2d(&camera.view_projection));
    #[cfg(feature = "shadows")]
    let caster = shadow_light(scene);
    #[cfg(feature = "shadows")]
    let mut fit = caster.and_then(|(direction, _)| {
        let settings = &scene.settings.shadows;
        let map_size = settings.map_size.clamp(16, MAX_SHADOW_MAP).min(scratch.max_shadow_map);
        shadow::Fit::new(camera, direction, settings, map_size)
    });
    #[cfg(feature = "shadows")]
    scratch.records.collect(&frustum, fit.as_mut(), meshes, scene, &mut stats);
    #[cfg(not(feature = "shadows"))]
    scratch.records.collect(&frustum, meshes, scene, &mut stats);

    let needed = scratch.records.len() as u64 * size_of::<InstanceGpu>() as u64;
    let limit = scene.settings.max_instance_bytes;
    if needed > limit {
        return Err(PrepareError::InstanceBudget { needed, limit });
    }

    let mut instances = std::mem::take(&mut scratch.instances);
    let mut draws = std::mem::take(&mut scratch.batches);
    let mut casters = std::mem::take(&mut scratch.shadow_batches);
    scratch.records.batch(&mut instances, &mut draws, &mut casters);
    stats.shadow_instances = casters.iter().map(|b| b.instance_count).sum();
    stats.shadow_draw_calls = casters.len() as u32;
    stats.instances = instances.len() as u32 - stats.shadow_instances;
    stats.draw_calls = draws.len() as u32;
    #[cfg(feature = "shadows")]
    let shadow = match (fit, caster) {
        (Some(fit), Some((_, slot))) if !casters.is_empty() => {
            let uniform = fit.uniform(&scene.settings.shadows, slot);
            Some(PreparedShadow { uniform, map_size: fit.map_size, batches: casters })
        }
        _ => {
            scratch.shadow_batches = casters;
            None
        }
    };
    #[cfg(not(feature = "shadows"))]
    let shadow = {
        scratch.shadow_batches = casters;
        None
    };

    let view = Mat4::from_cols_array_2d(&camera.view);
    let eye = view.inverse().w_axis.truncate();
    let mut uniform = ViewGpu {
        view_projection: camera.view_projection,
        view: camera.view,
        eye_exposure: eye.extend(scene.settings.exposure).to_array(),
        ambient: [scene.settings.ambient[0], scene.settings.ambient[1], scene.settings.ambient[2], 0.0],
        sky: sky_ambient(scene),
        ..ViewGpu::default()
    };
    let (selected, dropped) = scratch.lights.select(&scene.lights, eye, &mut uniform.lights);
    uniform.counts[0] = selected;
    stats.selected_lights = selected;
    stats.dropped_lights = dropped;

    if dropped > 0 && !scratch.warned_lights {
        scratch.warned_lights = true;
        global_warn(&format!("3D: {dropped} light(s) over the limit of {MAX_LIGHTS} are not drawn"));
    }
    if stats.degenerate_parts > 0 && !scratch.warned_degenerate {
        scratch.warned_degenerate = true;
        global_warn(&format!("3D: {} mesh part(s) with a flattened or non-finite transform are not drawn", stats.degenerate_parts));
    }
    #[cfg(not(feature = "skinning"))]
    if scratch.records.skipped_skinned > 0 && !scratch.warned_skinning {
        scratch.warned_skinning = true;
        global_warn(&format!("3D: {} skinned mesh part(s) skipped (the `skinning` feature is disabled)", scratch.records.skipped_skinned));
    }

    Ok(PreparedView { uniform, instances, batches: draws, stats, shadow })
}

/// Where the casting light goes and its slot among the view's lights, if it gets one.
#[cfg(feature = "shadows")]
fn shadow_light(scene: &Scene3DFrame) -> Option<(Vec3, u32)> {
    let casting = scene.shadow_light?;
    let (mut direction, mut slot) = (None, 0);
    // directional lights take the first slots, by entity id
    for light in &scene.lights {
        if let LightKind::Directional { direction: d } = light.kind {
            if light.entity == casting {
                direction = Some(Vec3::from_array(d));
            } else if light.entity.id() < casting.id() {
                slot += 1;
            }
        }
    }
    direction.filter(|_| (slot as usize) < MAX_LIGHTS).map(|d| (d, slot))
}

/// [`ViewGpu::sky`]: the mean colour of the sky that metals reflect.
#[cfg(feature = "sky")]
fn sky_ambient(scene: &Scene3DFrame) -> [f32; 4] {
    match scene.settings.sky {
        Sky::None => [0.0; 4],
        // the height of a uniformly spread direction is uniform, so the mean is the middle
        Sky::Gradient { top, bottom } => {
            let [r, g, b] = std::array::from_fn(|i| f32::midpoint(top[i], bottom[i]));
            [r, g, b, 1.0]
        }
        Sky::Cube { cubemap, intensity } => scene.assets.cubemaps.get(&cubemap.id).map_or([0.0; 4], |c| {
            let [r, g, b] = c.average.map(|v| v * intensity);
            [r, g, b, 1.0]
        }),
    }
}

#[cfg(not(feature = "sky"))]
fn sky_ambient(_scene: &Scene3DFrame) -> [f32; 4] {
    [0.0; 4]
}
