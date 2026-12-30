//! CPU assets: handles, revisions and budgets ([`store`](self)), and pending requests
//! (`loading`).
//!
//! Handles are nonzero ids, never reused while the store lives. A published revision is
//! immutable; a failed replacement keeps the previous one. Removing cancels pending work.

mod loading;
mod rig_query;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use efeengine_core::prelude::*;
use efeengine_core::render::Image;
use efeengine_platform::fs::{AssetStore, Key};

use crate::components::MaterialHandle;
use crate::contract::{
    AssetError, AssetSnapshot, Clip, Cubemap, CubemapHandle, Geometry, ImportError, ImportLimits, ImportWarning, ImportedModel,
    MaterialAsset, ModelAsset, ModelNode, ModelPart, PublishedCubemap, PublishedMaterial, PublishedModel, Sphere, Vertex,
};
use crate::import::{import_glb, model_bytes, validate_model};

use self::loading::Pending;

#[derive(Clone, Debug)]
pub enum AssetState {
    Loading,
    Ready {
        revision: u64,
    },
    /// No revision is available. (A failed replacement leaves the state `Ready`.)
    Failed(Arc<AssetError>),
}

#[derive(Debug)]
struct Entry {
    state: AssetState,
    revision: u64,
    bytes: u64,
    warnings: Vec<ImportWarning>,
    last_error: Option<Arc<AssetError>>,
}

impl Entry {
    fn loading() -> Self {
        Self { state: AssetState::Loading, revision: 0, bytes: 0, warnings: Vec::new(), last_error: None }
    }
}

/// Resource: the models, materials and cube maps of the game.
#[derive(Debug)]
pub struct Assets3D {
    limits: ImportLimits,
    budget: u64,
    /// Retained bytes of everything published.
    used: u64,
    workers: bool,
    snapshot: Arc<AssetSnapshot>,
    models: BTreeMap<u32, Entry>,
    materials: BTreeMap<u32, u64>,
    cubemaps: BTreeMap<u32, u64>,
    /// The next ids; 0 once used up.
    next_model: u32,
    next_material: u32,
    next_cubemap: u32,
    /// A `Mutex` only because streams are not `Sync`: always reached through `&mut self`.
    pending: Mutex<Vec<Pending>>,
}

impl Default for Assets3D {
    /// The [`trusted`](ImportLimits::trusted) limits: what a game adds is its own content.
    fn default() -> Self {
        Self {
            limits: ImportLimits::trusted(),
            budget: u64::MAX,
            used: 0,
            workers: true,
            snapshot: Arc::default(),
            models: BTreeMap::new(),
            materials: BTreeMap::new(),
            cubemaps: BTreeMap::new(),
            next_model: 1,
            next_material: 1,
            next_cubemap: 1,
            pending: Mutex::default(),
        }
    }
}

fn take_id(next: &mut u32) -> Result<u32, AssetError> {
    let id = *next;
    if id == 0 {
        return Err(AssetError::HandlesExhausted);
    }
    *next = id.checked_add(1).unwrap_or(0);
    Ok(id)
}

fn import_error(key: Option<&Key>, error: ImportError) -> AssetError {
    AssetError::Import { key: key.map(|k| k.as_str().to_owned()), error }
}

fn check_material(m: &MaterialAsset, image_count: usize) -> Result<(), AssetError> {
    let invalid = |why| Err(AssetError::InvalidMaterial(why));
    if image_count == 0 && (m.base_image.is_some() || m.mr_image.is_some() || m.normal_image.is_some()) {
        return invalid("a standalone material cannot have images");
    }
    for slot in [m.base_image, m.mr_image, m.normal_image].into_iter().flatten() {
        if slot.image as usize >= image_count {
            return invalid("image index is out of range");
        }
    }
    let unit = |v: f32| (0.0..=1.0).contains(&v);
    if !m.base_color.iter().copied().all(unit) || !unit(m.metallic) || !unit(m.roughness) {
        return invalid("colour, metallic and roughness have to be in [0, 1]");
    }
    if !m.normal_scale.is_finite() || !m.alpha_cutoff.is_none_or(|c| c.is_finite() && c >= 0.0) {
        return invalid("normal scale and alpha cutoff have to be finite, the cutoff not negative");
    }
    Ok(())
}

impl Assets3D {
    /// The limits of the following imports.
    pub fn limits(&self) -> &ImportLimits {
        &self.limits
    }

    /// Set [`ImportLimits::untrusted`] before loading files that did not ship with the game.
    pub fn set_limits(&mut self, limits: ImportLimits) {
        self.limits = limits;
    }

    /// Cap on the decoded models kept (`Render3DSettings::max_asset_bytes`).
    pub fn set_budget(&mut self, bytes: u64) {
        self.budget = bytes;
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// Retained bytes of the published models, materials and cube maps.
    pub fn used_bytes(&self) -> u64 {
        self.used
    }

    /// Whether requests decode on a platform worker where there is one (the default). Otherwise,
    /// and always in a single-threaded web build, they decode on the calling thread in steps.
    pub fn use_workers(&mut self, on: bool) {
        self.workers = on;
    }

    /// Room for `bytes` in place of `replaced`.
    fn fits(&self, bytes: u64, replaced: u64) -> Result<u64, AssetError> {
        let needed = self.used.saturating_sub(replaced).saturating_add(bytes);
        // shrinking is always allowed, also below a budget that was lowered
        if needed > self.budget && bytes > replaced {
            return Err(AssetError::Budget { needed, limit: self.budget });
        }
        Ok(needed)
    }

    /// Make `imported` the next revision of `id`, which has to have an entry.
    fn publish(&mut self, id: u32, imported: ImportedModel) -> Result<(), AssetError> {
        let bytes = model_bytes(&imported.model);
        let replaced = self.models.get(&id).ok_or(AssetError::UnknownHandle(id))?.bytes;
        let used = self.fits(bytes, replaced)?;
        let Some(entry) = self.models.get_mut(&id) else { return Err(AssetError::UnknownHandle(id)) };
        entry.revision += 1;
        entry.state = AssetState::Ready { revision: entry.revision };
        entry.bytes = bytes;
        entry.warnings = imported.warnings;
        entry.last_error = None;
        let published = Arc::new(PublishedModel::new(entry.revision, imported.model));
        self.used = used;
        Arc::make_mut(&mut self.snapshot).models.insert(id, published);
        Ok(())
    }

    /// Record why `id` did not get a new revision.
    fn fail(&mut self, id: u32, error: AssetError) {
        if let Some(entry) = self.models.get_mut(&id) {
            let error = Arc::new(error);
            if entry.revision == 0 {
                entry.state = AssetState::Failed(error.clone());
            }
            entry.last_error = Some(error);
        }
    }

    /// Import `bytes` (an embedded model) now.
    pub fn add_glb(&mut self, bytes: &[u8]) -> Result<MeshHandle, AssetError> {
        let imported = import_glb(bytes, &self.limits).map_err(|e| import_error(None, e))?;
        self.fits(model_bytes(&imported.model), 0)?;
        let id = take_id(&mut self.next_model)?;
        self.models.insert(id, Entry::loading());
        self.publish(id, imported)?;
        Ok(MeshHandle { id })
    }

    /// Validate and add a [`ModelAsset`] built in code, applying the same checks and limits as
    /// [`add_glb`](Self::add_glb). Tangents are generated automatically for normal-mapped
    /// geometries that have UVs and normals but no explicit tangents.
    pub fn add_model(&mut self, model: ModelAsset) -> Result<MeshHandle, AssetError> {
        let imported = validate_model(model, &self.limits).map_err(|e| import_error(None, e))?;
        self.fits(model_bytes(&imported.model), 0)?;
        let id = take_id(&mut self.next_model)?;
        self.models.insert(id, Entry::loading());
        self.publish(id, imported)?;
        Ok(MeshHandle { id })
    }

    /// Load `key` from `store` over the following updates. Failures, a missing asset included,
    /// show in [`state`](Self::state).
    pub fn request_glb(&mut self, store: Arc<dyn AssetStore>, key: Key) -> Result<MeshHandle, AssetError> {
        let id = take_id(&mut self.next_model)?;
        self.models.insert(id, Entry::loading());
        let pending = Pending::new(id, store, key, self.limits);
        self.pending_mut().push(pending);
        Ok(MeshHandle { id })
    }

    /// A new revision of a model, imported now. On error the previous one stays; a success also
    /// cancels a request still under way for this handle.
    pub fn replace_glb(&mut self, handle: MeshHandle, bytes: &[u8]) -> Result<(), AssetError> {
        let id = handle.id;
        if !self.models.contains_key(&id) {
            return Err(AssetError::UnknownHandle(id));
        }
        let error = match import_glb(bytes, &self.limits) {
            Ok(imported) => match self.publish(id, imported) {
                Ok(()) => {
                    self.cancel(id);
                    return Ok(());
                }
                Err(e) => e,
            },
            Err(e) => import_error(None, e),
        };
        // one copy to keep and one to return (`AssetError` is not `Clone`)
        let copy = match &error {
            AssetError::Import { error, .. } => import_error(None, error.clone()),
            &AssetError::Budget { needed, limit } => AssetError::Budget { needed, limit },
            _ => return Err(error),
        };
        // a handle whose first load is still under way keeps waiting for it
        if let Some(entry) = self.models.get_mut(&id) {
            entry.last_error = Some(Arc::new(copy));
        }
        Err(error)
    }

    /// A material without images, for [`MaterialHandle`] overrides.
    pub fn add_material(&mut self, material: MaterialAsset) -> Result<MaterialHandle, AssetError> {
        self.add_material_with_images(material, Vec::new())
    }

    /// A standalone material with owned images, usable for [`MaterialHandle`] overrides,
    /// [`ParticleEmitter`](crate::ParticleEmitter) and [`Decal`](crate::Decal).
    pub fn add_material_with_images(&mut self, material: MaterialAsset, images: Vec<Image>) -> Result<MaterialHandle, AssetError> {
        check_material(&material, images.len())?;
        let mut bytes = size_of::<MaterialAsset>() as u64;
        for image in &images {
            let (w, h) = image.size();
            if w == 0 || h == 0 || w > self.limits.image_dimension || h > self.limits.image_dimension {
                return Err(AssetError::InvalidMaterial("image dimensions are invalid or exceed the image limit"));
            }
            bytes = bytes.saturating_add(image.rgba8().len() as u64);
        }
        let used = self.fits(bytes, 0)?;
        let id = take_id(&mut self.next_material)?;
        self.used = used;
        self.materials.insert(id, bytes);
        let images = images.into_iter().map(Arc::new).collect();
        Arc::make_mut(&mut self.snapshot).materials.insert(id, Arc::new(PublishedMaterial { revision: 1, material, images }));
        Ok(MaterialHandle { id })
    }

    /// Validate and add a 1x1 XY quad facing `+Z` (upright UVs) with `material` and `images`.
    pub fn add_quad(&mut self, material: MaterialAsset, images: Vec<Image>) -> Result<MeshHandle, AssetError> {
        let vertices: Vec<Vertex> = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
            .into_iter()
            .map(|(x, y)| Vertex { position: [x, y, 0.0], normal: [0.0, 0.0, 1.0], uv: [x + 0.5, 0.5 - y], tangent: [1.0, 0.0, 0.0, 1.0] })
            .collect();
        let bounds = Sphere::of(&vertices);
        let model = ModelAsset {
            geometries: vec![Geometry { vertices, indices: vec![0, 1, 2, 0, 2, 3], bounds, skin: Vec::new() }],
            nodes: vec![ModelNode { parent: None, local: efeengine_core::glam::Mat4::IDENTITY.to_cols_array_2d() }],
            parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
            materials: vec![material],
            images: images.into_iter().map(Arc::new).collect(),
            ..ModelAsset::default()
        };
        self.add_model(model)
    }

    /// A sky for [`Sky::Cube`](crate::contract::Sky): [`Cubemap::from_faces`] or
    /// [`Cubemap::from_image`]. A face may be as large as an imported image
    /// ([`ImportLimits::image_dimension`]).
    pub fn add_cubemap(&mut self, cubemap: Cubemap) -> Result<CubemapHandle, AssetError> {
        if cubemap.size() > self.limits.image_dimension {
            return Err(AssetError::InvalidCubemap("a face is larger than the image limit"));
        }
        let bytes = cubemap.bytes();
        let used = self.fits(bytes, 0)?;
        let id = take_id(&mut self.next_cubemap)?;
        self.used = used;
        self.cubemaps.insert(id, bytes);
        let average = cubemap.average();
        Arc::make_mut(&mut self.snapshot).cubemaps.insert(id, Arc::new(PublishedCubemap { revision: 1, cubemap, average }));
        Ok(CubemapHandle { id })
    }

    /// `false` if there was no such cube map.
    pub fn remove_cubemap(&mut self, handle: CubemapHandle) -> bool {
        let Some(bytes) = self.cubemaps.remove(&handle.id) else { return false };
        self.used = self.used.saturating_sub(bytes);
        Arc::make_mut(&mut self.snapshot).cubemaps.remove(&handle.id);
        true
    }

    pub fn state(&self, handle: MeshHandle) -> Option<&AssetState> {
        self.models.get(&handle.id).map(|e| &e.state)
    }

    /// Why the last load or replacement of a model failed, until one succeeds.
    pub fn last_error(&self, handle: MeshHandle) -> Option<&Arc<AssetError>> {
        self.models.get(&handle.id)?.last_error.as_ref()
    }

    /// The animation clips of the current revision: names and lengths, in file order.
    pub fn clips(&self, handle: MeshHandle) -> &[Clip] {
        self.snapshot.models.get(&handle.id).map_or(&[], |m| &m.model.rig.clips)
    }

    /// The index of the first clip called `name`, for
    /// [`AnimationPlayer::clip`](crate::components::AnimationPlayer::clip).
    pub fn find_clip(&self, handle: MeshHandle, name: &str) -> Option<u32> {
        self.clips(handle).iter().position(|c| c.name == name).map(|i| i as u32)
    }

    /// The warnings of the import of the current revision.
    pub fn warnings(&self, handle: MeshHandle) -> &[ImportWarning] {
        self.models.get(&handle.id).map_or(&[], |e| &e.warnings)
    }

    /// `false` if there was no such model.
    pub fn remove(&mut self, handle: MeshHandle) -> bool {
        let Some(entry) = self.models.remove(&handle.id) else { return false };
        self.used = self.used.saturating_sub(entry.bytes);
        self.cancel(handle.id);
        if entry.revision != 0 {
            Arc::make_mut(&mut self.snapshot).models.remove(&handle.id);
        }
        true
    }

    /// `false` if there was no such material.
    pub fn remove_material(&mut self, handle: MaterialHandle) -> bool {
        let Some(bytes) = self.materials.remove(&handle.id) else { return false };
        self.used = self.used.saturating_sub(bytes);
        Arc::make_mut(&mut self.snapshot).materials.remove(&handle.id);
        true
    }

    /// What is ready now. The same `Arc` until something changes.
    pub fn snapshot(&self) -> Arc<AssetSnapshot> {
        self.snapshot.clone()
    }
}

/// The system that advances pending requests ([`Assets3D::update`]); the plugin adds it to
/// `PreUpdate`.
pub fn loading_system() -> impl FnMut(&mut Ctx<'_>) + 'static {
    |ctx| {
        if let Some(assets) = ctx.resources.get_mut::<Assets3D>() {
            assets.update();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::test_glb;

    #[test]
    fn handle_ids_run_out_instead_of_wrapping() {
        let mut assets = Assets3D { next_model: u32::MAX, ..Assets3D::default() };
        let glb = test_glb();
        assert_eq!(assets.add_glb(&glb).map(|h| h.id).ok(), Some(u32::MAX));
        assert!(matches!(assets.add_glb(&glb), Err(AssetError::HandlesExhausted)));
        assert!(assets.remove(MeshHandle { id: u32::MAX }));
        assert!(matches!(assets.add_glb(&glb), Err(AssetError::HandlesExhausted)));
    }
}
