//! `#[derive(NativeStruct)]` implementation.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Attribute, Data, DeriveInput, Expr, ExprLit, Fields, Lit, PathArguments, Type};

fn unraw(ident: &syn::Ident) -> String {
    let s = ident.to_string();
    s.strip_prefix("r#").unwrap_or(&s).to_string()
}

fn check_repr_c(attrs: &[Attribute], span: proc_macro2::Span) -> syn::Result<()> {
    let mut found_c = false;
    let mut found_packed = false;
    for attr in attrs {
        if !attr.path().is_ident("repr") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("C") {
                found_c = true;
            } else if meta.path.is_ident("packed") {
                found_packed = true;
                if meta.input.peek(syn::token::Paren) {
                    let content;
                    syn::parenthesized!(content in meta.input);
                    let _: TokenStream = content.parse()?;
                }
            } else if meta.input.peek(syn::token::Paren) {
                let content;
                syn::parenthesized!(content in meta.input);
                let _: TokenStream = content.parse()?;
            }
            Ok(())
        });
    }
    if !found_c {
        return Err(syn::Error::new(span, "NativeStruct requires `#[repr(C)]`"));
    }
    if found_packed {
        return Err(syn::Error::new(span, "NativeStruct does not support `packed` representations"));
    }
    Ok(())
}

fn parse_struct_name_attr(attrs: &[Attribute]) -> syn::Result<Option<String>> {
    let mut name = None;
    for attr in attrs {
        if !attr.path().is_ident("efe_native") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                let value = meta.value()?;
                let lit: syn::LitStr = value.parse()?;
                if name.is_some() {
                    return Err(meta.error("duplicate `name` attribute"));
                }
                name = Some(lit.value());
                Ok(())
            } else {
                Err(meta.error("expected `name = \"...\"`"))
            }
        })?;
    }
    Ok(name)
}

fn is_pad_field(attrs: &[Attribute]) -> syn::Result<bool> {
    let mut pad = false;
    for attr in attrs {
        if !attr.path().is_ident("efe_native") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("pad") {
                pad = true;
                Ok(())
            } else {
                Err(meta.error("expected `pad`"))
            }
        })?;
    }
    Ok(pad)
}

fn prim_expr(ty: &Type) -> Option<TokenStream> {
    let Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    let last = tp.path.segments.last()?;
    if !matches!(last.arguments, PathArguments::None) {
        return None;
    }
    let ident = last.ident.to_string();
    let variant = match ident.as_str() {
        "u8" if tp.path.segments.len() == 1 => "U8",
        "i8" if tp.path.segments.len() == 1 => "I8",
        "u16" if tp.path.segments.len() == 1 => "U16",
        "i16" if tp.path.segments.len() == 1 => "I16",
        "u32" if tp.path.segments.len() == 1 => "U32",
        "i32" if tp.path.segments.len() == 1 => "I32",
        "u64" if tp.path.segments.len() == 1 => "U64",
        "i64" if tp.path.segments.len() == 1 => "I64",
        "f32" if tp.path.segments.len() == 1 => "F32",
        "f64" if tp.path.segments.len() == 1 => "F64",
        "bool" if tp.path.segments.len() == 1 => "Bool",
        "Entity" => "Entity",
        _ => return None,
    };
    let v = format_ident!("{variant}");
    Some(quote!(::efe_native::abi::Prim::#v))
}

fn parse_field_type(ty: &Type) -> syn::Result<(TokenStream, TokenStream)> {
    match ty {
        Type::Array(arr) => {
            let Some(prim) = prim_expr(&arr.elem) else {
                return Err(syn::Error::new(arr.elem.span(), "NativeStruct array element must be a primitive type or Entity"));
            };
            let len_expr = &arr.len;
            match len_expr {
                Expr::Lit(ExprLit { lit: Lit::Int(n), .. }) => {
                    let count: u32 = n.base10_parse().map_err(|_| syn::Error::new(n.span(), "array length must fit in u32"))?;
                    if count == 0 {
                        return Err(syn::Error::new(n.span(), "NativeStruct field array length must be >= 1"));
                    }
                    Ok((prim, quote!(#count)))
                }
                _ => Err(syn::Error::new(len_expr.span(), "NativeStruct array length must be an integer literal")),
            }
        }
        other => {
            let Some(prim) = prim_expr(other) else {
                return Err(syn::Error::new(
                    other.span(),
                    "unsupported NativeStruct field type (allowed: u8, i8, u16, i16, u32, i32, u64, i64, f32, f64, bool, Entity, or fixed array thereof)",
                ));
            };
            Ok((prim, quote!(1u32)))
        }
    }
}

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(input.generics.span(), "NativeStruct does not support generic structs"));
    }
    check_repr_c(&input.attrs, input.ident.span())?;
    let struct_ident = &input.ident;
    let wire_name = parse_struct_name_attr(&input.attrs)?.unwrap_or_else(|| unraw(struct_ident));

    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new(input.ident.span(), "NativeStruct can only be derived on structs"));
    };
    let Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new(input.ident.span(), "NativeStruct requires named fields"));
    };

    let mut field_metas = Vec::new();
    let mut hash_tuples = Vec::new();
    let mut offset_checks = Vec::new();
    let mut prev_ident: Option<syn::Ident> = None;

    for field in &named.named {
        if is_pad_field(&field.attrs)? {
            continue;
        }
        let Some(fident) = field.ident.as_ref() else {
            return Err(syn::Error::new(field.span(), "NativeStruct requires named fields"));
        };
        let fname = unraw(fident);
        let (prim, count) = parse_field_type(&field.ty)?;
        field_metas.push(quote! {
            ::efe_native::FieldMeta {
                name: #fname,
                #[allow(clippy::as_conversions)]
                offset: ::core::mem::offset_of!(#struct_ident, #fident) as u32,
                ty: #prim,
                count: #count,
            }
        });
        hash_tuples.push(quote! {
            (#fname, ::core::mem::offset_of!(#struct_ident, #fident) as u32, #prim.tag(), #count)
        });
        if let Some(prev) = &prev_ident {
            offset_checks.push(quote! {
                assert!(::core::mem::offset_of!(#struct_ident, #fident) > ::core::mem::offset_of!(#struct_ident, #prev));
            });
        }
        prev_ident = Some(fident.clone());
    }

    Ok(quote! {
        #[allow(clippy::as_conversions)]
        const _: () = {
            #(#offset_checks)*
            assert!(::core::mem::size_of::<#struct_ident>() <= ::efe_native::abi::MAX_LAYOUT_BYTES as usize);
            assert!(::core::mem::align_of::<#struct_ident>().is_power_of_two());
            assert!(::core::mem::size_of::<#struct_ident>() % ::core::mem::align_of::<#struct_ident>() == 0);
        };

        #[allow(clippy::as_conversions)]
        // SAFETY: the derive accepts only `#[repr(C)]` structs of fixed-width primitives and
        // computes size, alignment and offsets from the type itself.
        unsafe impl ::efe_native::NativeStruct for #struct_ident {
            const NAME: &'static str = #wire_name;
            const SIZE: u32 = ::core::mem::size_of::<#struct_ident>() as u32;
            const ALIGN: u32 = ::core::mem::align_of::<#struct_ident>() as u32;
            const FIELDS: &'static [::efe_native::FieldMeta] = &[#(#field_metas),*];
            const LAYOUT_HASH: u64 = ::efe_native::abi::types::compute_layout_hash_const(
                #wire_name,
                Self::SIZE,
                Self::ALIGN,
                &[#(#hash_tuples),*],
            );
        }
    })
}
