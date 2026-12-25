//! One view: resolve assets, expand model parts into instances, cull, sort, batch and pick
//! lights. CPU only, deterministic, and free of heap allocation once the scratch is warm.

mod batches;
mod cull;
mod lights;

use efeengine_core::glam::Mat4;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{CameraView, MeshInstance};

use crate::contract::{Batch, InstanceGpu, PrepareError, PreparedView, Render3DStats, Scene3DFrame, ViewGpu};

pub use cull::Frustum;

/// Buffers and warn-once latches kept between frames.
#[derive(Debug, Default)]
pub struct PrepareScratch {
    records: batches::Records,
    lights: lights::Ranked,
    instances: Vec<InstanceGpu>,
    batches: Vec<Batch>,
    warned_lights: bool,
    warned_degenerate: bool,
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
    scratch.records.collect(&frustum, meshes, scene, &mut stats);

    let needed = scratch.records.len() as u64 * size_of::<InstanceGpu>() as u64;
    let limit = scene.settings.max_instance_bytes;
    if needed > limit {
        return Err(PrepareError::InstanceBudget { needed, limit });
    }

    let mut instances = std::mem::take(&mut scratch.instances);
    let mut draws = std::mem::take(&mut scratch.batches);
    scratch.records.batch(&mut instances, &mut draws);
    stats.instances = instances.len() as u32;
    stats.draw_calls = draws.len() as u32;

    let view = Mat4::from_cols_array_2d(&camera.view);
    let eye = view.inverse().w_axis.truncate();
    let mut uniform = ViewGpu {
        view_projection: camera.view_projection,
        view: camera.view,
        eye_exposure: eye.extend(scene.settings.exposure).to_array(),
        ambient: [scene.settings.ambient[0], scene.settings.ambient[1], scene.settings.ambient[2], 0.0],
        ..ViewGpu::default()
    };
    let (selected, dropped) = scratch.lights.select(&scene.lights, eye, &mut uniform.lights);
    uniform.counts[0] = selected;
    stats.selected_lights = selected;
    stats.dropped_lights = dropped;

    if dropped > 0 && !scratch.warned_lights {
        scratch.warned_lights = true;
        global_warn(&format!("3D: {dropped} light(s) over the limit of {} are not drawn", crate::contract::MAX_LIGHTS));
    }
    if stats.degenerate_parts > 0 && !scratch.warned_degenerate {
        scratch.warned_degenerate = true;
        global_warn(&format!("3D: {} mesh part(s) with a flattened or non-finite transform are not drawn", stats.degenerate_parts));
    }

    Ok(PreparedView { uniform, instances, batches: draws, stats })
}
