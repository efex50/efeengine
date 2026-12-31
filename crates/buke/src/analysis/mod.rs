//! Compiler-owned semantic analysis index for editor tooling and the language server (design §10).
//!
//! [`analyze_module`] runs the real parser, class lowerer, mod declaration validator and checker
//! (with opt-in tracing for effects and branch narrowing) and exports one immutable
//! [`SemanticIndex`] containing declaration IDs and spans, lexical scopes, expression types,
//! references, class ancestry, resolved members, signatures, captures, suspension effects and
//! document symbols. Normal compilation never constructs this index.

mod build;
mod build_doc;
mod build_syntax;
mod build_walk;
mod query;

#[cfg(test)]
mod tests;

use crate::ast::{AbiTy, CompiledSide, ExprId};
use crate::check::{AwaitKind, Builtin, ClosureId, ConstValue, Method, Type, TypeTestTarget};
use crate::class;
use crate::diag::{Diagnostic, Span};
use crate::metadata::{ClassId, ClassKind};
use crate::mod_decls;
use crate::parser;
use efevm::ApiIndex;
use std::collections::{HashMap, HashSet};

pub use query::{
    MemberSpec, api_type_name, format_abi_ty, format_host_logical_sig, format_provide_sig, format_type, format_type_in,
    format_type_test_in, member_specs, vec_components,
};

/// Virtual URI assigned to definitions originating from embedded `prelude.buke`.
pub const PRELUDE_URI: &str = "buke://prelude.buke";
/// Source text of the embedded prelude (`map`, `filter`, `sorted`).
pub const PRELUDE_SOURCE: &str = crate::prelude::PRELUDE_SRC;

/// Dense identifier for a [`Decl`] in [`SemanticIndex::decls`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeclId(pub u32);

impl DeclId {
    pub fn idx(self) -> usize {
        crate::num::usize_of(self.0)
    }
}

/// Dense identifier for a [`Scope`] in [`SemanticIndex::scopes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScopeId(pub u32);

impl ScopeId {
    pub fn idx(self) -> usize {
        crate::num::usize_of(self.0)
    }
}

/// Kind of a declared symbol in [`SemanticIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Func,
    LocalFunc,
    Lambda,
    Var,
    Const,
    Param,
    SelfParam,
    Class,
    ScriptClass,
    Component,
    Event,
    Provide,
    Field,
    RecordField,
    Method,
    Import,
    PreludeFunc,
}

/// One parameter of a callable signature.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSig {
    pub name: String,
    pub ty: Type,
    pub ty_text: String,
    pub default: Option<String>,
    pub span: Span,
}

/// Logical callable signature for functions, methods, constructors, closures, `@provide` and prelude.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "independent callable signature flags")]
pub struct CallableSig {
    pub params: Vec<ParamSig>,
    pub ret: Type,
    pub ret_text: String,
    pub ret_declared: bool,
    pub is_ctor: bool,
    pub is_method: bool,
    pub is_provide: bool,
}

impl CallableSig {
    /// Formats each parameter as `name[: type]` (without default values).
    pub fn param_labels_no_default(&self) -> Vec<String> {
        self.params.iter().map(|p| if p.ty_text.is_empty() { p.name.clone() } else { format!("{}: {}", p.name, p.ty_text) }).collect()
    }

    /// Formats each parameter as `name[: type][ = default]`.
    pub fn param_labels(&self) -> Vec<String> {
        self.params
            .iter()
            .map(|p| {
                let mut out = if p.ty_text.is_empty() { p.name.clone() } else { format!("{}: {}", p.name, p.ty_text) };
                if let Some(d) = &p.default {
                    out.push_str(" = ");
                    out.push_str(d);
                }
                out
            })
            .collect()
    }
}

/// Logical cross-module ABI signature of a `@provide` function declared in this file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvideSig {
    pub name: String,
    pub params: Vec<(String, AbiTy)>,
    pub ret: Option<AbiTy>,
    pub doc: String,
}

/// Resolved target of an `import` or `from ... import` binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportTarget {
    Namespace(String),
    EngineFn { namespace: String, name: String },
    StructType(String),
}

/// Capture state for a local variable or parameter in its declaring activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalCaptureState {
    pub in_cell: bool,
    pub captured_by_closure: bool,
    pub is_loop_var: bool,
}

/// Immediate parent method overridden by a derived class method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverrideInfo {
    pub base_class: ClassId,
    pub base_class_name: String,
    pub base_decl: DeclId,
    pub base_span: Span,
    pub slot: u32,
}

/// Suspension and spawning effect summary for a callable or initializer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent direct and transitive effect flags")]
pub struct EffectInfo {
    pub direct_suspend: bool,
    pub direct_spawn: bool,
    pub may_suspend: bool,
    pub may_spawn: bool,
    pub suspend_chain: Option<String>,
    pub spawn_chain: Option<String>,
}

/// One symbol declaration exported by [`SemanticIndex`].
#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    pub id: DeclId,
    pub ast_id: Option<ExprId>,
    pub name: String,
    pub kind: DeclKind,
    /// Span of the declared identifier.
    pub span: Span,
    /// Span covering the full declaration/body (used for document symbols).
    pub full_span: Span,
    /// Enclosing lexical scope (`None` for module-level or prelude declarations).
    pub scope: Option<ScopeId>,
    pub class: Option<ClassId>,
    pub func_owner: Option<DeclId>,
    pub ty: Type,
    pub written_ty: Option<String>,
    /// Known callable signature when this binding is a callable or initialized from one.
    pub signature: Option<CallableSig>,
    pub provide_sig: Option<ProvideSig>,
    /// System side decorator (`@server_system`, `@client_system`, `@hybrid_system`), if present.
    pub side: Option<CompiledSide>,
    pub const_value: Option<ConstValue>,
    pub doc: String,
    pub import_path: Option<String>,
    pub import_target: Option<ImportTarget>,
    pub declaring_class: Option<ClassId>,
    pub declaring_class_name: Option<String>,
    pub overrides: Option<OverrideInfo>,
    pub capture_state: Option<LocalCaptureState>,
    pub effect: Option<EffectInfo>,
    pub is_prelude: bool,
    pub is_mutable: bool,
    pub is_synthetic: bool,
}

/// Branch-local type narrowing (`if x is T` / `else`) recorded by the checker.
#[derive(Clone, Debug, PartialEq)]
pub struct Narrowing {
    pub decl: DeclId,
    pub ty: Type,
    pub span: Span,
}

/// One lexical scope span with its direct declarations and active narrowings.
#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub span: Span,
    pub end_line: u32,
    pub owner: Option<DeclId>,
    pub class: Option<ClassId>,
    pub decls: Vec<DeclId>,
    pub narrowings: Vec<Narrowing>,
    pub is_closure: bool,
    pub closure_id: Option<ClosureId>,
}

/// Kind of a flattened class member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberKind {
    Field,
    Method,
    Init,
}

/// One flattened field, method or effective `init` on a resolved class.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberInfo {
    pub name: String,
    pub kind: MemberKind,
    pub slot: u32,
    pub decl: DeclId,
    pub declaring_class: ClassId,
    pub declaring_class_name: String,
    /// Set when the member is inherited from an ancestor class.
    pub inherited_from: Option<String>,
    pub overrides: Option<OverrideInfo>,
    pub ty: Type,
    pub sig: Option<CallableSig>,
    pub effect: Option<EffectInfo>,
    pub doc: String,
    pub span: Span,
}

/// Flattened semantic view of a plain or `@script` class.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassInfo {
    pub id: ClassId,
    pub decl: DeclId,
    pub name: String,
    pub kind: ClassKind,
    pub parent: Option<ClassId>,
    /// Ancestors ordered from immediate parent up to root.
    pub ancestors: Vec<ClassId>,
    pub span: Span,
    pub name_span: Span,
    pub doc: String,
    pub ctor_sig: CallableSig,
    /// Effective `init` declaration when present, else the class declaration itself.
    pub ctor_decl: DeclId,
    pub ctor_effect: Option<EffectInfo>,
    pub fields: Vec<MemberInfo>,
    pub methods: Vec<MemberInfo>,
    pub init: Option<MemberInfo>,
}

/// One outer binding captured by a nested function or `fn` expression.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureEntry {
    pub slot: u32,
    pub origin_decl: Option<DeclId>,
    pub origin_name: String,
    pub origin_span: Span,
    pub ty: Type,
    pub by_cell: bool,
    pub is_self: bool,
}

/// Semantic summary of one nested `func` or `fn` expression.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosureSemantic {
    pub id: ClosureId,
    pub decl: DeclId,
    pub name: String,
    pub is_named: bool,
    pub is_recursive: bool,
    pub sig: CallableSig,
    pub captures: Vec<CaptureEntry>,
    pub effect: Option<EffectInfo>,
}

/// Target of a resolved source reference.
#[derive(Clone, Debug, PartialEq)]
pub enum RefTarget {
    Decl(DeclId),
    Capture { decl: Option<DeclId>, closure: ClosureId, index: u32, by_cell: bool, is_self: bool },
    ClassField { class: ClassId, declaring_class: ClassId, slot: u32, decl: DeclId },
    ClassMethod { class: ClassId, declaring_class: ClassId, slot: u32, decl: DeclId, overrides: Option<OverrideInfo> },
    BoundMethod { class: ClassId, declaring_class: ClassId, slot: u32, decl: DeclId, overrides: Option<OverrideInfo> },
    SuperMethod { caller_class: ClassId, parent_class: ClassId, declaring_class: ClassId, slot: Option<u32>, decl: Option<DeclId> },
    ClassCtor { class: ClassId, decl: DeclId, init_decl: Option<DeclId> },
    Closure(ClosureId, DeclId),
    PreludeFunc { name: String, decl: DeclId, span: Span },
    EngineFn { namespace: String, name: String },
    Namespace(String),
    StructType(String),
    Builtin(Builtin),
    Method(Method),
    DynMethod { builtin: Option<Method> },
    TypeTest(TypeTestTarget),
    Await(AwaitKind),
    Unresolved,
}

/// One resolved expression/identifier reference with its source span and static type.
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub expr_id: ExprId,
    pub span: Span,
    pub name: String,
    pub ty: Type,
    pub target: RefTarget,
}

/// Kind of a compiler-produced document symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocSymbolKind {
    Class,
    ScriptClass,
    Component,
    Event,
    Method,
    Field,
    Func,
    LocalFunc,
    Provide,
    Const,
    Var,
}

/// Hierarchical document outline entry produced directly by analysis.
#[derive(Clone, Debug, PartialEq)]
pub struct DocSymbol {
    pub decl: Option<DeclId>,
    pub name: String,
    pub detail: String,
    pub kind: DocSymbolKind,
    pub span: Span,
    pub full_span: Span,
    pub children: Vec<DocSymbol>,
}

/// Compiler-owned immutable semantic index for a single `.buke` module.
#[derive(Clone, Debug, Default)]
pub struct SemanticIndex {
    pub checked: bool,
    pub uses_tasks: bool,
    pub uses_prelude: bool,
    pub decls: Vec<Decl>,
    pub module_decls: Vec<DeclId>,
    pub prelude_decls: Vec<DeclId>,
    pub scopes: Vec<Scope>,
    pub expr_types: Vec<Type>,
    pub expr_spans: Vec<Span>,
    pub references: Vec<Reference>,
    pub classes: Vec<ClassInfo>,
    pub class_by_name: HashMap<String, ClassId>,
    pub script_by_name: HashMap<String, ClassId>,
    pub closures: Vec<ClosureSemantic>,
    pub provides: HashMap<String, ProvideSig>,
    pub doc_symbols: Vec<DocSymbol>,
    pub top_effect: Option<EffectInfo>,
    /// Names imported from `engine` / `engine.*` (used to suppress missing-engine cascades).
    pub engine_aliases: HashSet<String>,
    /// Byte span and target of every `super` keyword encountered inside a class method.
    pub(crate) super_refs: Vec<(Span, ClassId, Option<ClassId>)>,
    pub(crate) ref_by_expr: HashMap<ExprId, usize>,
    pub(crate) decl_by_ast: HashMap<ExprId, DeclId>,
}

/// Complete result of [`analyze_module`].
pub struct SemanticAnalysis {
    pub index: SemanticIndex,
    pub diagnostics: Vec<Diagnostic>,
    pub local_api: Option<ApiIndex>,
    pub has_parse_error: bool,
}

/// Analyses `src` against `api` (and optional `mod_id`) and returns a [`SemanticIndex`] plus all
/// diagnostics. When syntax or lowering fails, returns a best-effort index built from the parsed
/// syntax tree so document outline and name queries remain available.
pub fn analyze_module(src: &str, api: &ApiIndex, mod_id: Option<&str>) -> SemanticAnalysis {
    let mut parsed = parser::parse(src);
    let engine_aliases = build_syntax::collect_engine_aliases(&parsed.program);
    let has_parse_error = parsed.diagnostics.iter().any(Diagnostic::is_error);
    if has_parse_error {
        let mut index = build_syntax::build_syntax_only(src, &parsed.program, engine_aliases);
        index.checked = false;
        return SemanticAnalysis { index, diagnostics: parsed.diagnostics, local_api: None, has_parse_error: true };
    }
    let pre_lower = parsed.program.clone();
    let mut diagnostics = class::lower(&mut parsed.program, mod_id);
    let mut local_api = None;
    if let Some(id) = mod_id
        && !diagnostics.iter().any(Diagnostic::is_error)
    {
        match mod_decls::augment(api, &parsed.program, id) {
            Ok(ix) => {
                diagnostics.extend(mod_decls::validate_provides(&parsed.program, &ix, id));
                local_api = Some(ix);
            }
            Err(d) => diagnostics.extend(d),
        }
    }
    let mut all = parsed.diagnostics;
    if diagnostics.iter().any(Diagnostic::is_error) {
        all.extend(diagnostics);
        let index = build_syntax::build_syntax_only(src, &pre_lower, engine_aliases);
        return SemanticAnalysis { index, diagnostics: all, local_api: None, has_parse_error: false };
    }
    let active_api = local_api.as_ref().unwrap_or(api);
    let (checked, mut check_diags, trace) = crate::check::check_program_with_trace(parsed.program, active_api, None);
    all.append(&mut check_diags);
    let index = build::build_checked(src, &checked, &trace, active_api, engine_aliases);
    SemanticAnalysis { index, diagnostics: all, local_api, has_parse_error: false }
}

/// Filters out cascading diagnostics caused exclusively by missing `engine.*` namespaces when no
/// engine `.efapi` index is supplied. Real errors (syntax, type mismatches, inheritance cycles,
/// invalid overrides, bad captures, forbidden suspension, `std.*` errors) are preserved.
pub fn filter_missing_engine_diagnostics<S: std::hash::BuildHasher>(
    diagnostics: Vec<Diagnostic>,
    engine_aliases: &HashSet<String, S>,
) -> Vec<Diagnostic> {
    diagnostics.into_iter().filter(|d| !is_missing_engine_diag(&d.message, engine_aliases)).collect()
}

fn is_missing_engine_diag<S: std::hash::BuildHasher>(msg: &str, aliases: &HashSet<String, S>) -> bool {
    if let Some(rest) = msg.strip_prefix("unknown namespace `")
        && let Some(ns) = rest.strip_suffix('`')
    {
        return ns == "engine" || ns.starts_with("engine.");
    }
    if let Some(rest) = msg.strip_prefix("unknown engine function `")
        && let Some(name) = rest.strip_suffix('`')
    {
        return name.starts_with("engine.");
    }
    if let Some(rest) = msg.strip_prefix("unknown name `")
        && let Some(name) = rest.strip_suffix('`')
    {
        return name == "engine" || aliases.contains(name);
    }
    if let Some(rest) = msg.strip_prefix("unknown type `")
        && let Some(name) = rest.strip_suffix('`')
    {
        return aliases.contains(name);
    }
    if let Some(rest) = msg.strip_prefix('`')
        && let Some(name) = rest.strip_suffix("` is not a type")
    {
        return aliases.contains(name);
    }
    if msg.starts_with("`time` is not imported;") && aliases.contains("time") {
        return true;
    }
    false
}
