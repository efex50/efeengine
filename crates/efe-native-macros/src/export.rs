//! `#[efe_native::export(...)]` implementation.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Attribute, Expr, ExprLit, FnArg, ItemFn, Lit, Pat, PathArguments, ReturnType, Type};

enum StateMode {
    None,
    Shared,
    Mut,
}

struct ExportArgs {
    doc: Option<String>,
    state: StateMode,
}

fn parse_args(attr: TokenStream) -> syn::Result<ExportArgs> {
    let mut doc = None;
    let mut state = StateMode::None;
    if attr.is_empty() {
        return Ok(ExportArgs { doc, state });
    }
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("doc") {
            let value = meta.value()?;
            let lit: syn::LitStr = value.parse()?;
            if doc.is_some() {
                return Err(meta.error("duplicate `doc` option"));
            }
            doc = Some(lit.value());
            Ok(())
        } else if meta.path.is_ident("state") {
            if !matches!(state, StateMode::None) {
                return Err(meta.error("specify at most one of `state` or `state_mut`"));
            }
            state = StateMode::Shared;
            Ok(())
        } else if meta.path.is_ident("state_mut") {
            if !matches!(state, StateMode::None) {
                return Err(meta.error("specify at most one of `state` or `state_mut`"));
            }
            state = StateMode::Mut;
            Ok(())
        } else {
            Err(meta.error("expected `doc = \"...\"`, `state`, or `state_mut`"))
        }
    });
    syn::parse::Parser::parse2(parser, attr)?;
    Ok(ExportArgs { doc, state })
}

fn collect_doc_comments(attrs: &[Attribute]) -> String {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let syn::Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) = &nv.value
        {
            let text = s.value();
            let trimmed = text.strip_prefix(' ').unwrap_or(&text);
            lines.push(trimmed.to_string());
        }
    }
    lines.join("\n")
}

#[derive(Clone)]
enum ParamKind {
    I32,
    I64,
    F32,
    F64,
    Bool,
    Entity,
    Str,
    Bytes { mutable: bool },
    Struct { ty: Box<Type>, mutable: bool },
}

enum RetKind {
    Unit,
    I32,
    I64,
    F32,
    F64,
    Bool,
    Entity,
}

fn is_entity_type(ty: &Type) -> bool {
    let Type::Path(tp) = ty else {
        return false;
    };
    if tp.qself.is_some() {
        return false;
    }
    tp.path.segments.last().is_some_and(|s| s.ident == "Entity" && matches!(s.arguments, PathArguments::None))
}

fn is_prim_ident(ty: &Type, name: &str) -> bool {
    let Type::Path(tp) = ty else {
        return false;
    };
    tp.qself.is_some().eq(&false) && tp.path.is_ident(name)
}

fn is_byte_slice(ty: &Type) -> bool {
    matches!(ty, Type::Slice(s) if is_prim_ident(&s.elem, "u8"))
}

fn classify_param(ty: &Type) -> syn::Result<ParamKind> {
    if is_prim_ident(ty, "i32") {
        return Ok(ParamKind::I32);
    }
    if is_prim_ident(ty, "i64") {
        return Ok(ParamKind::I64);
    }
    if is_prim_ident(ty, "f32") {
        return Ok(ParamKind::F32);
    }
    if is_prim_ident(ty, "f64") {
        return Ok(ParamKind::F64);
    }
    if is_prim_ident(ty, "bool") {
        return Ok(ParamKind::Bool);
    }
    if is_entity_type(ty) {
        return Ok(ParamKind::Entity);
    }
    if let Type::Reference(r) = ty {
        let mutable = r.mutability.is_some();
        if is_prim_ident(&r.elem, "str") {
            if mutable {
                return Err(syn::Error::new(ty.span(), "`&mut str` is not supported; `str` parameters are input-only (`&str`)"));
            }
            return Ok(ParamKind::Str);
        }
        if is_byte_slice(&r.elem) {
            return Ok(ParamKind::Bytes { mutable });
        }
        if matches!(&*r.elem, Type::Path(_)) {
            return Ok(ParamKind::Struct { ty: r.elem.clone(), mutable });
        }
    }
    Err(syn::Error::new(
        ty.span(),
        "unsupported exported parameter type (allowed: i32, i64, f32, f64, bool, Entity, &str, &[u8], &mut [u8], &Struct, &mut Struct)",
    ))
}

fn classify_return(ret: &ReturnType) -> syn::Result<RetKind> {
    match ret {
        ReturnType::Default => Ok(RetKind::Unit),
        ReturnType::Type(_, ty) => {
            if let Type::Tuple(t) = &**ty
                && t.elems.is_empty()
            {
                return Ok(RetKind::Unit);
            }
            if is_prim_ident(ty, "i32") {
                return Ok(RetKind::I32);
            }
            if is_prim_ident(ty, "i64") {
                return Ok(RetKind::I64);
            }
            if is_prim_ident(ty, "f32") {
                return Ok(RetKind::F32);
            }
            if is_prim_ident(ty, "f64") {
                return Ok(RetKind::F64);
            }
            if is_prim_ident(ty, "bool") {
                return Ok(RetKind::Bool);
            }
            if is_entity_type(ty) {
                return Ok(RetKind::Entity);
            }
            Err(syn::Error::new(
                ty.span(),
                "exported function return type must be `()` or a single scalar (i32, i64, f32, f64, bool, Entity)",
            ))
        }
    }
}

fn unraw(ident: &syn::Ident) -> String {
    let s = ident.to_string();
    s.strip_prefix("r#").unwrap_or(&s).to_string()
}

pub fn expand(attr: TokenStream, item: ItemFn) -> syn::Result<TokenStream> {
    let args = parse_args(attr)?;
    if matches!(item.sig.safety, syn::Safety::Unsafe(_)) {
        return Err(syn::Error::new(item.sig.safety.span(), "exported functions cannot be `unsafe`"));
    }
    if item.sig.asyncness.is_some() {
        return Err(syn::Error::new(item.sig.asyncness.span(), "exported functions cannot be `async`"));
    }
    if item.sig.constness.is_some() {
        return Err(syn::Error::new(item.sig.constness.span(), "exported functions cannot be `const`"));
    }
    if !item.sig.generics.params.is_empty() {
        return Err(syn::Error::new(item.sig.generics.span(), "exported functions cannot be generic"));
    }
    if item.sig.variadic.is_some() {
        return Err(syn::Error::new(item.sig.variadic.span(), "exported functions cannot be variadic"));
    }

    let doc = args.doc.unwrap_or_else(|| collect_doc_comments(&item.attrs));
    if doc.trim().is_empty() {
        return Err(syn::Error::new(item.sig.ident.span(), "exported function requires a non-blank `doc = \"...\"` or `///` doc comment"));
    }

    let ret_kind = classify_return(&item.sig.output)?;
    let fn_ident = &item.sig.ident;
    let fn_name = unraw(fn_ident);
    let mod_ident = format_ident!("__efe_native_export_{fn_name}");

    let mut inputs = item.sig.inputs.iter();
    let state_ty: Option<Box<Type>> = match args.state {
        StateMode::None => None,
        StateMode::Shared | StateMode::Mut => {
            let Some(first) = inputs.next() else {
                return Err(syn::Error::new(item.sig.ident.span(), "stateful export must take state reference as its first parameter"));
            };
            let FnArg::Typed(pat_ty) = first else {
                return Err(syn::Error::new(first.span(), "stateful export cannot use `self` receiver"));
            };
            let Type::Reference(r) = &*pat_ty.ty else {
                return Err(syn::Error::new(pat_ty.ty.span(), "first parameter of stateful export must be `&State` or `&mut State`"));
            };
            if matches!(args.state, StateMode::Mut) && r.mutability.is_none() {
                return Err(syn::Error::new(pat_ty.ty.span(), "`state_mut` export requires `&mut State` first parameter"));
            }
            if matches!(args.state, StateMode::Shared) && r.mutability.is_some() {
                return Err(syn::Error::new(pat_ty.ty.span(), "`state` export requires `&State` (use `state_mut` for `&mut State`)"));
            }
            Some(r.elem.clone())
        }
    };

    let mut param_names: Vec<String> = Vec::new();
    let mut param_descs = Vec::new();
    let mut layout_collects = Vec::new();
    let mut decode_stmts = Vec::new();
    let mut call_args = Vec::new();
    let mut writeback_stmts = Vec::new();

    for (idx, arg) in inputs.enumerate() {
        let FnArg::Typed(pat_ty) = arg else {
            return Err(syn::Error::new(arg.span(), "exported functions cannot have `self` parameter"));
        };
        let Pat::Ident(pat_ident) = &*pat_ty.pat else {
            return Err(syn::Error::new(pat_ty.pat.span(), "exported parameter must be a plain identifier"));
        };
        let pname = unraw(&pat_ident.ident);
        if !matches!(ret_kind, RetKind::Unit) && pname == "result" {
            return Err(syn::Error::new(pat_ident.ident.span(), "parameter cannot be named `result` when the function returns a value"));
        }
        if param_names.contains(&pname) {
            return Err(syn::Error::new(pat_ident.ident.span(), format!("duplicate parameter name `{pname}`")));
        }
        param_names.push(pname.clone());

        let kind = classify_param(&pat_ty.ty)?;
        let local = format_ident!("__arg_{idx}");
        let idx_lit = u32::try_from(idx).map_err(|_| syn::Error::new(arg.span(), "too many parameters"))?;
        let idx_usize = idx;

        match kind {
            ParamKind::I32 => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::I32)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_i32(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::I64 => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::I64)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_i64(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::F32 => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::F32)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_f32(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::F64 => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::F64)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_f64(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::Bool => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Bool)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_bool(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::Entity => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Entity)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_entity(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::Str => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Str)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_str(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::Bytes { mutable: false } => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Bytes)));
                decode_stmts.push(quote!(let #local = ::efe_native::__private::expect_bytes(__args, #idx_usize)?;));
                call_args.push(quote!(#local));
            }
            ParamKind::Bytes { mutable: true } => {
                param_descs.push(quote!(::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Bytes)));
                decode_stmts.push(quote!(let mut #local = ::efe_native::__private::expect_bytes(__args, #idx_usize)?.to_vec();));
                call_args.push(quote!(&mut #local));
                writeback_stmts.push(quote! {
                    __writebacks.push(::efe_native::abi::Writeback::Bytes {
                        param_index: #idx_lit,
                        bytes: #local,
                    });
                });
            }
            ParamKind::Struct { ty, mutable: false } => {
                param_descs.push(quote!(
                    ::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Struct(<#ty as ::efe_native::NativeStruct>::NAME.into()))
                ));
                layout_collects.push(quote!(::efe_native::__private::push_layout::<#ty>(__layouts);));
                decode_stmts.push(quote!(let #local: #ty = ::efe_native::__private::expect_struct::<#ty>(__args, #idx_usize)?;));
                call_args.push(quote!(&#local));
            }
            ParamKind::Struct { ty, mutable: true } => {
                param_descs.push(quote!(
                    ::efe_native::abi::ParamDesc::new(#pname, ::efe_native::abi::ApiType::Struct(<#ty as ::efe_native::NativeStruct>::NAME.into()))
                ));
                layout_collects.push(quote!(::efe_native::__private::push_layout::<#ty>(__layouts);));
                decode_stmts.push(quote!(let mut #local: #ty = ::efe_native::__private::expect_struct::<#ty>(__args, #idx_usize)?;));
                call_args.push(quote!(&mut #local));
                writeback_stmts.push(quote! {
                    __writebacks.push(::efe_native::abi::Writeback::Struct {
                        param_index: #idx_lit,
                        layout_hash: <#ty as ::efe_native::NativeStruct>::LAYOUT_HASH,
                        bytes: ::efe_native::__private::encode_struct::<#ty>(&#local),
                    });
                });
            }
        }
    }

    let expected_arity = param_names.len();
    let (result_descs, wrap_result) = match ret_kind {
        RetKind::Unit => (quote!(::std::vec::Vec::new()), quote!(None)),
        RetKind::I32 => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::I32)]),
            quote!(Some(::efe_native::abi::CallValue::I32(__ret))),
        ),
        RetKind::I64 => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::I64)]),
            quote!(Some(::efe_native::abi::CallValue::I64(__ret))),
        ),
        RetKind::F32 => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::F32)]),
            quote!(Some(::efe_native::abi::CallValue::F32(__ret))),
        ),
        RetKind::F64 => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::F64)]),
            quote!(Some(::efe_native::abi::CallValue::F64(__ret))),
        ),
        RetKind::Bool => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::Bool)]),
            quote!(Some(::efe_native::abi::CallValue::Bool(__ret))),
        ),
        RetKind::Entity => (
            quote!(::std::vec![::efe_native::abi::ParamDesc::new("result", ::efe_native::abi::ApiType::Entity)]),
            quote!(Some(::efe_native::abi::CallValue::Entity(__ret.to_bits()))),
        ),
    };

    let invoke_fn = match (&args.state, &state_ty) {
        (StateMode::None, None) => quote! {
            pub const STATEFUL: bool = false;
            pub fn invoke_stateless(
                __args: &[::efe_native::abi::CallValue],
            ) -> ::core::result::Result<::efe_native::abi::CallOutput, ::efe_native::abi::Status> {
                if __args.len() != #expected_arity {
                    return ::core::result::Result::Err(::efe_native::abi::Status::BadInput);
                }
                #(#decode_stmts)*
                let __ret = super::#fn_ident(#(#call_args),*);
                let mut __writebacks = ::std::vec::Vec::new();
                #(#writeback_stmts)*
                ::core::result::Result::Ok(::efe_native::abi::CallOutput {
                    result: #wrap_result,
                    writebacks: __writebacks,
                })
            }
        },
        (StateMode::Shared, Some(st)) => quote! {
            pub const STATEFUL: bool = true;
            pub fn invoke_stateful(
                __state: &mut #st,
                __args: &[::efe_native::abi::CallValue],
            ) -> ::core::result::Result<::efe_native::abi::CallOutput, ::efe_native::abi::Status> {
                if __args.len() != #expected_arity {
                    return ::core::result::Result::Err(::efe_native::abi::Status::BadInput);
                }
                #(#decode_stmts)*
                let __state_ref: &#st = &*__state;
                let __ret = super::#fn_ident(__state_ref #(, #call_args)*);
                let mut __writebacks = ::std::vec::Vec::new();
                #(#writeback_stmts)*
                ::core::result::Result::Ok(::efe_native::abi::CallOutput {
                    result: #wrap_result,
                    writebacks: __writebacks,
                })
            }
        },
        (StateMode::Mut, Some(st)) => quote! {
            pub const STATEFUL: bool = true;
            pub fn invoke_stateful(
                __state: &mut #st,
                __args: &[::efe_native::abi::CallValue],
            ) -> ::core::result::Result<::efe_native::abi::CallOutput, ::efe_native::abi::Status> {
                if __args.len() != #expected_arity {
                    return ::core::result::Result::Err(::efe_native::abi::Status::BadInput);
                }
                #(#decode_stmts)*
                let __ret = super::#fn_ident(__state #(, #call_args)*);
                let mut __writebacks = ::std::vec::Vec::new();
                #(#writeback_stmts)*
                ::core::result::Result::Ok(::efe_native::abi::CallOutput {
                    result: #wrap_result,
                    writebacks: __writebacks,
                })
            }
        },
        _ => unreachable!(),
    };

    Ok(quote! {
        #item

        #[doc(hidden)]
        #[allow(non_snake_case, dead_code, unused_mut)]
        pub mod #mod_ident {
            use super::*;

            pub const NAME: &str = #fn_name;
            pub const DOC: &str = #doc;

            pub fn collect_layouts(__layouts: &mut ::std::vec::Vec<::efe_native::abi::LayoutDesc>) {
                #(#layout_collects)*
            }

            pub fn desc(__id: u32) -> ::efe_native::abi::FunctionDesc {
                ::efe_native::abi::FunctionDesc {
                    id: __id,
                    name: ::std::string::String::from(NAME),
                    doc: ::std::string::String::from(DOC),
                    params: ::std::vec![#(#param_descs),*],
                    results: #result_descs,
                    flags: 0,
                    signature_hash: 0,
                }
            }

            #invoke_fn
        }
    })
}
