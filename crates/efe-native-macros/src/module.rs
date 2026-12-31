//! `efe_native::module!(...)` implementation.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Ident, LitStr, Token, Type, bracketed};

struct ModuleSpec {
    id: LitStr,
    version: LitStr,
    state: Option<Type>,
    init: Option<Ident>,
    exports: Vec<Ident>,
}

impl Parse for ModuleSpec {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let id: LitStr = input.parse()?;
        input.parse::<Token![,]>()?;
        let version: LitStr = input.parse()?;
        let mut state = None;
        let mut init = None;
        let mut exports: Option<Vec<Ident>> = None;

        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match key.to_string().as_str() {
                "state" => {
                    if state.is_some() {
                        return Err(syn::Error::new(key.span(), "duplicate `state`"));
                    }
                    state = Some(input.parse::<Type>()?);
                }
                "init" => {
                    if init.is_some() {
                        return Err(syn::Error::new(key.span(), "duplicate `init`"));
                    }
                    init = Some(input.parse::<Ident>()?);
                }
                "exports" => {
                    if exports.is_some() {
                        return Err(syn::Error::new(key.span(), "duplicate `exports`"));
                    }
                    let inner;
                    bracketed!(inner in input);
                    let list: Punctuated<Ident, Token![,]> = inner.parse_terminated(Ident::parse, Token![,])?;
                    exports = Some(list.into_iter().collect());
                }
                other => return Err(syn::Error::new(key.span(), format!("unknown module option `{other}`"))),
            }
        }

        let mut seen_exports = std::collections::BTreeSet::new();
        for exp in exports.as_deref().unwrap_or(&[]) {
            let s = exp.to_string();
            if !seen_exports.insert(s.clone()) {
                return Err(syn::Error::new(exp.span(), format!("duplicate export `{s}` in module!")));
            }
        }

        if state.is_some() != init.is_some() {
            return Err(syn::Error::new(id.span(), "`state` and `init` must be specified together"));
        }

        Ok(ModuleSpec { id, version, state, init, exports: exports.unwrap_or_default() })
    }
}

pub fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let spec: ModuleSpec = syn::parse2(input)?;
    let id_lit = &spec.id;
    let ver_lit = &spec.version;
    let stateful = spec.state.is_some();
    let flags_expr = if stateful { quote!(::efe_native::abi::MODULE_FLAG_STATEFUL) } else { quote!(0u32) };

    let mut layout_stmts = Vec::new();
    let mut fn_stmts = Vec::new();
    let mut match_arms = Vec::new();

    for (idx, exp) in spec.exports.iter().enumerate() {
        let raw_name = exp.to_string();
        let unraw_name = raw_name.strip_prefix("r#").unwrap_or(&raw_name);
        let mod_ident = format_ident!("__efe_native_export_{unraw_name}");
        let id_u32 = u32::try_from(idx).map_err(|_| syn::Error::new(exp.span(), "too many exports"))?;
        layout_stmts.push(quote!(#mod_ident::collect_layouts(&mut __layouts);));
        fn_stmts.push(quote!(__functions.push(#mod_ident::desc(#id_u32));));
        if stateful {
            match_arms.push(quote!(#id_u32 => #mod_ident::invoke_stateful(__state, __args),));
        } else {
            match_arms.push(quote!(#id_u32 => #mod_ident::invoke_stateless(__args),));
        }
    }

    let (state_ty, init_call, dispatch_body) = match (&spec.state, &spec.init) {
        (Some(st), Some(init_fn)) => (
            quote!(#st),
            quote!(|| #init_fn()),
            quote! {
                __efe_native_state().call_mut(__state_handle, __input_bytes, |__state, __args| match __function_id {
                    #(#match_arms)*
                    _ => ::core::result::Result::Err(::efe_native::abi::Status::UnknownFunction),
                })
            },
        ),
        _ => (
            quote!(()),
            quote!(|| ()),
            quote! {
                __efe_native_state().call_mut(__state_handle, __input_bytes, |_state, __args| match __function_id {
                    #(#match_arms)*
                    _ => ::core::result::Result::Err(::efe_native::abi::Status::UnknownFunction),
                })
            },
        ),
    };

    Ok(quote! {
        /// Builds and finalizes the declarative ABI v1 descriptor for this native mod.
        pub fn efe_native_descriptor() -> ::core::result::Result<::efe_native::abi::NativeDescriptor, ::efe_native::abi::DescriptorError> {
            let mut __layouts = ::std::vec::Vec::new();
            #(#layout_stmts)*
            let mut __functions = ::std::vec::Vec::new();
            #(#fn_stmts)*
            let mut __desc = ::efe_native::abi::NativeDescriptor {
                abi: ::efe_native::abi::ABI_VERSION,
                id: ::std::string::String::from(#id_lit),
                version: ::std::string::String::from(#ver_lit),
                flags: #flags_expr,
                layouts: __layouts,
                functions: __functions,
                platforms: ::std::vec::Vec::new(),
            };
            __desc.finalize()?;
            ::core::result::Result::Ok(__desc)
        }

        #[doc(hidden)]
        fn __efe_native_state() -> &'static ::efe_native::StateTable<#state_ty> {
            static STATE: ::std::sync::OnceLock<::efe_native::StateTable<#state_ty>> = ::std::sync::OnceLock::new();
            STATE.get_or_init(::efe_native::StateTable::new)
        }

        #[doc(hidden)]
        fn __efe_native_desc_bytes() -> ::core::result::Result<&'static [u8], ::efe_native::abi::Status> {
            static BYTES: ::std::sync::OnceLock<::core::result::Result<::std::vec::Vec<u8>, ::efe_native::abi::Status>> =
                ::std::sync::OnceLock::new();
            let entry = BYTES.get_or_init(|| {
                let desc = efe_native_descriptor().map_err(|_| ::efe_native::abi::Status::Internal)?;
                ::efe_native::abi::encode_descriptor(&desc).map_err(|_| ::efe_native::abi::Status::Internal)
            });
            match entry {
                ::core::result::Result::Ok(buf) => ::core::result::Result::Ok(buf.as_slice()),
                ::core::result::Result::Err(status) => ::core::result::Result::Err(*status),
            }
        }

        /// ABI v1 export: writes the canonical binary descriptor into `out`.
        ///
        /// # Safety
        /// `written` must be valid for writes when non-null. When `out` is non-null, it must be
        /// valid for writes of at least `capacity` bytes.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn efe_native_describe_v1(out: *mut u8, capacity: u32, written: *mut u32) -> u32 {
            // SAFETY: pointer preconditions are checked inside `abi_describe`.
            unsafe { ::efe_native::__private::abi_describe(__efe_native_desc_bytes, out, capacity, written) }
        }

        /// ABI v1 export: checks `abi_version` and creates one opaque non-zero state handle.
        ///
        /// # Safety
        /// `out_state` must be valid for writes when non-null.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn efe_native_create_v1(abi_version: u32, out_state: *mut u64) -> u32 {
            // SAFETY: pointer preconditions are checked inside `abi_create`.
            unsafe { ::efe_native::__private::abi_create(abi_version, out_state, || __efe_native_state().create(abi_version, #init_call)) }
        }

        /// ABI v1 export: destroys an opaque state handle and releases all associated state.
        #[unsafe(no_mangle)]
        pub extern "C" fn efe_native_destroy_v1(state: u64) -> u32 {
            ::efe_native::__private::abi_destroy(|| __efe_native_state().destroy(state))
        }

        /// ABI v1 export: calls `function_id` with caller-owned input/output wire buffers.
        ///
        /// # Safety
        /// When `input_len > 0`, `input` must be valid for reads of `input_len` bytes.
        /// `output_len` must be valid for writes when non-null. When `output_capacity > 0` and
        /// `output` is non-null, `output` must be valid for writes of `output_capacity` bytes.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn efe_native_call_v1(
            __state_handle: u64,
            __function_id: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_capacity: u32,
            output_len: *mut u32,
        ) -> u32 {
            // SAFETY: pointer preconditions and buffer bounds are checked inside `abi_call`.
            unsafe {
                ::efe_native::__private::abi_call(input, input_len, output, output_capacity, output_len, |__input_bytes| {
                    #dispatch_body
                })
            }
        }
    })
}
