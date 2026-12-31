//! Per-shader group-2 bind group cache for sprite shader textures.
//!
//! Each sprite shader that binds at least one group-2 slot gets a single bind group covering all 4
//! `(texture, sampler)` pairs. Empty or missing slots bind texture id `0` (the 1x1 white texture
//! in [`GpuTextures`]). Bind groups are rebuilt only when a resolved handle id, its
//! [`GpuTextures::generation`], or a slot's sampler mode changes. Steady frames do not allocate or
//! recreate bind groups.

use std::collections::BTreeMap;

use efeengine_core::render::GpuTextures;
use efeengine_core::wgpu;
use efeengine_shaders::shader::MAX_SPRITE_TEXTURES;
use efeengine_shaders::{ShaderDraw, ShaderId};

use crate::pipelines::{SharedResources, sampler_index};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TextureBindKey {
    /// `(resolved_handle_id, gpu_generation)` per slot (`0` = 1x1 white fallback).
    slots: [(u32, u64); MAX_SPRITE_TEXTURES],
    /// Index into `SharedResources::samplers` per slot.
    samplers: [u8; MAX_SPRITE_TEXTURES],
}

struct CachedTextureBind {
    key: TextureBindKey,
    bind_group: wgpu::BindGroup,
}

/// Caches group-2 texture+sampler bind groups for active textured sprite shaders.
///
/// Owned by [`SpriteGpu`](super::SpriteGpu), so recreating the renderer (`init`) discards every
/// cached bind group even when `GpuTextures`'s generation counter restarts at 1.
#[derive(Default)]
pub(super) struct TextureBindCache {
    entries: BTreeMap<ShaderId, CachedTextureBind>,
    rebuilds: u64,
}

impl TextureBindCache {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn get(&self, id: ShaderId) -> Option<&wgpu::BindGroup> {
        self.entries.get(&id).map(|e| &e.bind_group)
    }

    pub(super) fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// Drop entries for inactive shaders and rebuild bind groups only for `needed_ids` whose
    /// resolved `(handle, generation, sampler)` key changed.
    pub(super) fn sync(
        &mut self,
        device: &wgpu::Device,
        shared: &SharedResources,
        textures: &GpuTextures,
        active: &BTreeMap<ShaderId, ShaderDraw>,
        needed_ids: &[ShaderId],
    ) {
        self.entries.retain(|id, _| active.get(id).is_some_and(|d| d.source.texture_slots != 0));
        let white_gen = textures.generation(0);
        for &id in needed_ids {
            let Some(draw) = active.get(&id) else { continue };
            if draw.source.texture_slots == 0 {
                continue;
            }
            let mut key = TextureBindKey { slots: [(0, white_gen); MAX_SPRITE_TEXTURES], samplers: [0; MAX_SPRITE_TEXTURES] };
            for slot in 0..MAX_SPRITE_TEXTURES {
                key.samplers[slot] = sampler_index(draw.source.texture_modes[slot].0, draw.source.texture_modes[slot].1);
                if slot < draw.source.texture_count {
                    let req = draw.textures[slot].id;
                    if req != 0 {
                        let tex_gen = textures.generation(req);
                        if tex_gen != 0 {
                            key.slots[slot] = (req, tex_gen);
                        }
                    }
                }
            }
            if self.entries.get(&id).is_some_and(|e| e.key == key) {
                continue;
            }
            let Some(white_view) = textures.view(0) else {
                continue;
            };
            let views = std::array::from_fn::<wgpu::TextureView, MAX_SPRITE_TEXTURES, _>(|slot| {
                let resolved_id = key.slots[slot].0;
                if resolved_id == 0 { white_view.clone() } else { textures.view(resolved_id).unwrap_or_else(|| white_view.clone()) }
            });
            let mut entries = Vec::with_capacity(MAX_SPRITE_TEXTURES * 2);
            for (slot, view) in views.iter().enumerate() {
                let b = (slot * 2) as u32;
                entries.push(wgpu::BindGroupEntry { binding: b, resource: wgpu::BindingResource::TextureView(view) });
                entries.push(wgpu::BindGroupEntry {
                    binding: b + 1,
                    resource: wgpu::BindingResource::Sampler(&shared.samplers[key.samplers[slot] as usize]),
                });
            }
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sprite-shaders textures"),
                layout: &shared.textures_layout,
                entries: &entries,
            });
            self.entries.insert(id, CachedTextureBind { key, bind_group });
            self.rebuilds = self.rebuilds.wrapping_add(1);
        }
    }
}
