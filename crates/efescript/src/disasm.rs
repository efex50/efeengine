//! Disassembler: efevm module -> `.efa` text (contract: docs/efa-syntax.md section 12).
//!
//! The output uses raw forms only (no call sugar, no immediates in source positions), so the
//! assembler turns it back into the same module (the `lines` section aside). Anything `.efa`
//! cannot express is reported as a `; warning:` comment.

use efevm::{ExportKind, Module, ModuleData, ValType};
use std::collections::HashSet;

use crate::escape::inline;
use crate::num::{low_i32, to_u32, to_usize};

mod format;
mod func;
mod names;
#[cfg(test)]
mod tests;

use format::{data_lines, f32_text, f64_text};
use func::function_lines;
use names::{absolute, expected_types, func_name, import_name, sanitize, sig_text, type_text, unique, valid_ident};

/// Prints `module` as `.efa` source that assembles back to the same module.
pub fn disassemble(module: &Module) -> String {
    disassemble_data(module.data())
}

/// Same as [`disassemble`] for raw (possibly unverified) module data. Never panics; indices that
/// are out of range print as `f{N}` / `g{N}` / `r{N}`.
pub fn disassemble_data(d: &ModuleData) -> String {
    let nimports = d.imports.len();
    let mut imports_group: Vec<String> = Vec::new();

    // Imports.
    let mut fnames: Vec<String> = Vec::new();
    for imp in &d.imports {
        let (text, changed) = import_name(&imp.namespace, &imp.name);
        if changed {
            let written = inline(&format!("{}.{}", imp.namespace, imp.name)).into_owned();
            imports_group.push(format!("; warning: import \"{written}\" is not a valid qualified name, printed as {text}"));
        }
        let sig = d.types.get(to_usize(imp.type_idx));
        imports_group.push(format!("import {}{}", text, sig_text(sig)));
        fnames.push(text);
    }

    // Function names.
    let mut used: HashSet<String> = HashSet::new();
    for (i, _) in d.functions.iter().enumerate() {
        let abs = absolute(nimports, i);
        let named = d.names.funcs.iter().find(|(f, _)| *f == abs).map(|(_, n)| n.as_str());
        let exported = d.exports.iter().find(|e| matches!(e.kind, ExportKind::Func(f) if f == abs)).map(|e| e.name.as_str());
        let base = match named.or(exported) {
            Some(n) => sanitize(n),
            None => sanitize(&format!("f{abs}")),
        };
        fnames.push(unique(base, abs, &mut used));
    }
    // Exports of imports cannot be expressed.
    for e in &d.exports {
        if let ExportKind::Func(f) = e.kind {
            if to_usize(f) < nimports {
                imports_group.push(format!("; warning: export \"{}\" of an import cannot be expressed", inline(&e.name)));
            }
        }
    }

    // Memory (and the type table check).
    let mut mem_group: Vec<String> = Vec::new();
    if expected_types(d).as_ref() != Some(&d.types) {
        mem_group.push("; warning: the type table has unused or reordered types, it cannot be expressed".into());
    }
    mem_group.push(match d.memory.max_pages {
        Some(max) => format!("memory {} {}", d.memory.min_pages, max),
        None => format!("memory {}", d.memory.min_pages),
    });

    // Globals.
    let mut gnames: Vec<Option<String>> = vec![None; d.globals.len()];
    let mut gexported: Vec<bool> = vec![false; d.globals.len()];
    let mut gused: HashSet<String> = HashSet::new();
    let mut globals_group: Vec<String> = Vec::new();
    for (gi, slot) in gnames.iter_mut().enumerate() {
        let first_ok = d
            .exports
            .iter()
            .find(|e| matches!(e.kind, ExportKind::Global(g) if to_usize(g) == gi) && valid_ident(&e.name) && !gused.contains(&e.name));
        if let Some(e) = first_ok {
            gused.insert(e.name.clone());
            *slot = Some(e.name.clone());
            if let Some(x) = gexported.get_mut(gi) {
                *x = true;
            }
        }
    }
    let gnames: Vec<String> = gnames
        .into_iter()
        .enumerate()
        .map(|(gi, n)| match n {
            Some(n) => n,
            None => unique(sanitize(&format!("g{gi}")), to_u32(gi), &mut gused),
        })
        .collect();
    for (gi, g) in d.globals.iter().enumerate() {
        let name = gnames.get(gi).cloned().unwrap_or_else(|| format!("g{gi}"));
        for e in &d.exports {
            if matches!(e.kind, ExportKind::Global(x) if to_usize(x) == gi) && e.name != name {
                globals_group.push(format!("; warning: export \"{}\" of global {} cannot be expressed", inline(&e.name), name));
            }
        }
        let init = match g.ty {
            ValType::I32 => format!("{}", low_i32(g.init)),
            ValType::I64 => format!("{}", g.init.cast_signed()),
            ValType::F32 => f32_text(low_i32(g.init).cast_unsigned()),
            ValType::F64 => f64_text(g.init),
        };
        globals_group.push(format!(
            "{}global {}{}: {} = {}",
            if gexported.get(gi).copied().unwrap_or(false) { "export " } else { "" },
            if g.mutable { "mut " } else { "" },
            name,
            type_text(g.ty),
            init
        ));
    }

    // Table.
    let mut table_group: Vec<String> = Vec::new();
    if !d.table.is_empty() {
        let entries: Vec<String> = d
            .table
            .iter()
            .map(|e| match e {
                Some(i) => func_name(&fnames, *i),
                None => "null".to_string(),
            })
            .collect();
        table_group.push(format!("table [{}]", entries.join(", ")));
    }

    // Data.
    let data_group = data_lines(d);

    // Functions.
    let mut func_groups: Vec<Vec<String>> = Vec::new();
    for (i, f) in d.functions.iter().enumerate() {
        let abs = absolute(nimports, i);
        func_groups.push(function_lines(d, abs, f, &fnames, &gnames));
    }

    // Section 12 is printed as a comment: `.efa` has no syntax for it, the assembler writes it
    // when given `--api`. A disassembly without the comment is therefore not byte-identical
    // for modules that have the section (reassemble with the same index to get it back).
    let api_group: Vec<String> = match &d.api {
        Some(api) => {
            let ns: Vec<String> = api.namespaces.iter().map(|(n, v)| format!("{}@{v}", inline(n))).collect();
            vec![format!("; api fnv1a64:{:016x} {}", api.hash, ns.join(" ")).trim_end().to_string()]
        }
        None => Vec::new(),
    };
    let mut groups: Vec<Vec<String>> = vec![api_group, imports_group, mem_group, globals_group, table_group, data_group];
    groups.extend(func_groups);
    let mut out = String::new();
    let mut first = true;
    for g in groups.iter().filter(|g| !g.is_empty()) {
        if !first {
            out.push('\n');
        }
        first = false;
        for l in g {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}
