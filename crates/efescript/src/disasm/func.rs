//! Function disassembly: register names, stack sizing, labels and instructions.

use efevm::{ExportKind, FuncType, Inst, ModuleData, Shape};
use std::collections::{BTreeSet, HashMap, HashSet};

use super::format::{f32_text, f64_text};
use super::names::{count, full_sig_text, func_name, results_text, sanitize, type_text, unique};
use crate::escape::inline;
use crate::num::{to_u32, to_usize};

// ---------------------------------------------------------------------------------------------
// Functions

struct RegNames {
    names: Vec<String>,
    /// Number of names on the `reg` line.
    reg_line: Vec<String>,
    nparams: usize,
    contiguous: bool,
}

impl RegNames {
    fn get(&self, r: u32) -> String {
        match self.names.get(to_usize(r)) {
            Some(n) if !n.is_empty() => n.clone(),
            _ => format!("r{r}"),
        }
    }
}

fn reg_names(d: &ModuleData, abs: u32, nparams: usize) -> RegNames {
    let mut map: HashMap<u32, &str> = HashMap::new();
    for (f, r, n) in &d.names.regs {
        if *f == abs {
            map.entry(*r).or_insert(n.as_str());
        }
    }
    let mut used: HashSet<String> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    // Parameters.
    for k in 0..nparams {
        match map.get(&to_u32(k)) {
            Some(n) => names.push(unique(sanitize(n), to_u32(k), &mut used)),
            None => names.push(String::new()),
        }
    }
    // The contiguous run after the parameters.
    let mut reg_line = Vec::new();
    let mut k = nparams;
    while let Some(n) = map.get(&to_u32(k)) {
        let s = unique(sanitize(n), to_u32(k), &mut used);
        names.push(s.clone());
        reg_line.push(s);
        k = k.saturating_add(1);
    }
    let contiguous = map.keys().all(|r| to_usize(*r) < k);
    RegNames { names, reg_line, nparams, contiguous }
}

fn required_nregs(d: &ModuleData, f: &efevm::Function, base: u64) -> u64 {
    let mut n = base;
    let mut bump = |v: u64| {
        if v > n {
            n = v;
        }
    };
    let results = d.types.get(to_usize(f.type_idx)).map_or(0, |t| count(&t.results));
    for i in &f.code {
        let (a, b, c) = (u64::from(i.a), u64::from(i.b), u64::from(i.c));
        match i.op.shape() {
            Shape::None | Shape::Jmp => {}
            Shape::D | Shape::ConstI32 | Shape::ConstI64 | Shape::ConstF32 | Shape::ConstF64 => bump(a.saturating_add(1)),
            Shape::DA | Shape::Load | Shape::Store => {
                bump(a.saturating_add(1));
                bump(b.saturating_add(1));
            }
            Shape::DAB | Shape::ABC => {
                bump(a.saturating_add(1));
                bump(b.saturating_add(1));
                bump(c.saturating_add(1));
            }
            Shape::Select => {
                let (ra, rb) = i.select_regs();
                bump(a.saturating_add(1));
                bump(b.saturating_add(1));
                bump(u64::from(ra).saturating_add(1));
                bump(u64::from(rb).saturating_add(1));
            }
            Shape::GlobalGet | Shape::Br => bump(a.saturating_add(1)),
            Shape::GlobalSet => bump(b.saturating_add(1)),
            Shape::BrTable => bump(a.saturating_add(1)),
            Shape::Call => {
                let t = d.func_type(i.a);
                let w = t.map_or(0, |t| count(&t.params).max(count(&t.results)));
                bump(b.saturating_add(w));
            }
            Shape::CallIndirect => {
                let t = d.types.get(to_usize(i.a));
                let w = t.map_or(0, |t| count(&t.params).max(count(&t.results)));
                bump(b.saturating_add(1));
                bump(c.saturating_add(w));
            }
            Shape::Ret => bump(a.saturating_add(results)),
        }
    }
    n
}

pub(super) fn function_lines(d: &ModuleData, abs: u32, f: &efevm::Function, fnames: &[String], gnames: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let name = func_name(fnames, abs);
    let ty = d.types.get(to_usize(f.type_idx));
    let empty = FuncType::default();
    let ty = ty.unwrap_or(&empty);
    let rn = reg_names(d, abs, ty.params.len());

    // Exports.
    let mut exported = false;
    for e in &d.exports {
        if matches!(e.kind, ExportKind::Func(x) if x == abs) {
            if e.name == name && !exported {
                exported = true;
            } else {
                out.push(format!("; warning: export \"{}\" of function {} cannot be expressed", inline(&e.name), name));
            }
        }
    }

    let params: Vec<String> = ty.params.iter().enumerate().map(|(k, t)| format!("{}: {}", rn.get(to_u32(k)), type_text(*t))).collect();
    let mut header = format!("{}fn {}({})", if exported { "export " } else { "" }, name, params.join(", "));
    if !ty.results.is_empty() {
        header.push_str(" -> ");
        header.push_str(&results_text(&ty.results));
    }
    header.push_str(" {");
    out.push(header);

    if !rn.reg_line.is_empty() {
        out.push(format!("    reg {}", rn.reg_line.join(", ")));
    }
    if !rn.contiguous {
        out.push("    ; warning: register names not contiguous".into());
    }
    let required = required_nregs(d, f, u64::try_from(rn.nparams.saturating_add(rn.reg_line.len())).unwrap_or(u64::MAX));
    if required != u64::from(f.nregs) {
        out.push(format!("    nregs {}", f.nregs));
    }

    // Labels.
    let mut targets: BTreeSet<u32> = BTreeSet::new();
    for i in &f.code {
        match i.op.shape() {
            Shape::Jmp => {
                targets.insert(i.a);
            }
            Shape::Br => {
                targets.insert(i.b);
            }
            Shape::BrTable => {
                if let Some(t) = f.br_tables.get(to_usize(i.b)) {
                    targets.extend(t.targets.iter().copied());
                    targets.insert(t.default);
                }
            }
            Shape::None
            | Shape::D
            | Shape::DA
            | Shape::DAB
            | Shape::ABC
            | Shape::ConstI32
            | Shape::ConstI64
            | Shape::ConstF32
            | Shape::ConstF64
            | Shape::Select
            | Shape::Load
            | Shape::Store
            | Shape::GlobalGet
            | Shape::GlobalSet
            | Shape::Call
            | Shape::CallIndirect
            | Shape::Ret => {}
        }
    }
    let labels: Vec<u32> = targets.into_iter().collect();
    let label = |t: u32| match labels.binary_search(&t) {
        Ok(k) => format!("L{k}"),
        Err(_) => format!("L{t}"),
    };

    for (idx, inst) in f.code.iter().enumerate() {
        if let Ok(k) = labels.binary_search(&to_u32(idx)) {
            out.push(format!("L{k}:"));
        }
        out.push(format!("    {}", inst_text(d, f, inst, &rn, fnames, gnames, &label)));
    }
    out.push("}".into());
    out
}

fn inst_text(
    d: &ModuleData,
    f: &efevm::Function,
    i: &Inst,
    rn: &RegNames,
    fnames: &[String],
    gnames: &[String],
    label: &dyn Fn(u32) -> String,
) -> String {
    let m = i.op.name();
    let r = |x: u32| rn.get(x);
    let g = |x: u32| gnames.get(to_usize(x)).cloned().unwrap_or_else(|| format!("g{x}"));
    match i.op.shape() {
        Shape::None => m.to_string(),
        Shape::D => format!("{m} {}", r(i.a)),
        Shape::DA => format!("{m} {}, {}", r(i.a), r(i.b)),
        Shape::DAB | Shape::ABC => format!("{m} {}, {}, {}", r(i.a), r(i.b), r(i.c)),
        Shape::ConstI32 => format!("{m} {}, {}", r(i.a), i.b.cast_signed()),
        Shape::ConstI64 => format!("{m} {}, {}", r(i.a), i.const_i64_value().cast_signed()),
        Shape::ConstF32 => format!("{m} {}, {}", r(i.a), f32_text(i.b)),
        Shape::ConstF64 => format!("{m} {}, {}", r(i.a), f64_text(i.const_i64_value())),
        Shape::Select => {
            let (ra, rb) = i.select_regs();
            format!("{m} {}, {}, {}, {}", r(i.a), r(i.b), r(ra), r(rb))
        }
        Shape::Load | Shape::Store => format!("{m} {}, {}, {}", r(i.a), r(i.b), i.c),
        Shape::GlobalGet => format!("{m} {}, {}", r(i.a), g(i.b)),
        Shape::GlobalSet => format!("{m} {}, {}", g(i.a), r(i.b)),
        Shape::Jmp => format!("{m} {}", label(i.a)),
        Shape::Br => format!("{m} {}, {}", r(i.a), label(i.b)),
        Shape::BrTable => match f.br_tables.get(to_usize(i.b)) {
            Some(t) => {
                format!("{m} {}, [{}], {}", r(i.a), t.targets.iter().map(|x| label(*x)).collect::<Vec<_>>().join(", "), label(t.default))
            }
            None => format!("{m} {}, [], L0", r(i.a)),
        },
        Shape::Call => format!("{m} {}, {}", func_name(fnames, i.a), r(i.b)),
        Shape::CallIndirect => {
            format!("{m} {}, {}, {}", full_sig_text(d.types.get(to_usize(i.a))), r(i.b), r(i.c))
        }
        Shape::Ret => format!("{m} {}", r(i.a)),
    }
}
