//! What the `@component`, `@event` and `@provide` declarations of a mod turn into (spec 5.3,
//! steps D3-D5):
//! the records for `mod.toml` `meta.component`, the section 13 interface, and the locally
//! augmented API index that lets the mod's own code use its declarations.
//!
//! * A component is the struct `mod:<id>/<Name>`, owned by `mod:<id>`, with the component id
//!   `fnv1a32` of that name (what the engine registers). It is not part of the module binary.
//! * An event is `<id>.<Name>`. With fields its payload is the own struct `<Name>` of the
//!   interface; without fields it has no payload. Locally a payload-less event still has an
//!   empty struct `<Name>`, so that `Name()` and `events.read(Name)` work.

use crate::ast::{Program, RecordInfo};
use crate::compile::{ComponentDecl, ComponentFieldDecl};
use crate::diag::Diagnostic;
use crate::structs::{SCRATCH, SCRATCH_CAP};
use efevm::api::fnv1a32;
use efevm::{ApiIndex, EventDesc, Interface, NamespaceInfo, Param, Prim, Provide, ProvidedEvent, StructDesc};
use std::collections::BTreeSet;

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

/// Struct names of the declared events that have no payload.
pub(crate) fn unit_events(program: &Program) -> BTreeSet<String> {
    program.events.iter().filter(|e| e.fields.is_empty()).map(|e| e.struct_name.clone()).collect()
}

/// The section 13 interface: `None` when the module declares no event and no `@provide`.
/// `wrappers[k]` is the function index of the wrapper of `program.provides[k]`.
pub(crate) fn interface(program: &Program, mod_id: &str, wrappers: &[u32]) -> Result<Option<Interface>, String> {
    if program.events.is_empty() && program.provides.is_empty() {
        return Ok(None);
    }
    let mut iface = Interface { scratch: Some((crate::num::u64_of(SCRATCH), SCRATCH_CAP)), ..Default::default() };
    for e in &program.events {
        let payload = if e.fields.is_empty() {
            None
        } else {
            // an own struct of the interface has an empty owner
            iface.structs.push(layout(e, "")?);
            Some(e.struct_name.clone())
        };
        iface.events.push(ProvidedEvent { name: e.name.clone(), payload, doc: event_doc(e, mod_id) });
    }
    for (p, func) in program.provides.iter().zip(wrappers) {
        let mut result = "value".to_string();
        while p.params.iter().any(|(n, _)| *n == result) {
            result.push('_');
        }
        iface.provides.push(Provide {
            name: p.name.clone(),
            func: *func,
            doc: p.doc.clone(),
            params: p.params.iter().map(|(n, t)| Param::new(n.clone(), t.api())).collect(),
            results: p.ret.iter().map(|t| Param::new(result.clone(), t.api())).collect(),
        });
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
