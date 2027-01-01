//! Data/global encoding, API index constants, and import/struct lookup helpers.

use efevm::api::{ApiIndex, Prim, StructDesc};
use efevm::FuncType;

use super::value::{type_val, Konst, Val};
use super::{Env, Res, VKind, ValueInfo};
use crate::asm::ast::{DataDecl, DataKind, GlobalDecl, ImportDecl, Operand, Span, Ty};
use crate::asm::diag::Diagnostic;

/// The bytes of a non-`resb` data item.
pub(super) fn data_bytes(env: &Env, d: &DataDecl, diags: &mut Vec<Diagnostic>) -> Vec<u8> {
    let mut out = Vec::new();
    for v in &d.values {
        if let Err(e) = data_value(env, d.kind, v, &mut out) {
            diags.push(e);
        }
    }
    out
}

fn data_value(env: &Env, kind: DataKind, op: &Operand, out: &mut Vec<u8>) -> Res<()> {
    if let Operand::Str(bytes, span) = op {
        if kind != DataKind::Db {
            return Err(env.err(*span, format!("a string is only valid in `db`, not `{}`", kind.name())));
        }
        out.extend_from_slice(bytes);
        return Ok(());
    }
    let val = env.value_of(op)?;
    let span = op.span();
    let ranged = |lo: i128, hi: i128, what: &str| -> Res<i128> {
        match &val {
            Val::Float(_) => Err(env.err(span, "float literal in an integer position")),
            Val::Int(n) if (lo..=hi).contains(n) => Ok(*n),
            Val::Int(n) => Err(env.err(span, format!("integer {n} does not fit in {what}"))),
        }
    };
    match kind {
        DataKind::Db => out.extend_from_slice(&crate::num::low_bytes::<1>(ranged(-128, 255, "a byte (-128..=255)")?)),
        DataKind::Dw => out.extend_from_slice(&crate::num::low_bytes::<2>(ranged(-32768, 65535, "16 bits")?)),
        DataKind::Dd | DataKind::Dq => {
            let wide = kind == DataKind::Dq;
            let ty = match (&val, wide) {
                (Val::Float(_), false) => Ty::F32,
                (Val::Float(_), true) => Ty::F64,
                (Val::Int(_), false) => Ty::I32,
                (Val::Int(_), true) => Ty::I64,
            };
            match type_val(ty, &val).map_err(|m| env.err(span, m))? {
                Konst::I32(v) => out.extend_from_slice(&v.cast_unsigned().to_le_bytes()),
                Konst::F32(f) => out.extend_from_slice(&f.to_bits().to_le_bytes()),
                Konst::I64(v) => out.extend_from_slice(&v.cast_unsigned().to_le_bytes()),
                Konst::F64(f) => out.extend_from_slice(&f.to_bits().to_le_bytes()),
            }
        }
        DataKind::Resb => {}
    }
    Ok(())
}

/// The initial value of a global of type `ty`.
pub(super) fn global_init(env: &Env, g: &GlobalDecl) -> Res<Konst> {
    let val = env.value_of(&g.init)?;
    type_val(g.ty.ty, &val).map_err(|m| env.err(g.init.span(), m))
}

/// The bits of a typed constant, as `ModuleBuilder::global` takes them.
pub(super) fn konst_bits(k: Konst) -> u64 {
    match k {
        Konst::I32(v) => u64::from(v.cast_unsigned()),
        Konst::I64(v) => v.cast_unsigned(),
        Konst::F32(v) => u64::from(v.to_bits()),
        Konst::F64(v) => v.to_bits(),
    }
}

/// Defines `S.size`, `S.align`, `S.id` (components) and `S.<field>` (byte offset) for every
/// struct of the index. A field named `size`, `align` or `id` loses against the structural
/// constant of the same name.
pub(super) fn define_api_consts(env: &mut Env, api: &ApiIndex) {
    for t in &api.types {
        let mut consts: Vec<(String, i128)> =
            vec![(format!("{}.size", t.name), i128::from(t.size)), (format!("{}.align", t.name), i128::from(t.align))];
        if let Some(id) = t.component {
            consts.push((format!("{}.id", t.name), i128::from(id)));
        }
        for f in &t.fields {
            consts.push((format!("{}.{}", t.name, f.name), i128::from(f.offset)));
        }
        for (name, v) in consts {
            if env.values.contains_key(&name) {
                continue;
            }
            env.value_names.push(name.clone());
            env.api_consts.insert(name.clone());
            env.values.insert(name, ValueInfo { val: Val::Int(v), span: Span::none(), kind: VKind::Const });
        }
    }
}

/// The diagnostic for `import ns.name(...)` whose declaration differs from the index.
pub(super) fn import_mismatch(env: &Env, imp: &ImportDecl, f: &efevm::api::HostFn, declared: &FuncType) -> Diagnostic {
    env.err(
        imp.qualified.span,
        format!(
            "signature mismatch for `{}`: declared {declared}, but the API index has {}{} which lowers to {}",
            imp.qualified.name,
            imp.qualified.name,
            f.signature_text(),
            f.func_type()
        ),
    )
}

pub(super) fn prim_of(name: &str) -> Option<Prim> {
    Prim::ALL.iter().copied().find(|p| p.name() == name)
}

/// The struct of the index called `name`, as a section-13 copy (with its owner).
pub(super) fn index_struct(api: Option<&ApiIndex>, name: &str) -> Option<StructDesc> {
    let api = api?;
    let mut d = api.types.iter().find(|t| t.name == name)?.clone();
    if d.owner.is_empty() {
        d.owner.clone_from(&api.game);
    }
    Some(d)
}
