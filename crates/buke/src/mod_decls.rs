//! What the `@component`, `@event` and `@provide` declarations of a mod turn into (spec 5.3,
//! steps D3-D5, design §6.2–§6.3):
//! the records for `mod.toml` `meta.component`, the section 13 interface, and the locally
//! augmented API index that lets the mod's own code use its declarations.
//!
//! * A component is the struct `mod:<id>/<Name>`, owned by `mod:<id>`, with the component id
//!   `fnv1a32` of that name (what the engine registers). It is not part of the module binary.
//! * An event is `<id>.<Name>`. With fields its payload is the own struct `<Name>` of the
//!   interface; without fields it has no payload. Locally a payload-less event still has an
//!   empty struct `<Name>`, so that `Name()` and `events.read(Name)` work.
//! * `@provide` functions reference `PROVIDE_SCRATCH` (`0x4500..=0x54FF`, 4096 bytes), emit
//!   deduplicated `Interface.structs` (own structs with empty owner, external structs keeping their
//!   registered owner, vectors as canonical `BukeVec2`/`BukeVec3`/`BukeVec4`), and lower non-scalar
//!   results to trailing `__buke_out_*` parameters.

use crate::ast::{AbiTy, Program, RecordInfo};
use crate::diag::{Diagnostic, Span};
use crate::structs::{PROVIDE_SCRATCH, PROVIDE_SCRATCH_CAP, is_canonical_wire_vec, same_struct_layout, wire_vec_desc};
use efevm::api::fnv1a32;
use efevm::api::json::Value;
use efevm::{ApiIndex, ApiType, EventDesc, Interface, NamespaceInfo, Param, Prim, Provide, ProvidedEvent, StructDesc};
use std::collections::BTreeSet;

/// One field of a [`ComponentDecl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentFieldDecl {
    pub name: String,
    /// The `type` string of `mod.toml` (`i32`, `f32`, `entity`, ...).
    pub prim_name: String,
    /// 1, or N for a `VecN`.
    pub count: u32,
    pub doc: String,
}

/// One `@component` class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentDecl {
    /// The class name, without the `mod:<id>/` prefix.
    pub name: String,
    pub tracked: bool,
    /// The class docstring, or empty.
    pub doc: String,
    pub fields: Vec<ComponentFieldDecl>,
}

impl ComponentDecl {
    /// One entry of `meta.component`, as `efemod::components::parse_components_raw` reads it.
    pub fn to_json_value(&self) -> Value {
        let s = |v: &str| Value::Str(v.to_string());
        let pair = |k: &str, v: Value| (k.to_string(), v);
        let fields = self
            .fields
            .iter()
            .map(|f| {
                Value::Obj(vec![
                    pair("name", s(&f.name)),
                    pair("type", s(&f.prim_name)),
                    pair("count", Value::Num(f.count.to_string())),
                    pair("doc", s(&f.doc)),
                ])
            })
            .collect();
        Value::Obj(vec![
            pair("name", s(&self.name)),
            pair("doc", s(&self.doc)),
            pair("tracked", Value::Bool(self.tracked)),
            pair("fields", Value::Arr(fields)),
        ])
    }
}

fn layout(r: &RecordInfo, owner: &str) -> Result<StructDesc, String> {
    let fields: Vec<(String, Prim, u32, String)> = r.fields.iter().map(|f| (f.name.clone(), f.prim, f.count, String::new())).collect();
    StructDesc::repr_c(r.struct_name.as_str(), owner, r.doc.clone().unwrap_or_default(), &fields)
}

fn event_doc(r: &RecordInfo, mod_id: &str) -> String {
    match &r.doc {
        Some(d) if !d.trim().is_empty() => d.clone(),
        _ => format!("Event `{}` of mod `{mod_id}`.", r.name),
    }
}

/// `api` plus the declarations of `program`. Events the mod `mod_id` registered earlier (a
/// reload) are replaced by the declared ones; its own structs of the same name too. A name
/// someone else owns is an error.
pub(crate) fn augment(api: &ApiIndex, program: &Program, mod_id: &str) -> Result<ApiIndex, Vec<Diagnostic>> {
    let mut ix = api.clone();
    ix.events.retain(|e| !(e.namespace == mod_id && e.owner == mod_id));
    let component_owner = format!("mod:{mod_id}");
    let mut diags = Vec::new();
    let records = program.components.iter().map(|c| (&c.record, true)).chain(program.events.iter().map(|e| (e, false)));
    for (r, is_component) in records {
        let owner = if is_component { component_owner.as_str() } else { mod_id };
        let mut desc = match layout(r, owner) {
            Ok(d) => d,
            Err(m) => {
                diags.push(Diagnostic::error(r.span, format!("`{}`: {m}", r.name)));
                continue;
            }
        };
        ix.types.retain(|t| !(t.name == desc.name && t.owner == owner));
        if ix.types.iter().any(|t| t.name == desc.name) {
            diags.push(Diagnostic::error(r.span, format!("`{}` is already a struct of the host; rename the class", r.name)));
            continue;
        }
        if is_component {
            let id = fnv1a32(desc.name.as_bytes());
            if let Some(other) = ix.types.iter().find(|t| t.component == Some(id)) {
                diags.push(Diagnostic::error(
                    r.span,
                    format!("the component id of `{}` collides with `{}`; rename the class", r.name, other.name),
                ));
                continue;
            }
            desc.component = Some(id);
        } else {
            ix.events.push(EventDesc {
                namespace: mod_id.to_string(),
                name: r.name.clone(),
                payload: Some(desc.name.clone()),
                doc: event_doc(r, mod_id),
                owner: mod_id.to_string(),
            });
        }
        ix.types.push(desc);
    }
    if !diags.is_empty() {
        return Err(diags);
    }
    if !program.events.is_empty() && ix.namespace(mod_id).is_none() {
        ix.namespaces.push(NamespaceInfo {
            name: mod_id.to_string(),
            version: 1,
            owner: mod_id.to_string(),
            doc: format!("Mod `{mod_id}`."),
        });
    }
    ix.sort();
    Ok(ix)
}

fn validate_provide_ty(ty: &AbiTy, span: Span, what: &str, program: &Program, api: &ApiIndex, mod_id: &str, diags: &mut Vec<Diagnostic>) {
    match ty {
        AbiTy::Struct(name) => {
            if name.starts_with("mod:") {
                diags.push(Diagnostic::error(
                    span,
                    format!("{what}: `{name}` cannot cross mods (`mod:<id>/Name` is not allowed); use an ordinary named payload struct"),
                ));
                return;
            }
            if program.components.iter().any(|c| c.record.name == *name) {
                diags.push(Diagnostic::error(
                    span,
                    format!(
                        "{what}: `{name}` is a `@component` (`mod:{mod_id}/{name}`), which cannot cross mods; use an ordinary named payload struct"
                    ),
                ));
                return;
            }
            let Some(desc) = api.struct_type(name) else {
                diags.push(Diagnostic::error(
                    span,
                    format!("{what}: `{name}` is not a registered struct (only host structs and `@event` payload structs can cross mods)"),
                ));
                return;
            };
            if desc.name.starts_with("mod:") || !efevm::api::is_ident(&desc.name) {
                diags.push(Diagnostic::error(
                    span,
                    format!(
                        "{what}: `{}` cannot cross mods (`mod:<id>/Name` is not allowed); use an ordinary named payload struct",
                        desc.name
                    ),
                ));
                return;
            }
            if desc.owner.is_empty() && desc.component.is_some() {
                diags.push(Diagnostic::error(span, format!("{what}: component struct `{}` has no owner and cannot cross mods", desc.name)));
                return;
            }
            if let Err(m) = desc.validate() {
                diags.push(Diagnostic::error(span, format!("{what}: invalid struct layout for `{name}`: {m}")));
                return;
            }
            if desc.size > PROVIDE_SCRATCH_CAP {
                diags.push(Diagnostic::error(
                    span,
                    format!("{what}: struct `{name}` is {} bytes, more than the {PROVIDE_SCRATCH_CAP} byte provider scratch", desc.size),
                ));
            }
        }
        AbiTy::Vec(n) => {
            let want = match wire_vec_desc(*n, "") {
                Ok(d) => d,
                Err(m) => {
                    diags.push(Diagnostic::error(span, format!("{what}: {m}")));
                    return;
                }
            };
            if let Some(existing) = api.struct_type(&want.name)
                && is_canonical_wire_vec(existing).is_none()
            {
                diags.push(Diagnostic::error(
                    span,
                    format!("{what}: wire struct `{}` collides with an existing incompatible struct of the same name", want.name),
                ));
            }
        }
        AbiTy::I64 | AbiTy::I32 | AbiTy::U32 | AbiTy::F64 | AbiTy::F32 | AbiTy::Bool | AbiTy::Entity | AbiTy::Str | AbiTy::Bytes => {}
    }
}

/// Validates struct and wire-vector references in every `@provide` signature against the
/// augmented `api` index.
pub(crate) fn validate_provides(program: &Program, api: &ApiIndex, mod_id: &str) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    for p in &program.provides {
        for (pname, ty) in &p.params {
            validate_provide_ty(ty, p.span, &format!("`@provide` parameter `{pname}` of `{}`", p.name), program, api, mod_id, &mut diags);
        }
        if let Some(ret) = &p.ret {
            validate_provide_ty(ret, p.span, &format!("`@provide` return type of `{}`", p.name), program, api, mod_id, &mut diags);
        }
    }
    diags
}

/// Struct names of the declared events that have no payload.
pub(crate) fn unit_events(program: &Program) -> BTreeSet<String> {
    program.events.iter().filter(|e| e.fields.is_empty()).map(|e| e.struct_name.clone()).collect()
}

fn push_struct(iface: &mut Interface, desc: &StructDesc, own: bool) -> Result<(), String> {
    desc.validate()?;
    if let Some(existing) = iface.structs.iter().find(|s| s.name == desc.name) {
        if !same_struct_layout(existing, desc) {
            return Err(format!("struct `{}` has conflicting layouts in the interface", desc.name));
        }
        return Ok(());
    }
    let mut entry = desc.clone();
    if own {
        entry.owner.clear();
    }
    iface.structs.push(entry);
    Ok(())
}

fn include_provide_ty(iface: &mut Interface, ty: &AbiTy, program: &Program, api: &ApiIndex) -> Result<(), String> {
    match ty {
        AbiTy::Struct(name) => {
            if name.starts_with("mod:") {
                return Err(format!("`{name}` cannot cross mods (`mod:<id>/Name` is not allowed)"));
            }
            let Some(desc) = api.struct_type(name) else {
                return Err(format!("unknown struct `{name}` in `@provide` signature"));
            };
            if desc.name.starts_with("mod:") || !efevm::api::is_ident(&desc.name) {
                return Err(format!("`{}` cannot cross mods (`mod:<id>/Name` is not allowed)", desc.name));
            }
            let is_own = program.events.iter().any(|e| e.struct_name == *name);
            push_struct(iface, desc, is_own)
        }
        AbiTy::Vec(n) => {
            let want = wire_vec_desc(*n, "")?;
            if let Some(existing) = api.struct_type(&want.name) {
                if is_canonical_wire_vec(existing).is_none() {
                    return Err(format!("wire struct `{}` collides with an existing incompatible struct", want.name));
                }
                let is_own = program.events.iter().any(|e| e.struct_name == want.name);
                push_struct(iface, existing, is_own)
            } else {
                push_struct(iface, &want, true)
            }
        }
        AbiTy::I64 | AbiTy::I32 | AbiTy::U32 | AbiTy::F64 | AbiTy::F32 | AbiTy::Bool | AbiTy::Entity | AbiTy::Str | AbiTy::Bytes => Ok(()),
    }
}

/// The section 13 interface: `None` when the module declares no event and no `@provide`.
/// `wrappers[k]` is the function index of the wrapper of `program.provides[k]`.
pub(crate) fn interface(program: &Program, api: &ApiIndex, mod_id: &str, wrappers: &[u32]) -> Result<Option<Interface>, String> {
    if program.events.is_empty() && program.provides.is_empty() {
        return Ok(None);
    }
    let mut iface = Interface { scratch: Some((crate::num::u64_of(PROVIDE_SCRATCH), PROVIDE_SCRATCH_CAP)), ..Default::default() };
    for e in &program.events {
        let payload = if e.fields.is_empty() {
            None
        } else {
            // an own struct of the interface has an empty owner
            let d = layout(e, "")?;
            push_struct(&mut iface, &d, true)?;
            Some(e.struct_name.clone())
        };
        iface.events.push(ProvidedEvent { name: e.name.clone(), payload, doc: event_doc(e, mod_id) });
    }
    for (p, func) in program.provides.iter().zip(wrappers) {
        for (_, ty) in &p.params {
            include_provide_ty(&mut iface, ty, program, api)?;
        }
        if let Some(ret) = &p.ret {
            include_provide_ty(&mut iface, ret, program, api)?;
        }
        let mut params: Vec<Param> = p.params.iter().map(|(n, t)| Param::new(n.clone(), t.api())).collect();
        let results = match &p.ret {
            None => Vec::new(),
            Some(ret) if ret.is_out_ret() => {
                if let Some(out_p) = ret.out_param() {
                    params.push(out_p);
                }
                match ret {
                    AbiTy::Str | AbiTy::Bytes => {
                        let mut result = "value".to_string();
                        while params.iter().any(|x| x.name == result) {
                            result.push('_');
                        }
                        vec![Param::new(result, ApiType::I64)]
                    }
                    AbiTy::Struct(_) | AbiTy::Vec(_) => Vec::new(),
                    AbiTy::I64 | AbiTy::I32 | AbiTy::U32 | AbiTy::F64 | AbiTy::F32 | AbiTy::Bool | AbiTy::Entity => Vec::new(),
                }
            }
            Some(ret) => {
                let mut result = "value".to_string();
                while params.iter().any(|x| x.name == result) {
                    result.push('_');
                }
                vec![Param::new(result, ret.api())]
            }
        };
        iface.provides.push(Provide { name: p.name.clone(), func: *func, doc: p.doc.clone(), params, results });
    }
    Ok(Some(iface))
}

/// The `@component` records in declaration order.
pub(crate) fn components(program: &Program) -> Vec<ComponentDecl> {
    program
        .components
        .iter()
        .map(|c| ComponentDecl {
            name: c.record.name.clone(),
            tracked: c.tracked,
            doc: c.record.doc.clone().unwrap_or_default(),
            fields: c
                .record
                .fields
                .iter()
                .map(|f| ComponentFieldDecl {
                    name: f.name.clone(),
                    prim_name: f.prim.name().to_string(),
                    count: f.count,
                    doc: String::new(),
                })
                .collect(),
        })
        .collect()
}
