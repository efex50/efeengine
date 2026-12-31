//! `AssetHandler` owning mod assets under `shaders/` (design sections 4 and 9).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use efeengine_core::ecs::Resources;
use efeengine_core::efemod::Manifest;
use efeengine_core::mods::{AssetHandler, Grant};
use efeengine_core::prelude::global_warn;
use efeengine_core::render::{Image, Textures};
use efeengine_core::scripting::ModuleId;

use crate::shader::{
    MAX_SPRITE_TEXTURE_BYTES, MAX_SPRITE_TEXTURE_FILE_BYTES, ShaderOwner, TrustLevel, ValidatedShader, validate_shader_with_limits,
};

use super::manifest::{ShaderDecl, parse_shader_decls};
use super::png::{check_png_header, decode_png, decoded_rgba_bytes};
use super::state::{ShaderModState, access_from_permissions};

const SHADERS_PREFIX: &str = "shaders/";
const MAX_CACHE_ENTRIES: usize = 16;
const MAX_CACHE_BYTES: usize = 1024 * 1024;
const MAX_TEX_CACHE_ENTRIES: usize = 8;

struct CachedValidation {
    decl: ShaderDecl,
    bytes: Vec<u8>,
    validated: Arc<ValidatedShader>,
}

struct CachedTexture {
    bytes: Vec<u8>,
    decoded_bytes: usize,
    image: Arc<Image>,
}

pub(crate) struct ShaderAssetHandler {
    state: ShaderModState,
    cache: VecDeque<CachedValidation>,
    cached_bytes: usize,
    tex_cache: VecDeque<CachedTexture>,
    cached_tex_bytes: usize,
}

impl ShaderAssetHandler {
    pub(crate) fn new(state: ShaderModState) -> Self {
        Self { state, cache: VecDeque::new(), cached_bytes: 0, tex_cache: VecDeque::new(), cached_tex_bytes: 0 }
    }

    fn cache_get(&self, decl: &ShaderDecl, bytes: &[u8]) -> Option<Arc<ValidatedShader>> {
        self.cache.iter().find(|entry| entry.bytes == bytes && entry.decl.same_for_cache(decl)).map(|entry| Arc::clone(&entry.validated))
    }

    fn cache_put(&mut self, decl: ShaderDecl, bytes: &[u8], validated: Arc<ValidatedShader>) {
        if bytes.len() > MAX_CACHE_BYTES {
            return;
        }
        if let Some(pos) = self.cache.iter().position(|entry| entry.bytes == bytes && entry.decl.same_for_cache(&decl))
            && let Some(old) = self.cache.remove(pos)
        {
            self.cached_bytes = self.cached_bytes.saturating_sub(old.bytes.len());
        }
        while self.cache.len() >= MAX_CACHE_ENTRIES || self.cached_bytes.saturating_add(bytes.len()) > MAX_CACHE_BYTES {
            let Some(old) = self.cache.pop_front() else {
                break;
            };
            self.cached_bytes = self.cached_bytes.saturating_sub(old.bytes.len());
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes.len());
        self.cache.push_back(CachedValidation { decl, bytes: bytes.to_vec(), validated });
    }

    fn tex_cache_has(&self, bytes: &[u8]) -> bool {
        self.tex_cache.iter().any(|entry| entry.bytes == bytes)
    }

    fn tex_cache_take(&mut self, bytes: &[u8]) -> Option<Arc<Image>> {
        let pos = self.tex_cache.iter().position(|entry| entry.bytes == bytes)?;
        let entry = self.tex_cache.remove(pos)?;
        self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(entry.decoded_bytes);
        Some(entry.image)
    }

    fn tex_cache_put(&mut self, bytes: &[u8], image: Arc<Image>) {
        let decoded_bytes = image.rgba8().len();
        if decoded_bytes > MAX_SPRITE_TEXTURE_BYTES {
            return;
        }
        if let Some(pos) = self.tex_cache.iter().position(|entry| entry.bytes == bytes)
            && let Some(old) = self.tex_cache.remove(pos)
        {
            self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(old.decoded_bytes);
        }
        while self.tex_cache.len() >= MAX_TEX_CACHE_ENTRIES
            || self.cached_tex_bytes.saturating_add(decoded_bytes) > MAX_SPRITE_TEXTURE_BYTES
        {
            let Some(old) = self.tex_cache.pop_front() else {
                break;
            };
            self.cached_tex_bytes = self.cached_tex_bytes.saturating_sub(old.decoded_bytes);
        }
        self.cached_tex_bytes = self.cached_tex_bytes.saturating_add(decoded_bytes);
        self.tex_cache.push_back(CachedTexture { bytes: bytes.to_vec(), decoded_bytes, image });
    }

    fn is_declared_texture(decls: &[ShaderDecl], path: &str) -> bool {
        decls.iter().any(|d| d.textures.iter().any(|t| t.path.as_deref() == Some(path)))
    }

    fn validate_bytes(
        decl: &ShaderDecl,
        path: &str,
        bytes: &[u8],
        limits: &crate::shader::ShaderLimits,
    ) -> Result<Arc<ValidatedShader>, String> {
        if bytes.len() > limits.max_wgsl_bytes {
            return Err(format!("shader `{}` ({path}): {} bytes exceeds limit of {} bytes", decl.name, bytes.len(), limits.max_wgsl_bytes));
        }
        let wgsl = std::str::from_utf8(bytes).map_err(|e| format!("shader `{}` ({path}): not valid UTF-8: {e}", decl.name))?;
        let desc = decl.to_desc(wgsl);
        let validated = validate_shader_with_limits(&desc, TrustLevel::Untrusted, limits)
            .map_err(|e| format!("shader `{}` ({path}): {e}", decl.name))?;
        Ok(Arc::new(validated))
    }
}

impl AssetHandler for ShaderAssetHandler {
    fn matches(&self, path: &str) -> bool {
        path.starts_with(SHADERS_PREFIX)
    }

    fn check_package(&mut self, m: &Manifest, assets: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
        let limits = self.state.registry().limits();
        let decls = parse_shader_decls(m.meta.as_ref(), &limits)?;
        let shader_assets: BTreeSet<&str> = assets.keys().map(String::as_str).filter(|p| self.matches(p)).collect();

        let mut declared_paths = BTreeSet::new();
        let mut declared_textures = BTreeSet::new();
        let mut total_bytes = 0usize;
        for decl in &decls {
            let Some(bytes) = assets.get(&decl.path) else {
                return Err(format!("shader `{}` declares missing asset `{}`", decl.name, decl.path));
            };
            if bytes.len() > limits.max_wgsl_bytes {
                return Err(format!(
                    "shader `{}` ({}): {} bytes exceeds limit of {} bytes",
                    decl.name,
                    decl.path,
                    bytes.len(),
                    limits.max_wgsl_bytes
                ));
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > limits.max_mod_total_wgsl_bytes {
                return Err(format!(
                    "mod `{}` total shader size {total_bytes} bytes exceeds limit of {} bytes",
                    m.id, limits.max_mod_total_wgsl_bytes
                ));
            }
            declared_paths.insert(decl.path.as_str());
            for tex in &decl.textures {
                if let Some(tex_path) = tex.path.as_deref() {
                    if !assets.contains_key(tex_path) {
                        return Err(format!("shader `{}` declares missing texture asset `{tex_path}`", decl.name));
                    }
                    declared_textures.insert(tex_path);
                    declared_paths.insert(tex_path);
                }
            }
        }

        // Check unique texture PNGs from headers before decoding any pixels (shared paths count once).
        let mut total_tex_file_bytes = 0usize;
        let mut total_decoded_bytes = 0usize;
        for tex_path in declared_textures {
            let bytes = &assets[tex_path];
            total_tex_file_bytes = total_tex_file_bytes.saturating_add(bytes.len());
            if total_tex_file_bytes > MAX_SPRITE_TEXTURE_FILE_BYTES {
                return Err(format!(
                    "mod `{}` total shader texture file size {total_tex_file_bytes} bytes exceeds limit of {MAX_SPRITE_TEXTURE_FILE_BYTES} bytes",
                    m.id
                ));
            }
            let (w, h) = check_png_header(tex_path, bytes)?;
            total_decoded_bytes = total_decoded_bytes.saturating_add(decoded_rgba_bytes(w, h)?);
            if total_decoded_bytes > MAX_SPRITE_TEXTURE_BYTES {
                return Err(format!(
                    "mod `{}` total shader texture decoded size {total_decoded_bytes} bytes exceeds limit of {MAX_SPRITE_TEXTURE_BYTES} bytes",
                    m.id
                ));
            }
        }

        for path in shader_assets {
            if !declared_paths.contains(path) {
                return Err(format!(
                    "undeclared shader asset `{path}` (add a [[meta.shader]] entry in mod.toml or remove it from assets/shaders/)"
                ));
            }
        }
        Ok(())
    }

    fn check(&mut self, m: &Manifest, path: &str, bytes: &[u8]) -> Result<(), String> {
        let limits = self.state.registry().limits();
        let decls = parse_shader_decls(m.meta.as_ref(), &limits)?;
        if let Some(pos) = decls.iter().position(|d| d.path == path) {
            let decl = decls[pos].clone();
            if self.cache_get(&decl, bytes).is_some() {
                return Ok(());
            }
            let validated = Self::validate_bytes(&decl, path, bytes, &limits)?;
            self.cache_put(decl, bytes, validated);
            return Ok(());
        }
        if Self::is_declared_texture(&decls, path) {
            if self.tex_cache_has(bytes) {
                return Ok(());
            }
            let image = decode_png(path, bytes)?;
            self.tex_cache_put(bytes, Arc::new(image));
            return Ok(());
        }
        Err(format!("undeclared shader asset `{path}` (add a [[meta.shader]] entry in mod.toml or remove it from assets/shaders/)"))
    }

    fn commit(&mut self, id: ModuleId, m: &Manifest, path: &str, bytes: &[u8], res: &mut Resources) {
        self.commit_granted(id, m, &Grant::default(), path, bytes, res);
    }

    fn commit_granted(&mut self, id: ModuleId, m: &Manifest, grant: &Grant, path: &str, bytes: &[u8], res: &mut Resources) {
        let limits = self.state.registry().limits();
        let decls = match parse_shader_decls(m.meta.as_ref(), &limits) {
            Ok(d) => d,
            Err(e) => {
                global_warn(&format!("[render3d] mod `{}` shader commit skipped: {e}", m.id));
                return;
            }
        };
        if let Some(pos) = decls.iter().position(|d| d.path == path) {
            let decl = &decls[pos];
            let validated = match self.cache_get(decl, bytes) {
                Some(v) => v,
                None => match Self::validate_bytes(decl, path, bytes, &limits) {
                    Ok(v) => {
                        self.cache_put(decl.clone(), bytes, Arc::clone(&v));
                        v
                    }
                    Err(e) => {
                        global_warn(&format!("[render3d] mod `{}` shader commit skipped: {e}", m.id));
                        return;
                    }
                },
            };
            let Some(generation) = self.state.ensure_generation(id) else {
                global_warn(&format!("[render3d] mod `{}` shader `{}` skipped: generation counter exhausted", m.id, decl.name));
                return;
            };
            let granted = access_from_permissions(grant.shader);
            let shader_id = match self.state.registry().insert_validated_mod(
                id,
                generation,
                m.id.clone(),
                granted,
                decl.params.clone(),
                validated,
                decl.name.clone(),
                decl.blend,
            ) {
                Ok(sid) => sid,
                Err(e) => {
                    global_warn(&format!("[render3d] mod `{}` shader `{}` registration failed: {e}", m.id, decl.name));
                    return;
                }
            };
            if grant.shader.textures && !decl.textures.is_empty() {
                let ready = self.state.register_shader_textures(id, generation, shader_id, &decl.textures);
                for (slot, handle) in ready {
                    self.state.registry().set_texture(shader_id, slot, handle);
                }
            }
            return;
        }
        if Self::is_declared_texture(&decls, path) {
            if !grant.shader.textures {
                self.tex_cache_take(bytes);
                return;
            }
            let Some(generation) = self.state.ensure_generation(id) else {
                global_warn(&format!("[render3d] mod `{}` shader texture `{path}` skipped: generation counter exhausted", m.id));
                return;
            };
            if self.state.existing_mod_texture(id, generation, path).is_some() {
                self.tex_cache_take(bytes);
                return;
            }
            let image = match self.tex_cache_take(bytes) {
                Some(arc) => Arc::try_unwrap(arc).unwrap_or_else(|a| (*a).clone()),
                None => match decode_png(path, bytes) {
                    Ok(img) => img,
                    Err(e) => {
                        global_warn(&format!("[render3d] mod `{}` shader texture commit skipped: {e}", m.id));
                        return;
                    }
                },
            };
            let Some(textures) = res.get_mut::<Textures>() else {
                global_warn(&format!("[render3d] mod `{}` shader texture `{path}` skipped: Textures resource missing", m.id));
                return;
            };
            let handle = textures.add(image);
            let pending = self.state.record_mod_texture(id, generation, path.to_owned(), handle);
            for (shader_id, slot) in pending {
                self.state.registry().set_texture(shader_id, slot, handle);
            }
            return;
        }
        global_warn(&format!("[render3d] mod `{}` shader commit skipped: undeclared asset `{path}`", m.id));
    }

    fn unload(&mut self, id: ModuleId, res: &mut Resources) {
        if let Some((generation, handles)) = self.state.take_generation_and_textures(id) {
            if !handles.is_empty()
                && let Some(textures) = res.get_mut::<Textures>()
            {
                for handle in handles {
                    textures.remove(handle);
                }
            }
            self.state.registry().remove_owner(&ShaderOwner::Mod { module: id, generation });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::ShaderRegistry;
    use efeengine_core::efevm::api::json;

    const MIN_EFFECT: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";

    fn manifest_for(name: &str, path: &str) -> Manifest {
        let mut m = Manifest::new("cache_test", "1.0.0".parse().unwrap());
        let raw = format!(r#"{{"shader":[{{"abi":1,"name":"{name}","kind":"effect","path":"{path}","fragment":"fs_main"}}]}}"#);
        m.meta = Some(json::parse(&raw).unwrap());
        m
    }

    #[test]
    fn validation_cache_is_reused_and_bounded() {
        let reg = ShaderRegistry::default();
        let state = ShaderModState::new(reg.clone());
        let mut handler = ShaderAssetHandler::new(state);
        let mut res = Resources::default();

        let m = manifest_for("fx", "shaders/fx.wgsl");
        handler.check(&m, "shaders/fx.wgsl", MIN_EFFECT.as_bytes()).unwrap();
        assert_eq!(handler.cache.len(), 1);
        handler.check(&m, "shaders/fx.wgsl", MIN_EFFECT.as_bytes()).unwrap();
        assert_eq!(handler.cache.len(), 1);
        let grant =
            Grant { shader: efeengine_core::efemod::ShaderPermissions { fragment: true, ..Default::default() }, ..Default::default() };
        handler.commit_granted(ModuleId(1), &m, &grant, "shaders/fx.wgsl", MIN_EFFECT.as_bytes(), &mut res);
        assert_eq!(handler.cache.len(), 1);
        assert_eq!(
            reg.status(reg.lookup(&ShaderOwner::Mod { module: ModuleId(1), generation: 1 }, "fx").unwrap()),
            crate::shader::ShaderStatus::Disabled
        );

        for i in 0..25 {
            let name = format!("s{i}");
            let path = format!("shaders/s{i}.wgsl");
            let m = manifest_for(&name, &path);
            let src = format!("// {i}\n{MIN_EFFECT}");
            handler.check(&m, &path, src.as_bytes()).unwrap();
        }
        assert!(handler.cache.len() <= MAX_CACHE_ENTRIES);
        assert!(handler.cached_bytes <= MAX_CACHE_BYTES);
    }

    #[test]
    fn sprite_cache_key_separates_blend_modes_and_enforces_grants() {
        let reg = ShaderRegistry::default();
        reg.add_capabilities(crate::shader::ShaderCapabilities { scene: false, sprite: true });
        let state = ShaderModState::new(reg.clone());
        let mut handler = ShaderAssetHandler::new(state);
        let mut res = Resources::default();

        let make_manifest = |blend: &str| {
            let mut m = Manifest::new("spark", "1.0.0".parse().unwrap());
            let raw = format!(
                r#"{{"shader":[{{"abi":1,"name":"sp","kind":"sprite","path":"shaders/sp.wgsl","fragment":"fs_main","blend":"{blend}"}}]}}"#
            );
            m.meta = Some(json::parse(&raw).unwrap());
            m
        };

        let m_alpha = make_manifest("alpha");
        let m_add = make_manifest("additive");
        handler.check(&m_alpha, "shaders/sp.wgsl", MIN_EFFECT.as_bytes()).unwrap();
        assert_eq!(handler.cache.len(), 1);
        handler.check(&m_add, "shaders/sp.wgsl", MIN_EFFECT.as_bytes()).unwrap();
        assert_eq!(handler.cache.len(), 2);

        let no_grant = Grant::default();
        handler.commit_granted(ModuleId(1), &m_add, &no_grant, "shaders/sp.wgsl", MIN_EFFECT.as_bytes(), &mut res);
        let denied_id = reg.lookup(&ShaderOwner::Mod { module: ModuleId(1), generation: 1 }, "sp").unwrap();
        assert_eq!(reg.enable(denied_id), crate::shader::ShaderStatus::Denied);

        let frag_grant =
            Grant { shader: efeengine_core::efemod::ShaderPermissions { fragment: true, ..Default::default() }, ..Default::default() };
        handler.commit_granted(ModuleId(2), &m_add, &frag_grant, "shaders/sp.wgsl", MIN_EFFECT.as_bytes(), &mut res);
        let ok_id = reg.lookup(&ShaderOwner::Mod { module: ModuleId(2), generation: 2 }, "sp").unwrap();
        assert_eq!(reg.enable(ok_id), crate::shader::ShaderStatus::Pending);
        assert_eq!(
            reg.sprite_snapshot()[&ok_id].source.kind,
            crate::shader::ShaderKind::Sprite { blend: crate::shader::SpriteBlend::Additive }
        );
    }
}
