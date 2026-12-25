//! Per-window intermediate targets (colour A, sampled depth, lazy colour B) and bind groups for
//! full-screen post-processing effects (design section 6).

use std::collections::{BTreeMap, HashSet};

use efeengine_core::prelude::global_warn;
use efeengine_core::wgpu;

use crate::contract::DEPTH_FORMAT;
use crate::shader::ShaderId;

/// Offscreen scene colour format when one or more ready effects run.
pub(super) const SCENE_COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const BYTES_PER_PIXEL: u64 = 4;

type CachedBindGroup = (u64, u64, u64, wgpu::BindGroup);

struct TargetEntry {
    size: (u32, u32),
    format: wgpu::TextureFormat,
    generation: u64,
    color_a: wgpu::TextureView,
    depth: wgpu::TextureView,
    color_b: Option<wgpu::TextureView>,
    bytes: u64,
    /// Keyed by `(effect_id, src_slot)` where `src_slot` is `0` for A and `1` for B.
    /// Value stores `(target_generation, param_buffer_gen, param_offset, bind_group)`.
    bind_groups: BTreeMap<(ShaderId, u8), CachedBindGroup>,
}

/// Manages offscreen attachments keyed by window, size and surface format.
#[derive(Default)]
pub(super) struct PostTargets {
    entries: BTreeMap<u32, TargetEntry>,
    /// Last seen surface format of each live window, used to purge stale pipeline formats.
    window_formats: BTreeMap<u32, wgpu::TextureFormat>,
    /// Per-window latch so an allocation/budget failure logs only once until it recovers or resizes.
    warned_budget: BTreeMap<u32, (u32, u32)>,
    next_generation: u64,
}

impl PostTargets {
    pub(super) fn needed_bytes(size: (u32, u32), need_b: bool) -> u64 {
        let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
        let textures = if need_b { 3 } else { 2 };
        pixels.saturating_mul(BYTES_PER_PIXEL).saturating_mul(textures)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.entries.values().map(|e| e.bytes).sum()
    }

    pub(super) fn texture_count(&self) -> usize {
        self.entries.values().map(|e| if e.color_b.is_some() { 3 } else { 2 }).sum()
    }

    pub(super) fn projected_bytes(&self, window: u32, size: (u32, u32), need_b: bool) -> u64 {
        let others: u64 = self.entries.iter().filter(|&(&w, _)| w != window).map(|(_, e)| e.bytes).sum();
        others.saturating_add(Self::needed_bytes(size, need_b))
    }

    pub(super) fn note_window(&mut self, window: u32, format: wgpu::TextureFormat, live: &[u32]) {
        self.window_formats.insert(window, format);
        self.retain_windows(|w| w == window || live.is_empty() || live.contains(&w));
    }

    pub(super) fn retain_windows(&mut self, keep: impl Fn(u32) -> bool) {
        self.entries.retain(|&w, _| keep(w));
        self.window_formats.retain(|&w, _| keep(w));
        self.warned_budget.retain(|&w, _| keep(w));
    }

    pub(super) fn active_formats(&self) -> HashSet<wgpu::TextureFormat> {
        self.window_formats.values().copied().collect()
    }

    pub(super) fn drop_window(&mut self, window: u32) {
        self.entries.remove(&window);
        self.warned_budget.remove(&window);
    }

    pub(super) fn clear_targets(&mut self) {
        self.entries.clear();
        self.warned_budget.clear();
    }

    pub(super) fn warn_once(&mut self, window: u32, size: (u32, u32), message: &str) {
        if self.warned_budget.get(&window) != Some(&size) {
            self.warned_budget.insert(window, size);
            global_warn(&format!("render3d, window {window}: {message}"));
        }
    }

    pub(super) fn check_dimensions(device: &wgpu::Device, size: (u32, u32)) -> Result<(), String> {
        let limit = device.limits().max_texture_dimension_2d;
        if size.0 > limit || size.1 > limit {
            return Err(format!("post-processing targets of {}x{} exceed max_texture_dimension_2d ({limit})", size.0, size.1));
        }
        Ok(())
    }

    /// Ensure A and sampled depth (and lazily B when `need_b`) exist for `(window, size, format)`.
    pub(super) fn ensure(&mut self, device: &wgpu::Device, window: u32, size: (u32, u32), format: wgpu::TextureFormat, need_b: bool) {
        let recreate = self.entries.get(&window).is_none_or(|e| e.size != size || e.format != format);
        if recreate {
            self.next_generation = self.next_generation.wrapping_add(1);
            let generation = self.next_generation;
            let color_a = color_view(device, "render3d post A", size);
            let depth = depth_view(device, size);
            let color_b = need_b.then(|| color_view(device, "render3d post B", size));
            let bytes = Self::needed_bytes(size, need_b);
            self.entries
                .insert(window, TargetEntry { size, format, generation, color_a, depth, color_b, bytes, bind_groups: BTreeMap::new() });
        } else if let Some(entry) = self.entries.get_mut(&window) {
            if need_b && entry.color_b.is_none() {
                entry.color_b = Some(color_view(device, "render3d post B", size));
                entry.bytes = Self::needed_bytes(size, true);
                self.next_generation = self.next_generation.wrapping_add(1);
                entry.generation = self.next_generation;
            } else if !need_b && entry.color_b.is_some() {
                entry.color_b = None;
                entry.bind_groups.retain(|&(_, src_slot), _| src_slot == 0);
                entry.bytes = Self::needed_bytes(size, false);
            }
        }
        self.warned_budget.remove(&window);
    }

    /// Get cached (or create) the group-1 bind group for effect `id` sampling from `src_is_b`.
    pub(super) fn prepare_effect_group(
        &mut self,
        device: &wgpu::Device,
        window: u32,
        effect_id: ShaderId,
        src_is_b: bool,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        param_buffer: &wgpu::Buffer,
        param_buffer_gen: u64,
        param_offset: u64,
        param_size: u64,
    ) {
        let Some(entry) = self.entries.get_mut(&window) else { return };
        let src_slot = u8::from(src_is_b);
        let target_gen = entry.generation;
        if entry
            .bind_groups
            .get(&(effect_id, src_slot))
            .is_some_and(|&(tg, pg, off, _)| tg == target_gen && pg == param_buffer_gen && off == param_offset)
        {
            return;
        }
        let color = if src_is_b {
            let Some(b) = entry.color_b.as_ref() else { return };
            b
        } else {
            &entry.color_a
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render3d effect"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(color) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&entry.depth) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: param_buffer,
                        offset: param_offset,
                        size: wgpu::BufferSize::new(param_size),
                    }),
                },
            ],
        });
        entry.bind_groups.insert((effect_id, src_slot), (target_gen, param_buffer_gen, param_offset, group));
    }

    pub(super) fn views(&self, window: u32) -> Option<(&wgpu::TextureView, &wgpu::TextureView, Option<&wgpu::TextureView>)> {
        let e = self.entries.get(&window)?;
        Some((&e.color_a, &e.depth, e.color_b.as_ref()))
    }

    pub(super) fn effect_group(&self, window: u32, effect_id: ShaderId, src_is_b: bool) -> Option<&wgpu::BindGroup> {
        let e = self.entries.get(&window)?;
        e.bind_groups.get(&(effect_id, u8::from(src_is_b))).map(|(_, _, _, g)| g)
    }

    /// Drop cached effect bind groups referencing shader ids no longer live.
    pub(super) fn retain_shaders(&mut self, keep: impl Fn(ShaderId) -> bool) {
        for entry in self.entries.values_mut() {
            entry.bind_groups.retain(|&(id, _), _| keep(id));
        }
    }
}

fn color_view(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn depth_view(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("render3d post depth"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

pub(super) fn clear_color_attachment(view: &wgpu::TextureView, clear_color: [f32; 4]) -> wgpu::RenderPassColorAttachment<'_> {
    let [r, g, b, a] = clear_color;
    wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 }),
            store: wgpu::StoreOp::Store,
        },
    }
}

pub(super) fn run_effect_pass(
    encoder: &mut wgpu::CommandEncoder,
    dst: wgpu::RenderPassColorAttachment<'_>,
    pipeline: &wgpu::RenderPipeline,
    view_group: &wgpu::BindGroup,
    effect_group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("render3d effect"),
        color_attachments: &[Some(dst)],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, view_group, &[]);
    pass.set_bind_group(1, effect_group, &[]);
    pass.draw(0..3, 0..1);
}

pub(super) enum DepthSlot<'a> {
    Borrowed(&'a wgpu::TextureView, wgpu::StoreOp),
    Owned(wgpu::TextureView),
}

impl DepthSlot<'_> {
    pub(super) fn as_attachment(&self) -> wgpu::RenderPassDepthStencilAttachment<'_> {
        let (view, store) = match self {
            DepthSlot::Borrowed(view, store) => (*view, *store),
            DepthSlot::Owned(view) => (view, wgpu::StoreOp::Discard),
        };
        wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }),
            stencil_ops: None,
        }
    }
}

pub(super) fn prepare_post_groups(
    device: &wgpu::Device,
    post: &mut PostTargets,
    window: u32,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    need_b: bool,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    param_buffer: (u64, &wgpu::Buffer),
    param_size: u64,
    effects: impl IntoIterator<Item = (ShaderId, u64, bool)>,
) {
    post.ensure(device, window, size, format, need_b);
    for (id, offset, src_is_b) in effects {
        post.prepare_effect_group(device, window, id, src_is_b, layout, sampler, param_buffer.1, param_buffer.0, offset, param_size);
    }
}
