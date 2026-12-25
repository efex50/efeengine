//! The forward renderer in the engine's `Renderer3D` slot: one pass with a depth buffer per
//! window, before the 2D pass. Only what WebGL2 can do: uniform buffers, sliced instance
//! buffers, base vertex and first instance 0.

mod cache;
mod pipelines;
mod targets;

use std::collections::BTreeMap;

use efeengine_core::bytemuck;
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Frame3D, Gpu, Renderer3D, Target, TextureChanges};
use efeengine_core::wgpu;

use cache::Cache;
pub use cache::Residency;
use pipelines::Pipelines;
use targets::Targets;

use crate::contract::{DEPTH_FORMAT, InstanceGpu, PassKind, PreparedView, Render3DStats, RenderError, Scene3DFrame, ViewGpu};
use crate::prepare::{PrepareScratch, prepare_view};
use crate::settings::{Diagnostics, Render3DStatus};

/// Instances the buffer holds at least.
const MIN_INSTANCES: u64 = 64;

/// Everything that belongs to one device.
struct State {
    pipelines: Pipelines,
    cache: Cache,
    targets: Targets,
    view_uniform: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    instances: Option<wgpu::Buffer>,
}

impl State {
    fn new(gpu: &Gpu<'_>) -> Self {
        let pipelines = Pipelines::new(gpu.device);
        let view_uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d view"),
            size: size_of::<ViewGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d view"),
            layout: &pipelines.view_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: view_uniform.as_entire_binding() }],
        });
        Self { cache: Cache::new(gpu.device, gpu.queue), targets: Targets::default(), pipelines, view_uniform, view_group, instances: None }
    }

    /// Write the view's instances, growing the buffer geometrically up to `limit` bytes.
    fn upload_instances(&mut self, gpu: &Gpu<'_>, instances: &[InstanceGpu], limit: u64) -> Result<u64, RenderError> {
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        let needed = bytes.len() as u64;
        let limit = limit.min(gpu.device.limits().max_buffer_size);
        if needed > limit {
            return Err(RenderError::Budget { what: "instance data", needed, limit });
        }
        if needed == 0 {
            return Ok(0);
        }
        let had = self.instances.as_ref().map_or(0, wgpu::Buffer::size);
        if needed > had {
            let size = (had * 2).max(MIN_INSTANCES * size_of::<InstanceGpu>() as u64).min(limit).max(needed);
            self.instances = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("render3d instances"),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.instances {
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        Ok(needed)
    }
}

/// Draws the [`Scene3DFrame`] of each window.
pub struct ForwardRenderer {
    diagnostics: Diagnostics,
    scratch: PrepareScratch,
    state: Option<State>,
    /// Windows whose last draw failed, and why.
    failed: BTreeMap<u32, String>,
}

impl std::fmt::Debug for ForwardRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForwardRenderer").field("failed", &self.failed).finish_non_exhaustive()
    }
}

impl ForwardRenderer {
    pub fn new(diagnostics: Diagnostics) -> Self {
        Self { diagnostics, scratch: PrepareScratch::default(), state: None, failed: BTreeMap::new() }
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    /// The instances the preparation buffers hold without growing.
    #[doc(hidden)]
    pub fn scratch_capacity(&self) -> usize {
        self.scratch.instance_capacity()
    }

    /// What is on the device now.
    pub fn residency(&self) -> Residency {
        let Some(s) = &self.state else { return Residency::default() };
        Residency {
            pipelines: s.pipelines.len(),
            targets: s.targets.len(),
            instance_capacity: s.instances.as_ref().map_or(0, wgpu::Buffer::size),
            ..s.cache.residency()
        }
    }

    /// The second half of `render`: upload and draw a prepared view of `scene` into the window
    /// `gpu.window`, clearing to `clear_color` if `target.clear`. The target is initialised
    /// whatever goes wrong; a batch that cannot be drawn is left out and reported through the
    /// [`Diagnostics`].
    #[doc(hidden)]
    pub fn draw(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, clear_color: [f32; 4], scene: &Scene3DFrame, view: &PreparedView) {
        if gpu.size.0 == 0 || gpu.size.1 == 0 {
            return;
        }
        let Some(state) = &mut self.state else {
            clear(gpu, target, clear_color);
            self.report(gpu.window, Some("the renderer has not been initialised".into()));
            return;
        };
        let live = &scene.live_windows;
        state.targets.retain(|w| w == gpu.window || live.is_empty() || live.contains(&w));
        self.failed.retain(|w, _| live.is_empty() || live.contains(w));

        let mut error = None;
        let mut stats = view.stats;
        state.cache.begin(&scene.assets, scene.settings.max_gpu_bytes);
        let instance_bytes = match state.upload_instances(gpu, &view.instances, scene.settings.max_instance_bytes) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                error = Some(e.to_string());
                None
            }
        };
        gpu.queue.write_buffer(&state.view_uniform, 0, bytemuck::bytes_of(&view.uniform));

        // Uploads first: the pass borrows the caches.
        let mut ready = Vec::with_capacity(view.batches.len());
        for batch in view.batches.iter().filter(|_| instance_bytes.is_some()) {
            let end = batch.first_instance.checked_add(batch.instance_count);
            if batch.instance_count == 0 || end.is_none_or(|end| end as usize > view.instances.len()) {
                continue;
            }
            let (Some(geometry), Some(material)) = (scene.assets.geometry(batch.geometry), scene.assets.material(batch.material)) else {
                stats.missing_assets += 1;
                continue;
            };
            let layout = &state.pipelines.material_layout;
            let uploaded = state
                .cache
                .geometry(gpu.device, batch.geometry, geometry)
                .and_then(|()| state.cache.material(gpu.device, gpu.queue, layout, &scene.assets, batch.material, material));
            match uploaded {
                Ok(()) => {
                    let key = batch.pipeline.pipeline(gpu.surface_format, DEPTH_FORMAT, 1, PassKind::Color);
                    state.pipelines.get(gpu.device, key);
                    ready.push((key, batch));
                }
                Err(e) => error = error.or(Some(e.to_string())),
            }
        }

        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d") });
        let (mut draws, mut instances) = (0, 0);
        {
            let State { pipelines, cache, targets, view_group, instances: buffer, .. } = state;
            let depth = targets.depth(gpu.device, gpu.window, gpu.size);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("render3d forward"),
                color_attachments: &[Some(color_attachment(target, clear_color))],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &*view_group, &[]);
            for (key, batch) in ready {
                let (Some(geometry), Some(material), Some(buffer)) =
                    (cache.get_geometry(batch.geometry), cache.get_material(batch.material), buffer.as_ref())
                else {
                    continue;
                };
                let stride = size_of::<InstanceGpu>() as u64;
                let start = u64::from(batch.first_instance) * stride;
                let end = start + u64::from(batch.instance_count) * stride;
                pass.set_pipeline(pipelines.get(gpu.device, key));
                pass.set_bind_group(1, material, &[]);
                pass.set_vertex_buffer(0, geometry.vertices.slice(..));
                pass.set_vertex_buffer(1, buffer.slice(start..end));
                pass.set_index_buffer(geometry.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..batch.index_count.min(geometry.index_count), 0, 0..batch.instance_count);
                draws += 1;
                instances += batch.instance_count;
            }
        }
        // Submitted per window, so the next one may overwrite the shared buffers.
        gpu.queue.submit([encoder.finish()]);

        stats.draw_calls = draws;
        stats.instances = instances;
        stats.uploaded_bytes = instance_bytes.unwrap_or(0) + size_of::<ViewGpu>() as u64 + state.cache.uploaded;
        self.diagnostics.publish(gpu.window, stats);
        self.report(gpu.window, error);
    }

    fn report(&mut self, window: u32, error: Option<String>) {
        match error {
            Some(e) => {
                if self.failed.get(&window) != Some(&e) {
                    global_warn(&format!("render3d, window {window}: {e}"));
                }
                self.failed.insert(window, e);
            }
            None => {
                self.failed.remove(&window);
            }
        }
        let status = match self.failed.values().next() {
            Some(e) => Render3DStatus::Failed(e.clone()),
            None => Render3DStatus::Ready,
        };
        self.diagnostics.set_status(status);
    }
}

fn color_attachment<'a>(target: &Target<'a>, clear_color: [f32; 4]) -> wgpu::RenderPassColorAttachment<'a> {
    wgpu::RenderPassColorAttachment {
        view: target.view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations { load: target.load_op(clear_color), store: wgpu::StoreOp::Store },
    }
}

/// Initialise the target when there is nothing to draw.
fn clear(gpu: &Gpu<'_>, target: &Target<'_>, clear_color: [f32; 4]) {
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render3d clear") });
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d clear"),
        color_attachments: &[Some(color_attachment(target, clear_color))],
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);
}

impl Renderer3D for ForwardRenderer {
    fn init(&mut self, gpu: &Gpu<'_>) {
        // A new device: nothing made on the old one survives.
        self.state = Some(State::new(gpu));
        self.failed.clear();
        self.diagnostics.set_status(Render3DStatus::Ready);
    }

    fn resize(&mut self, gpu: &Gpu<'_>) {
        if let Some(s) = &mut self.state {
            s.targets.retain(|w| w != gpu.window);
        }
    }

    // The dispatcher expects the target to be initialised by this call.
    fn render(&mut self, gpu: &Gpu<'_>, target: &Target<'_>, frame: &Frame3D, _textures: &TextureChanges) {
        if gpu.size.0 == 0 || gpu.size.1 == 0 {
            return;
        }
        let clear_color = frame.camera.as_ref().map_or([0.0, 0.0, 0.0, 1.0], |c| c.clear_color);
        let (Some(camera), Some(scene)) = (&frame.camera, frame.data::<Scene3DFrame>()) else {
            clear(gpu, target, clear_color);
            // without a camera there is nothing to report: it is not an error
            if frame.camera.is_some() {
                self.report(gpu.window, Some("the frame carries no 3D scene (is Render3DPlugin installed?)".into()));
            }
            return;
        };
        match prepare_view(camera, &frame.meshes, scene, &mut self.scratch) {
            Ok(view) => {
                self.draw(gpu, target, clear_color, scene, &view);
                self.scratch.recycle(view);
            }
            Err(e) => {
                clear(gpu, target, clear_color);
                self.diagnostics.publish(gpu.window, Render3DStats::default());
                self.report(gpu.window, Some(e.to_string()));
            }
        }
    }
}
