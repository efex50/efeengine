//! The sky pass: its pipelines and uniform. Cube textures live in the cache, within the budget.

use std::collections::HashMap;

use efeengine_core::bytemuck;
use efeengine_core::glam::{Mat4, Vec4};
use efeengine_core::wgpu;

use super::cache::Cache;
use super::pipelines::{group_layout, pipeline_layout, uniform_entry};
use crate::contract::{AssetSnapshot, CubemapHandle, DEPTH_FORMAT, RenderError, Sky, SkyGpu, ViewGpu};

pub(super) struct SkyPass {
    module: wgpu::ShaderModule,
    uniform: wgpu::Buffer,
    gradient_layout: wgpu::BindGroupLayout,
    cube_layout: wgpu::BindGroupLayout,
    gradient: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    pipelines: HashMap<(wgpu::TextureFormat, bool), wgpu::RenderPipeline>,
}

/// What [`SkyPass::draw`] needs, made before the pass borrows everything.
#[derive(Clone, Copy)]
pub(super) struct SkyDraw {
    format: wgpu::TextureFormat,
    cube: Option<CubemapHandle>,
}

/// Generated sky WGSL.
#[doc(hidden)]
pub const SKY_WGSL: &str = include_str!(concat!(env!("OUT_DIR"), "/sky.wgsl"));

impl SkyPass {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("render3d sky"),
            source: wgpu::ShaderSource::Wgsl(SKY_WGSL.into()),
        });
        let entry = uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, size_of::<SkyGpu>());
        let gradient_layout = group_layout(device, "render3d sky gradient", &[entry]);
        let cube_layout = group_layout(
            device,
            "render3d sky cube",
            &[
                entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render3d sky"),
            size: size_of::<SkyGpu>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gradient = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d sky gradient"),
            layout: &gradient_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("render3d sky"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        Self { module, uniform, gradient_layout, cube_layout, gradient, sampler, pipelines: HashMap::new() }
    }

    /// Upload what the sky needs. `None`: the clear colour stays (no sky, or its cube map is not
    /// in the snapshot, which counts in `missing`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cache: &mut Cache,
        format: wgpu::TextureFormat,
        sky: Sky,
        assets: &AssetSnapshot,
        view: &ViewGpu,
        missing: &mut u32,
    ) -> Result<Option<SkyDraw>, RenderError> {
        let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
        let (cube, top, bottom) = match sky {
            Sky::None => return Ok(None),
            Sky::Gradient { top, bottom } => (None, rgb(top), rgb(bottom)),
            Sky::Cube { cubemap, intensity } => {
                let Some(published) = assets.cubemaps.get(&cubemap.id) else {
                    *missing += 1;
                    return Ok(None);
                };
                let (layout, sampler) = (&self.cube_layout, &self.sampler);
                cache.cubemap(device, queue, cubemap.id, published, layout, sampler, &self.uniform)?;
                (Some(cubemap), rgb([intensity; 3]), [0.0; 4])
            }
        };
        // rotation only: the sky is infinitely far, moving the camera does not move it
        let camera = Mat4::from_cols_array_2d(&view.view);
        let projection = Mat4::from_cols_array_2d(&view.view_projection) * camera.inverse();
        let turn = Mat4::from_cols(camera.x_axis, camera.y_axis, camera.z_axis, Vec4::W);
        let uniform = SkyGpu { inverse_view_projection: (projection * turn).inverse().to_cols_array_2d(), top, bottom, padding: [0.0; 4] };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let cubic = cube.is_some();
        if !self.pipelines.contains_key(&(format, cubic)) {
            let pipeline = self.create(device, format, cubic);
            self.pipelines.insert((format, cubic), pipeline);
        }
        Ok(Some(SkyDraw { format, cube }))
    }

    /// After the opaque surfaces: only pixels still at the far plane pass.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cache: &Cache, draw: SkyDraw) {
        let group = match draw.cube {
            None => Some(&self.gradient),
            Some(handle) => cache.get_cubemap(handle.id),
        };
        let (Some(group), Some(pipeline)) = (group, self.pipelines.get(&(draw.format, draw.cube.is_some()))) else { return };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn create(&self, device: &wgpu::Device, format: wgpu::TextureFormat, cube: bool) -> wgpu::RenderPipeline {
        let (group, entry) = if cube { (&self.cube_layout, "fs_cube") } else { (&self.gradient_layout, "fs_gradient") };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("render3d sky"),
            layout: Some(&pipeline_layout(device, &[group])),
            vertex: wgpu::VertexState {
                module: &self.module,
                entry_point: Some("vs_sky"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}
