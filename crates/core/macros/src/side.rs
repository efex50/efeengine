//! `#[server_system]`, `#[client_system]`, `#[hybrid_system]` and `register_systems!`.
//! The expansions name `::efeengine_multiplayer`, which re-exports these macros.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{Expr, Ident, ItemFn, Path, Token};

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Server,
    Client,
    Hybrid,
}

#[derive(Default)]
struct Options {
    stage: Option<Ident>,
    fixed: bool,
    order: Option<Expr>,
    access: Option<Expr>,
}

fn options(attr: TokenStream) -> syn::Result<Options> {
    let mut o = Options::default();
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("fixed") {
            o.fixed = true;
        } else if meta.path.is_ident("stage") {
            o.stage = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("order") {
            o.order = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("access") {
            o.access = Some(meta.value()?.parse()?);
        } else {
            return Err(meta.error("unknown option; expected `fixed`, `stage = ..`, `order = ..` or `access = ..`"));
        }
        Ok(())
    });
    parser.parse2(attr)?;
    Ok(o)
}

pub fn system(side: Side, attr: TokenStream, item: ItemFn) -> syn::Result<TokenStream> {
    let o = options(attr)?;
    let name = &item.sig.ident;
    let name_str = name.to_string();
    let register = format_ident!("efe_register_{}", name);
    let at = name.span();
    let hybrid = side == Side::Hybrid;
    if hybrid {
        if o.access.is_none() {
            return Err(syn::Error::new(at, "a hybrid system needs declared access: `#[hybrid_system(access = ..)]`"));
        }
        if o.stage.is_some() {
            return Err(syn::Error::new(at, "hybrid systems run in FixedUpdate; `stage` cannot be set"));
        }
    }
    if o.fixed && o.stage.is_some() {
        return Err(syn::Error::new(at, "`fixed` and `stage` exclude each other"));
    }

    let cfg = match side {
        Side::Server => quote!(feature = "server"),
        Side::Client => quote!(feature = "client"),
        Side::Hybrid => quote!(any(feature = "client", feature = "server")),
    };
    let side = match side {
        Side::Server => quote!(Server),
        Side::Client => quote!(Client),
        Side::Hybrid => quote!(Hybrid),
    };
    let stage = match o.stage {
        Some(s) => s,
        None if o.fixed || hybrid => Ident::new("FixedUpdate", Span::call_site()),
        None => Ident::new("Update", Span::call_site()),
    };
    let order = o.order.map_or_else(|| quote!(0), |e| quote!(#e));
    let net = quote!(::efeengine_multiplayer);
    let common = quote!(engine, #name_str, #net::side::Side::#side, #net::efeengine_core::engine::schedule::Stage::#stage, #order);
    let add = match o.access {
        Some(access) => quote!(#net::side::add_par_system(#common, #access, #name)),
        None => quote!(#net::side::add_system(#common, #name)),
    };
    let doc = format!("Adds `{name_str}` if this build has its side; call through `register_systems!`.");
    // Spanned on the function's name: rustc drops lints on code it takes to be a foreign
    // macro's, and the `dead_code` one below must be reported.
    let registration = quote_spanned! {at=>
        #[doc = #doc]
        // a tagged system that no `register_systems!` lists is a compile error
        #[deny(dead_code)]
        #[allow(non_snake_case)]
        pub(crate) fn #register(engine: &mut #net::efeengine_core::engine::Engine) {
            #[cfg(#cfg)]
            #add;
            #[cfg(not(#cfg))]
            let _ = engine;
        }
    };
    Ok(quote! {
        #[cfg(#cfg)]
        #item

        #registration
    })
}

pub fn register(input: TokenStream) -> syn::Result<TokenStream> {
    let parser = |input: ParseStream<'_>| {
        let engine: Expr = input.parse()?;
        input.parse::<Token![,]>()?;
        let list;
        syn::bracketed!(list in input);
        let systems = Punctuated::<Path, Token![,]>::parse_terminated(&list)?;
        input.parse::<Option<Token![,]>>()?;
        Ok((engine, systems))
    };
    let (engine, systems) = parser.parse2(input)?;
    let calls = systems.into_iter().map(|mut path| {
        if let Some(last) = path.segments.last_mut() {
            last.ident = format_ident!("efe_register_{}", last.ident);
        }
        quote!(#path(efe_engine);)
    });
    Ok(quote! {{
        let efe_engine: &mut ::efeengine_multiplayer::efeengine_core::engine::Engine = #engine;
        #(#calls)*
    }})
}
