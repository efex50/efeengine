//! WGSL parsing, Naga validation, entry-point reflection and untrusted quotas (design sections 3
//! and 7). Binding, struct and stage I/O checks live in `abi`.

use std::sync::Arc;

use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{AddressSpace, ArraySize, Block, Function, Handle, ImageClass, Module, ShaderStage, Statement, Type, TypeInner, VectorSize};

use super::abi::{ShaderBinding, check_bindings, check_stage_io};
use super::textures::{MAX_SPRITE_TEXTURES, SpriteFilter, SpriteWrap, check_descriptor_textures, check_sprite_texture_bindings};
use super::types::{MAX_PARAM_SLOTS, ShaderAccess, ShaderDesc, ShaderError, ShaderKind, ShaderLimits, Stages, TrustLevel, check_name};

const MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP: u64 = 256;

/// Output of validating a [`ShaderDesc`]. Immutable and shared across frame snapshots.
#[derive(Clone, Debug)]
pub struct ValidatedShader {
    pub kind: ShaderKind,
    pub trust: TrustLevel,
    pub wgsl: Arc<str>,
    pub wgsl_bytes: usize,
    /// Stages reflected from the actual Naga entry points in the module.
    pub stages: Stages,
    /// True when any function or entry point in the parsed module contains a loop
    /// (`for`, `while`, or `loop`), reachable or not.
    pub uses_loops: bool,
    pub vertex: Option<String>,
    pub fragment: Option<String>,
    pub compute: Option<String>,
    /// Sorted by `(group, binding)`; unused bindings may be absent after stripping.
    pub bindings: Vec<ShaderBinding>,
    /// Number of writable parameter slots defined by `ShaderDesc::params.len()`.
    pub param_count: usize,
    /// Number of declared sprite texture slots (`ShaderDesc::textures.len()`, always 0 for non-sprites).
    pub texture_count: usize,
    /// Bitmask of sprite texture slots (`bit i` = slot `i` in `0..MAX_SPRITE_TEXTURES`) present in
    /// the shader module's group 2 bindings. Always `0` for non-sprite shaders.
    pub texture_slots: u8,
    /// Per-slot `(filter, wrap)` sampler configuration from `ShaderDesc::textures`.
    pub texture_modes: [(SpriteFilter, SpriteWrap); MAX_SPRITE_TEXTURES],
}

impl ValidatedShader {
    /// Permissions required to enable this shader, derived solely from the parsed module.
    pub const fn required_access(&self) -> ShaderAccess {
        ShaderAccess { stages: self.stages, loops: self.uses_loops, textures: self.texture_slots != 0 }
    }
}

/// Validate a shader descriptor with the default [`ShaderLimits`].
pub fn validate_shader(desc: &ShaderDesc, trust: TrustLevel) -> Result<ValidatedShader, ShaderError> {
    validate_shader_with_limits(desc, trust, &ShaderLimits::default())
}

/// Parse, validate, reflect and ABI-check `desc` according to `trust` and `limits`.
pub fn validate_shader_with_limits(desc: &ShaderDesc, trust: TrustLevel, limits: &ShaderLimits) -> Result<ValidatedShader, ShaderError> {
    check_name("shader", &desc.name)?;
    check_descriptor_params(desc, limits)?;
    let texture_modes = check_descriptor_textures(desc)?;

    let wgsl_bytes = desc.wgsl.len();
    if trust == TrustLevel::Untrusted && wgsl_bytes > limits.max_wgsl_bytes {
        return Err(ShaderError::Limit { what: "WGSL bytes", value: wgsl_bytes as u64, limit: limits.max_wgsl_bytes as u64 });
    }

    // Parse with empty capabilities so unsupported `enable` extensions fail right at the frontend.
    let mut frontend = naga::front::wgsl::Frontend::new_with_options(naga::front::wgsl::Options {
        parse_doc_comments: false,
        capabilities: Capabilities::empty(),
    });
    let module = frontend.parse(&desc.wgsl).map_err(|err| ShaderError::parse(err.emit_to_string(&desc.wgsl)))?;

    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|err| ShaderError::validation(err.emit_to_string(&desc.wgsl)))?;

    check_forbidden_constructs(&module)?;
    if trust == TrustLevel::Untrusted {
        check_untrusted_quotas(&module, limits)?;
    }

    let uses_loops = module_has_loops(&module);
    let stages = check_entry_points(&module, desc)?;
    let bindings = check_bindings(&module, &info, desc.kind)?;
    let texture_slots = check_sprite_texture_bindings(desc.kind, &bindings, desc.textures.len())?;
    check_stage_io(&module, desc.kind)?;

    Ok(ValidatedShader {
        kind: desc.kind,
        trust,
        wgsl: Arc::clone(&desc.wgsl),
        wgsl_bytes,
        stages,
        uses_loops,
        vertex: desc.vertex.clone(),
        fragment: desc.fragment.clone(),
        compute: desc.compute.clone(),
        bindings,
        param_count: desc.params.len(),
        texture_count: desc.textures.len(),
        texture_slots,
        texture_modes,
    })
}

fn check_descriptor_params(desc: &ShaderDesc, limits: &ShaderLimits) -> Result<(), ShaderError> {
    let slot_limit = limits.max_param_slots.min(MAX_PARAM_SLOTS);
    if desc.params.len() > slot_limit {
        return Err(ShaderError::Limit { what: "param slots", value: desc.params.len() as u64, limit: slot_limit as u64 });
    }
    for (i, slot) in desc.params.iter().enumerate() {
        for (c, &v) in slot.iter().enumerate() {
            if !v.is_finite() {
                return Err(ShaderError::invalid(format!("param slot {i} component {c} is not finite ({v})")));
            }
        }
    }
    Ok(())
}

fn check_forbidden_constructs(module: &Module) -> Result<(), ShaderError> {
    if let Some((_, ov)) = module.overrides.iter().next() {
        let name = ov.name.as_deref().unwrap_or("<unnamed>");
        return Err(ShaderError::forbidden(format!("pipeline override `{name}` is not allowed")));
    }

    for (_, gv) in module.global_variables.iter() {
        let name = gv.name.as_deref().unwrap_or("<unnamed>");
        match gv.space {
            AddressSpace::Uniform | AddressSpace::Handle => {
                if gv.binding.is_none() {
                    return Err(ShaderError::abi(format!("global `{name}` is missing @group/@binding")));
                }
            }
            AddressSpace::Private => {
                if gv.binding.is_some() {
                    return Err(ShaderError::abi(format!("private global `{name}` must not have @binding")));
                }
            }
            AddressSpace::Storage { .. } => {
                return Err(ShaderError::forbidden(format!("storage variable `{name}` is not allowed")));
            }
            AddressSpace::WorkGroup => {
                return Err(ShaderError::forbidden(format!("workgroup variable `{name}` is not allowed")));
            }
            AddressSpace::Immediate => {
                return Err(ShaderError::forbidden(format!("immediate variable `{name}` is not allowed")));
            }
            other => {
                return Err(ShaderError::forbidden(format!("global `{name}` uses disallowed address space {other:?}")));
            }
        }
    }

    for (_, ty) in module.types.iter() {
        let name = ty.name.as_deref().unwrap_or("<anonymous>");
        match ty.inner {
            TypeInner::Atomic(_) => return Err(ShaderError::forbidden(format!("atomic type `{name}` is not allowed"))),
            TypeInner::BindingArray { .. } => return Err(ShaderError::forbidden(format!("binding_array type `{name}` is not allowed"))),
            TypeInner::AccelerationStructure { .. } => {
                return Err(ShaderError::forbidden(format!("acceleration structure type `{name}` is not allowed")));
            }
            TypeInner::RayQuery { .. } => return Err(ShaderError::forbidden(format!("ray query type `{name}` is not allowed"))),
            TypeInner::CooperativeMatrix { .. } => {
                return Err(ShaderError::forbidden(format!("cooperative matrix type `{name}` is not allowed")));
            }
            TypeInner::Image { class: ImageClass::Storage { .. }, .. } => {
                return Err(ShaderError::forbidden(format!("storage texture type `{name}` is not allowed")));
            }
            TypeInner::Image { class: ImageClass::External, .. } => {
                return Err(ShaderError::forbidden(format!("external texture type `{name}` is not allowed")));
            }
            _ => {}
        }
    }

    for (_, func) in module.functions.iter() {
        check_block_forbidden(&func.body, func.name.as_deref().unwrap_or("<helper>"))?;
    }
    for ep in &module.entry_points {
        check_block_forbidden(&ep.function.body, &ep.name)?;
    }
    Ok(())
}

fn check_block_forbidden(block: &Block, fn_name: &str) -> Result<(), ShaderError> {
    for stmt in block {
        match stmt {
            Statement::Block(b) => check_block_forbidden(b, fn_name)?,
            Statement::If { accept, reject, .. } => {
                check_block_forbidden(accept, fn_name)?;
                check_block_forbidden(reject, fn_name)?;
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    check_block_forbidden(&case.body, fn_name)?;
                }
            }
            Statement::Loop { body, continuing, .. } => {
                check_block_forbidden(body, fn_name)?;
                check_block_forbidden(continuing, fn_name)?;
            }
            Statement::Atomic { .. } => return Err(ShaderError::forbidden(format!("atomic operation in `{fn_name}`"))),
            Statement::ImageAtomic { .. } => return Err(ShaderError::forbidden(format!("image atomic operation in `{fn_name}`"))),
            Statement::ImageStore { .. } => return Err(ShaderError::forbidden(format!("image store in `{fn_name}`"))),
            Statement::WorkGroupUniformLoad { .. } => return Err(ShaderError::forbidden(format!("workgroup load in `{fn_name}`"))),
            Statement::ControlBarrier(_) | Statement::MemoryBarrier(_) => {
                return Err(ShaderError::forbidden(format!("barrier in `{fn_name}`")));
            }
            Statement::RayQuery { .. } | Statement::RayPipelineFunction(_) => {
                return Err(ShaderError::forbidden(format!("ray tracing operation in `{fn_name}`")));
            }
            Statement::SubgroupBallot { .. } | Statement::SubgroupGather { .. } | Statement::SubgroupCollectiveOperation { .. } => {
                return Err(ShaderError::forbidden(format!("subgroup operation in `{fn_name}`")));
            }
            Statement::CooperativeStore { .. } => {
                return Err(ShaderError::forbidden(format!("cooperative store in `{fn_name}`")));
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_untrusted_quotas(module: &Module, limits: &ShaderLimits) -> Result<(), ShaderError> {
    let fn_count = module.functions.len().saturating_add(module.entry_points.len());
    if fn_count > limits.max_functions {
        return Err(ShaderError::Limit { what: "functions", value: fn_count as u64, limit: limits.max_functions as u64 });
    }

    let mut expr_count = module.global_expressions.len();
    for (_, func) in module.functions.iter() {
        expr_count = expr_count.saturating_add(func.expressions.len());
    }
    for ep in &module.entry_points {
        expr_count = expr_count.saturating_add(ep.function.expressions.len());
    }
    if expr_count > limits.max_expressions {
        return Err(ShaderError::Limit { what: "IR expressions", value: expr_count as u64, limit: limits.max_expressions as u64 });
    }

    // Check every data type size in the module to reject unused oversized arrays/structs too.
    let mut type_bytes: Vec<Option<u64>> = vec![None; module.types.len()];
    for (handle, _) in module.types.iter() {
        let size = checked_type_bytes(module, handle, &mut type_bytes, limits.max_type_bytes)?;
        if size > limits.max_type_bytes {
            return Err(ShaderError::Limit { what: "type bytes", value: size, limit: limits.max_type_bytes });
        }
    }

    let mut private_bytes = 0u64;
    for (_, gv) in module.global_variables.iter() {
        if gv.space == AddressSpace::Private {
            let size = checked_type_bytes(module, gv.ty, &mut type_bytes, limits.max_type_bytes)?;
            private_bytes = private_bytes.saturating_add(size);
            if private_bytes > limits.max_private_bytes {
                return Err(ShaderError::Limit { what: "private variable bytes", value: private_bytes, limit: limits.max_private_bytes });
            }
        }
    }

    let mut total_local_bytes = 0u64;
    for (_, func) in module.functions.iter() {
        let fn_bytes = checked_local_bytes(module, func, &mut type_bytes, limits.max_type_bytes, limits.max_local_bytes)?;
        total_local_bytes = total_local_bytes.saturating_add(fn_bytes);
        if total_local_bytes > limits.max_local_bytes {
            return Err(ShaderError::Limit { what: "aggregate local bytes", value: total_local_bytes, limit: limits.max_local_bytes });
        }
    }
    for ep in &module.entry_points {
        let fn_bytes = checked_local_bytes(module, &ep.function, &mut type_bytes, limits.max_type_bytes, limits.max_local_bytes)?;
        total_local_bytes = total_local_bytes.saturating_add(fn_bytes);
        if total_local_bytes > limits.max_local_bytes {
            return Err(ShaderError::Limit { what: "aggregate local bytes", value: total_local_bytes, limit: limits.max_local_bytes });
        }
    }

    check_call_depth(module, limits.max_call_depth)?;
    Ok(())
}

fn module_has_loops(module: &Module) -> bool {
    module.functions.iter().any(|(_, func)| block_has_loops(&func.body))
        || module.entry_points.iter().any(|ep| block_has_loops(&ep.function.body))
}

fn block_has_loops(block: &Block) -> bool {
    block.iter().any(|stmt| match stmt {
        Statement::Loop { .. } => true,
        Statement::Block(b) => block_has_loops(b),
        Statement::If { accept, reject, .. } => block_has_loops(accept) || block_has_loops(reject),
        Statement::Switch { cases, .. } => cases.iter().any(|case| block_has_loops(&case.body)),
        _ => false,
    })
}

fn checked_local_bytes(
    module: &Module,
    func: &Function,
    cache: &mut [Option<u64>],
    type_limit: u64,
    local_limit: u64,
) -> Result<u64, ShaderError> {
    let mut sum = 0u64;
    for (_, lv) in func.local_variables.iter() {
        let size = checked_type_bytes(module, lv.ty, cache, type_limit)?;
        sum = sum.saturating_add(size);
        if sum > local_limit {
            return Err(ShaderError::Limit { what: "aggregate local bytes", value: sum, limit: local_limit });
        }
    }
    Ok(sum)
}

fn checked_type_bytes(module: &Module, handle: Handle<Type>, cache: &mut [Option<u64>], limit: u64) -> Result<u64, ShaderError> {
    let idx = handle.index();
    if let Some(cached) = cache.get(idx).copied().flatten() {
        return Ok(cached);
    }
    let size = match module.types[handle].inner {
        TypeInner::Scalar(s) => u64::from(s.width),
        TypeInner::Vector { size, scalar } => (size as u64).saturating_mul(u64::from(scalar.width)),
        TypeInner::Matrix { columns, rows, scalar } => {
            // In WGSL/std140 layout, a vec3 column occupies 4 scalar lanes.
            let col_lanes = if rows == VectorSize::Tri { 4 } else { rows as u64 };
            (columns as u64).saturating_mul(col_lanes).saturating_mul(u64::from(scalar.width))
        }
        TypeInner::Array { base, size, stride } => {
            let base_bytes = checked_type_bytes(module, base, cache, limit)?;
            let elem_stride = u64::from(stride).max(base_bytes);
            match size {
                ArraySize::Constant(n) => {
                    let total = u64::from(n.get()).saturating_mul(elem_stride);
                    if total > limit {
                        return Err(ShaderError::Limit { what: "type bytes", value: total, limit });
                    }
                    total
                }
                ArraySize::Pending(_) => return Err(ShaderError::forbidden("override-sized array is not allowed")),
                ArraySize::Dynamic => 0,
            }
        }
        TypeInner::Struct { ref members, span } => {
            let mut max_end = u64::from(span);
            for member in members {
                let m_bytes = checked_type_bytes(module, member.ty, cache, limit)?;
                max_end = max_end.max(u64::from(member.offset).saturating_add(m_bytes));
            }
            max_end
        }
        TypeInner::Image { .. } | TypeInner::Sampler { .. } | TypeInner::Pointer { .. } | TypeInner::ValuePointer { .. } => 0,
        _ => 0,
    };
    if let Some(slot) = cache.get_mut(idx) {
        *slot = Some(size);
    }
    Ok(size)
}

fn check_call_depth(module: &Module, max_depth: usize) -> Result<(), ShaderError> {
    // Naga stores helper functions in topological order (callees before callers).
    let mut depths: Vec<usize> = vec![0; module.functions.len()];
    for (handle, func) in module.functions.iter() {
        let mut depth = 0usize;
        collect_block_call_depth(&func.body, &depths, &mut depth);
        if depth > max_depth {
            return Err(ShaderError::Limit { what: "call depth", value: depth as u64, limit: max_depth as u64 });
        }
        if let Some(slot) = depths.get_mut(handle.index()) {
            *slot = depth;
        }
    }
    for ep in &module.entry_points {
        let mut depth = 0usize;
        collect_block_call_depth(&ep.function.body, &depths, &mut depth);
        if depth > max_depth {
            return Err(ShaderError::Limit { what: "call depth", value: depth as u64, limit: max_depth as u64 });
        }
    }
    Ok(())
}

fn collect_block_call_depth(block: &Block, fn_depths: &[usize], best: &mut usize) {
    for stmt in block {
        match stmt {
            Statement::Call { function, .. } => {
                let callee_depth = fn_depths.get(function.index()).copied().unwrap_or(0);
                *best = (*best).max(callee_depth.saturating_add(1));
            }
            Statement::Block(b) => collect_block_call_depth(b, fn_depths, best),
            Statement::If { accept, reject, .. } => {
                collect_block_call_depth(accept, fn_depths, best);
                collect_block_call_depth(reject, fn_depths, best);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    collect_block_call_depth(&case.body, fn_depths, best);
                }
            }
            Statement::Loop { body, continuing, .. } => {
                collect_block_call_depth(body, fn_depths, best);
                collect_block_call_depth(continuing, fn_depths, best);
            }
            _ => {}
        }
    }
}

fn check_entry_points(module: &Module, desc: &ShaderDesc) -> Result<Stages, ShaderError> {
    match desc.kind {
        ShaderKind::Effect { .. } if desc.vertex.is_some() || desc.compute.is_some() || desc.fragment.is_none() => {
            return Err(ShaderError::abi("effect shader must declare only a fragment entry point"));
        }
        ShaderKind::Material if desc.compute.is_some() || desc.fragment.is_none() => {
            return Err(ShaderError::abi("material shader must declare a fragment entry point and no compute entry point"));
        }
        ShaderKind::Compute if desc.vertex.is_some() || desc.fragment.is_some() || desc.compute.is_none() => {
            return Err(ShaderError::abi("compute shader must declare only a compute entry point"));
        }
        ShaderKind::Sprite { .. } if desc.vertex.is_some() || desc.compute.is_some() || desc.fragment.is_none() => {
            return Err(ShaderError::abi("sprite shader must declare only a fragment entry point"));
        }
        _ => {}
    }

    let mut found_vertex: Option<&str> = None;
    let mut found_fragment: Option<&str> = None;
    let mut found_compute: Option<&str> = None;

    for ep in &module.entry_points {
        match ep.stage {
            ShaderStage::Vertex => {
                if let Some(first) = found_vertex {
                    return Err(ShaderError::abi(format!("unexpected extra vertex entry point `{}` (already have `{first}`)", ep.name)));
                }
                found_vertex = Some(&ep.name);
            }
            ShaderStage::Fragment => {
                if let Some(first) = found_fragment {
                    return Err(ShaderError::abi(format!("unexpected extra fragment entry point `{}` (already have `{first}`)", ep.name)));
                }
                found_fragment = Some(&ep.name);
            }
            ShaderStage::Compute => {
                if let Some(first) = found_compute {
                    return Err(ShaderError::abi(format!("unexpected extra compute entry point `{}` (already have `{first}`)", ep.name)));
                }
                if ep.workgroup_size_overrides.is_some() {
                    return Err(ShaderError::forbidden(format!("compute entry point `{}` uses workgroup_size overrides", ep.name)));
                }
                let [x, y, z] = ep.workgroup_size;
                let total = u64::from(x).saturating_mul(u64::from(y)).saturating_mul(u64::from(z));
                if x == 0 || y == 0 || z == 0 || total > MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP {
                    return Err(ShaderError::Limit {
                        what: "workgroup invocations",
                        value: total,
                        limit: MAX_COMPUTE_INVOCATIONS_PER_WORKGROUP,
                    });
                }
                found_compute = Some(&ep.name);
            }
            other => return Err(ShaderError::abi(format!("entry point `{}` has unsupported stage {other:?}", ep.name))),
        }
    }

    match_declared_entry("vertex", desc.vertex.as_deref(), found_vertex)?;
    match_declared_entry("fragment", desc.fragment.as_deref(), found_fragment)?;
    match_declared_entry("compute", desc.compute.as_deref(), found_compute)?;

    Ok(Stages { vertex: found_vertex.is_some(), fragment: found_fragment.is_some(), compute: found_compute.is_some() })
}

fn match_declared_entry(stage: &str, declared: Option<&str>, actual: Option<&str>) -> Result<(), ShaderError> {
    match (declared, actual) {
        (Some(want), Some(got)) if want == got => Ok(()),
        (Some(want), Some(got)) => Err(ShaderError::abi(format!("{stage} entry point declared as `{want}`, found `{got}`"))),
        (Some(want), None) => Err(ShaderError::abi(format!("missing declared {stage} entry point `{want}`"))),
        (None, Some(got)) => Err(ShaderError::abi(format!("unexpected undeclared {stage} entry point `{got}`"))),
        (None, None) => Ok(()),
    }
}
