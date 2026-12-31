//! Strict parser for `[[meta.shader]]` declarations in a mod manifest (design section 4).

use std::collections::HashSet;
use std::sync::Arc;

use efeengine_core::efevm::api::json::Value;

use crate::contract::BlendMode;
use crate::shader::{
    MAX_NAME_BYTES, MAX_PARAM_SLOTS, MAX_SPRITE_TEXTURES, ShaderDesc, ShaderKind, ShaderLimits, SpriteBlend, SpriteFilter,
    SpriteTextureDesc, SpriteWrap,
};

/// Runtime shader ABI version accepted by this renderer.
pub(crate) const SHADER_ABI_VERSION: u64 = 1;

const ALLOWED_KEYS: &[&str] = &["abi", "name", "kind", "path", "vertex", "fragment", "compute", "order", "blend", "params", "textures"];
const ALLOWED_TEXTURE_KEYS: &[&str] = &["path", "filter", "wrap"];

#[derive(Clone, Debug)]
pub(crate) struct ShaderDecl {
    pub(crate) name: String,
    pub(crate) kind: ShaderKind,
    pub(crate) blend: BlendMode,
    pub(crate) path: String,
    pub(crate) vertex: Option<String>,
    pub(crate) fragment: Option<String>,
    pub(crate) compute: Option<String>,
    pub(crate) params: Vec<[f32; 4]>,
    pub(crate) textures: Vec<SpriteTextureDesc>,
}

impl ShaderDecl {
    pub(crate) fn to_desc(&self, wgsl: &str) -> ShaderDesc {
        ShaderDesc {
            name: self.name.clone(),
            kind: self.kind,
            wgsl: Arc::from(wgsl),
            vertex: self.vertex.clone(),
            fragment: self.fragment.clone(),
            compute: self.compute.clone(),
            params: self.params.clone(),
            textures: self.textures.clone(),
        }
    }

    /// Compare every field that affects validation and initial parameters (using bit equality for floats).
    pub(crate) fn same_for_cache(&self, other: &Self) -> bool {
        self.name == other.name
            && self.kind == other.kind
            && self.blend == other.blend
            && self.path == other.path
            && self.vertex == other.vertex
            && self.fragment == other.fragment
            && self.compute == other.compute
            && self.params.len() == other.params.len()
            && self.params.iter().zip(other.params.iter()).all(|(a, b)| a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits()))
            && self.textures == other.textures
    }
}

/// Parse and strictly validate `[[meta.shader]]`. Unrelated keys in `[meta]` are ignored.
pub(crate) fn parse_shader_decls(meta: Option<&Value>, limits: &ShaderLimits) -> Result<Vec<ShaderDecl>, String> {
    let Some(meta) = meta else {
        return Ok(Vec::new());
    };
    let Some(raw_list) = meta.get("shader") else {
        return Ok(Vec::new());
    };
    let list = raw_list.as_array().ok_or_else(|| "meta.shader: expected an array of shader tables".to_string())?;
    if list.len() > limits.max_mod_shaders {
        return Err(format!("meta.shader: declared {} shaders, limit is {}", list.len(), limits.max_mod_shaders));
    }

    let mut decls = Vec::with_capacity(list.len());
    let mut names = HashSet::with_capacity(list.len());
    let mut paths = HashSet::with_capacity(list.len());
    for (idx, item) in list.iter().enumerate() {
        let decl = parse_one(idx, item, limits)?;
        if !names.insert(decl.name.clone()) {
            return Err(format!("meta.shader[{idx}]: duplicate shader name `{}`", decl.name));
        }
        if !paths.insert(decl.path.clone()) {
            return Err(format!("meta.shader[{idx}] (`{}`): duplicate shader path `{}`", decl.name, decl.path));
        }
        decls.push(decl);
    }
    Ok(decls)
}

fn parse_one(idx: usize, value: &Value, limits: &ShaderLimits) -> Result<ShaderDecl, String> {
    let entries = value.entries().ok_or_else(|| format!("meta.shader[{idx}]: expected a table"))?;
    for (key, _) in entries {
        if !ALLOWED_KEYS.contains(&key.as_str()) {
            return Err(format!("meta.shader[{idx}]: unknown key `{key}`"));
        }
    }

    let name = required_ident(value, idx, "name", "shader")?;
    let ctx = format!("meta.shader[{idx}] (`{name}`)");

    let abi = value
        .get("abi")
        .ok_or_else(|| format!("{ctx}: missing required field `abi`"))?
        .as_u64()
        .ok_or_else(|| format!("{ctx}: `abi` must be an integer"))?;
    if abi != SHADER_ABI_VERSION {
        return Err(format!("{ctx}: unsupported shader ABI {abi} (expected {SHADER_ABI_VERSION})"));
    }

    let kind_str = value
        .get("kind")
        .ok_or_else(|| format!("{ctx}: missing required field `kind`"))?
        .as_str()
        .ok_or_else(|| format!("{ctx}: `kind` must be a string"))?;
    let order_val = match value.get("order") {
        Some(v) => {
            let n = v.as_i64().ok_or_else(|| format!("{ctx}: `order` must be an integer"))?;
            Some(i16::try_from(n).map_err(|_| format!("{ctx}: `order` {n} is out of range ({}..={})", i16::MIN, i16::MAX))?)
        }
        None => None,
    };
    let has_blend = value.get("blend").is_some();
    let mut material_blend = BlendMode::Opaque;
    let kind = match kind_str {
        "effect" => {
            if has_blend {
                return Err(format!("{ctx}: `blend` is only allowed when kind = \"material\" or \"sprite\""));
            }
            ShaderKind::Effect { order: order_val.unwrap_or(0) }
        }
        "material" => {
            if order_val.is_some() {
                return Err(format!("{ctx}: `order` is only allowed when kind = \"effect\""));
            }
            material_blend = match value.get("blend") {
                None => BlendMode::Opaque,
                Some(v) => match v.as_str().ok_or_else(|| format!("{ctx}: `blend` must be a string"))? {
                    "opaque" => BlendMode::Opaque,
                    "alpha" => BlendMode::Alpha,
                    "additive" => BlendMode::Additive,
                    other => return Err(format!("{ctx}: invalid blend `{other}` (expected \"opaque\", \"alpha\" or \"additive\")")),
                },
            };
            ShaderKind::Material
        }
        "compute" => {
            if order_val.is_some() {
                return Err(format!("{ctx}: `order` is only allowed when kind = \"effect\""));
            }
            if has_blend {
                return Err(format!("{ctx}: `blend` is only allowed when kind = \"material\" or \"sprite\""));
            }
            ShaderKind::Compute
        }
        "sprite" => {
            if order_val.is_some() {
                return Err(format!("{ctx}: `order` is only allowed when kind = \"effect\""));
            }
            let blend = match value.get("blend") {
                None => SpriteBlend::Alpha,
                Some(v) => match v.as_str().ok_or_else(|| format!("{ctx}: `blend` must be a string"))? {
                    "alpha" => SpriteBlend::Alpha,
                    "additive" => SpriteBlend::Additive,
                    other => return Err(format!("{ctx}: invalid blend `{other}` (expected \"alpha\" or \"additive\")")),
                },
            };
            ShaderKind::Sprite { blend }
        }
        other => {
            return Err(format!("{ctx}: invalid kind `{other}` (expected \"effect\", \"material\", \"compute\" or \"sprite\")"));
        }
    };

    let path = value
        .get("path")
        .ok_or_else(|| format!("{ctx}: missing required field `path`"))?
        .as_str()
        .ok_or_else(|| format!("{ctx}: `path` must be a string"))?;
    check_shader_path(&ctx, path)?;

    let vertex = optional_ident(value, &ctx, "vertex")?;
    let fragment = optional_ident(value, &ctx, "fragment")?;
    let compute = optional_ident(value, &ctx, "compute")?;
    check_stage_entries(&ctx, kind, vertex.as_deref(), fragment.as_deref(), compute.as_deref())?;

    let params = parse_params(value, &ctx, limits)?;
    let textures = parse_textures(value, &ctx, kind)?;

    Ok(ShaderDecl { name, kind, blend: material_blend, path: path.to_owned(), vertex, fragment, compute, params, textures })
}

fn required_ident(obj: &Value, idx: usize, key: &str, label: &str) -> Result<String, String> {
    let raw = obj
        .get(key)
        .ok_or_else(|| format!("meta.shader[{idx}]: missing required field `{key}`"))?
        .as_str()
        .ok_or_else(|| format!("meta.shader[{idx}]: `{key}` must be a string"))?;
    check_ident(&format!("meta.shader[{idx}]"), label, raw)?;
    Ok(raw.to_owned())
}

fn optional_ident(obj: &Value, ctx: &str, key: &str) -> Result<Option<String>, String> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    let raw = val.as_str().ok_or_else(|| format!("{ctx}: `{key}` must be a string"))?;
    check_ident(ctx, key, raw)?;
    Ok(Some(raw.to_owned()))
}

fn check_ident(ctx: &str, field: &str, s: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{ctx}: `{field}` must not be empty"));
    }
    if s.len() > MAX_NAME_BYTES {
        return Err(format!("{ctx}: `{field}` is {} bytes, limit is {MAX_NAME_BYTES}", s.len()));
    }
    if s.chars().any(char::is_control) {
        return Err(format!("{ctx}: `{field}` must not contain control characters"));
    }
    Ok(())
}

fn check_shader_asset_path(ctx: &str, label: &str, path: &str, ext: &str, hint: &str) -> Result<(), String> {
    if path.chars().any(char::is_control) || path.contains('\\') {
        return Err(format!("{ctx}: invalid {label} `{path}`"));
    }
    let Some(rest) = path.strip_prefix("shaders/") else {
        return Err(format!("{ctx}: {label} `{path}` must start with `shaders/`"));
    };
    if rest.is_empty() || rest.ends_with('/') {
        return Err(format!("{ctx}: invalid {label} `{path}`"));
    }
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("{ctx}: invalid segment in {label} `{path}`"));
        }
    }
    if !path.ends_with(ext) {
        return Err(format!("{ctx}: {label} `{path}` must end with `{ext}` ({hint})"));
    }
    Ok(())
}

fn check_shader_path(ctx: &str, path: &str) -> Result<(), String> {
    check_shader_asset_path(ctx, "shader path", path, ".wgsl", "packages carry compiled WGSL only")
}

fn parse_textures(obj: &Value, ctx: &str, kind: ShaderKind) -> Result<Vec<SpriteTextureDesc>, String> {
    let Some(raw) = obj.get("textures") else {
        return Ok(Vec::new());
    };
    if !matches!(kind, ShaderKind::Sprite { .. }) {
        return Err(format!("{ctx}: `textures` is only allowed when kind = \"sprite\""));
    }
    let items = raw.as_array().ok_or_else(|| format!("{ctx}: `textures` must be an array of texture slot tables"))?;
    if items.len() > MAX_SPRITE_TEXTURES {
        return Err(format!("{ctx}: `textures` has {} slots, limit is {MAX_SPRITE_TEXTURES}", items.len()));
    }
    let mut out = Vec::with_capacity(items.len());
    for (slot, item) in items.iter().enumerate() {
        let sctx = format!("{ctx}: textures[{slot}]");
        let entries = item.entries().ok_or_else(|| format!("{sctx} must be a table"))?;
        for (key, _) in entries {
            if !ALLOWED_TEXTURE_KEYS.contains(&key.as_str()) {
                return Err(format!("{sctx}: unknown key `{key}` (known: path, filter, wrap)"));
            }
        }
        let path = match item.get("path") {
            None => None,
            Some(v) => {
                let p = v.as_str().ok_or_else(|| format!("{sctx}: `path` must be a string"))?;
                check_shader_asset_path(&sctx, "texture path", p, ".png", "sprite shader textures must be PNG files")?;
                Some(p.to_owned())
            }
        };
        let filter = match item.get("filter") {
            None => SpriteFilter::Nearest,
            Some(v) => match v.as_str().ok_or_else(|| format!("{sctx}: `filter` must be a string"))? {
                "nearest" => SpriteFilter::Nearest,
                "linear" => SpriteFilter::Linear,
                other => return Err(format!("{sctx}: invalid filter `{other}` (expected \"nearest\" or \"linear\")")),
            },
        };
        let wrap = match item.get("wrap") {
            None => SpriteWrap::Clamp,
            Some(v) => match v.as_str().ok_or_else(|| format!("{sctx}: `wrap` must be a string"))? {
                "clamp" => SpriteWrap::Clamp,
                "repeat" => SpriteWrap::Repeat,
                other => return Err(format!("{sctx}: invalid wrap `{other}` (expected \"clamp\" or \"repeat\")")),
            },
        };
        out.push(SpriteTextureDesc { path, filter, wrap });
    }
    Ok(out)
}

fn check_stage_entries(
    ctx: &str,
    kind: ShaderKind,
    vertex: Option<&str>,
    fragment: Option<&str>,
    compute: Option<&str>,
) -> Result<(), String> {
    match kind {
        ShaderKind::Effect { .. } => {
            if fragment.is_none() {
                return Err(format!("{ctx}: effect shader must declare a `fragment` entry point"));
            }
            if vertex.is_some() {
                return Err(format!("{ctx}: effect shader must not declare a `vertex` entry point"));
            }
            if compute.is_some() {
                return Err(format!("{ctx}: effect shader must not declare a `compute` entry point"));
            }
        }
        ShaderKind::Material => {
            if fragment.is_none() {
                return Err(format!("{ctx}: material shader must declare a `fragment` entry point"));
            }
            if compute.is_some() {
                return Err(format!("{ctx}: material shader must not declare a `compute` entry point"));
            }
        }
        ShaderKind::Compute => {
            if compute.is_none() {
                return Err(format!("{ctx}: compute shader must declare a `compute` entry point"));
            }
            if vertex.is_some() {
                return Err(format!("{ctx}: compute shader must not declare a `vertex` entry point"));
            }
            if fragment.is_some() {
                return Err(format!("{ctx}: compute shader must not declare a `fragment` entry point"));
            }
        }
        ShaderKind::Sprite { .. } => {
            if fragment.is_none() {
                return Err(format!("{ctx}: sprite shader must declare a `fragment` entry point"));
            }
            if vertex.is_some() {
                return Err(format!("{ctx}: sprite shader must not declare a `vertex` entry point"));
            }
            if compute.is_some() {
                return Err(format!("{ctx}: sprite shader must not declare a `compute` entry point"));
            }
        }
    }
    Ok(())
}

fn parse_params(obj: &Value, ctx: &str, limits: &ShaderLimits) -> Result<Vec<[f32; 4]>, String> {
    let Some(raw) = obj.get("params") else {
        return Ok(Vec::new());
    };
    let rows = raw.as_array().ok_or_else(|| format!("{ctx}: `params` must be an array of [x, y, z, w] arrays"))?;
    let max_slots = limits.max_param_slots.min(MAX_PARAM_SLOTS);
    if rows.len() > max_slots {
        return Err(format!("{ctx}: `params` has {} slots, limit is {max_slots}", rows.len()));
    }
    let mut out = Vec::with_capacity(rows.len());
    for (r, row) in rows.iter().enumerate() {
        let cols = row.as_array().ok_or_else(|| format!("{ctx}: params[{r}] must be an array of 4 numbers"))?;
        if cols.len() != 4 {
            return Err(format!("{ctx}: params[{r}] must have 4 numbers, got {}", cols.len()));
        }
        let mut slot = [0.0f32; 4];
        for (c, cell) in cols.iter().enumerate() {
            let Value::Num(text) = cell else {
                return Err(format!("{ctx}: params[{r}][{c}] must be a number"));
            };
            let parsed = text.parse::<f64>().map_err(|_| format!("{ctx}: params[{r}][{c}] is not a valid number ({text})"))?;
            let val = parsed as f32;
            if !val.is_finite() {
                return Err(format!("{ctx}: params[{r}][{c}] is not a finite float ({text})"));
            }
            slot[c] = val;
        }
        out.push(slot);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use efeengine_core::efevm::api::json;

    use super::*;

    fn parse(raw: &str) -> Result<Vec<ShaderDecl>, String> {
        let val = json::parse(raw).unwrap();
        parse_shader_decls(Some(&val), &ShaderLimits::default())
    }

    #[test]
    fn sprite_manifest_accepts_default_alpha_and_additive() {
        let def = parse(r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main"}]}"#).unwrap();
        assert_eq!(def[0].kind, ShaderKind::Sprite { blend: SpriteBlend::Alpha });

        let alpha =
            parse(r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":"alpha"}]}"#)
                .unwrap();
        assert_eq!(alpha[0].kind, ShaderKind::Sprite { blend: SpriteBlend::Alpha });

        let add = parse(
            r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":"additive","params":[[1,0,0,0]]}]}"#,
        )
        .unwrap();
        assert_eq!(add[0].kind, ShaderKind::Sprite { blend: SpriteBlend::Additive });
        assert_eq!(add[0].params, vec![[1.0, 0.0, 0.0, 0.0]]);

        assert!(def[0].same_for_cache(&alpha[0]));
        assert!(!alpha[0].same_for_cache(&add[0]));
    }

    #[test]
    fn sprite_manifest_rejects_invalid_keys_blends_and_stages() {
        let cases: &[(&str, &str)] = &[
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":"multiply"}]}"#,
                "invalid blend `multiply`",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":"Alpha"}]}"#,
                "invalid blend `Alpha`",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":""}]}"#,
                "invalid blend ``",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":1}]}"#,
                "`blend` must be a string",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","blend":true}]}"#,
                "`blend` must be a string",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"e","kind":"effect","path":"shaders/e.wgsl","fragment":"fs_main","blend":"alpha"}]}"#,
                "`blend` is only allowed when kind = \"material\" or \"sprite\"",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","blend":"multiply"}]}"#,
                "invalid blend `multiply`",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","blend":123}]}"#,
                "`blend` must be a string",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"c","kind":"compute","path":"shaders/c.wgsl","compute":"cs_main","blend":"alpha"}]}"#,
                "`blend` is only allowed when kind = \"material\" or \"sprite\"",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"e","kind":"effect","path":"shaders/e.wgsl","fragment":"fs_main","blend":123}]}"#,
                "`blend` is only allowed when kind = \"material\" or \"sprite\"",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","order":0}]}"#,
                "`order` is only allowed when kind = \"effect\"",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","vertex":"vs_main","fragment":"fs_main"}]}"#,
                "must not declare a `vertex` entry point",
            ),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","compute":"cs_main"}]}"#,
                "must not declare a `compute` entry point",
            ),
            (r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl"}]}"#, "must declare a `fragment` entry point"),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wgsl","fragment":"fs_main","layer":2}]}"#,
                "unknown key `layer`",
            ),
            (r#"{"shader":[{"abi":1,"name":"s","kind":"sprite","path":"shaders/s.wesl","fragment":"fs_main"}]}"#, "must end with `.wgsl`"),
            (
                r#"{"shader":[{"abi":1,"name":"s","kind":"geometry","path":"shaders/s.wgsl","fragment":"fs_main"}]}"#,
                "expected \"effect\", \"material\", \"compute\" or \"sprite\"",
            ),
        ];

        for &(raw, needle) in cases {
            let err = parse(raw).expect_err(&format!("expected error for {raw}"));
            assert!(err.contains(needle), "raw={raw}: expected `{needle}` in `{err}`");
        }
    }

    #[test]
    fn material_manifest_accepts_blend_modes_and_separates_cache() {
        let def = parse(r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main"}]}"#).unwrap();
        let opq =
            parse(r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","blend":"opaque"}]}"#)
                .unwrap();
        let alpha =
            parse(r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","blend":"alpha"}]}"#)
                .unwrap();
        let add =
            parse(r#"{"shader":[{"abi":1,"name":"m","kind":"material","path":"shaders/m.wgsl","fragment":"fs_main","blend":"additive"}]}"#)
                .unwrap();
        assert_eq!(def[0].blend, BlendMode::Opaque);
        assert_eq!(opq[0].blend, BlendMode::Opaque);
        assert_eq!(alpha[0].blend, BlendMode::Alpha);
        assert_eq!(add[0].blend, BlendMode::Additive);
        assert!(def[0].same_for_cache(&opq[0]));
        assert!(!def[0].same_for_cache(&alpha[0]));
        assert!(!alpha[0].same_for_cache(&add[0]));
    }
}
