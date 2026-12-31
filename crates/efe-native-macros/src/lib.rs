//! Procedural macros for the `efe-native` SDK (package D1).
//!
//! - `#[derive(NativeStruct)]`: computes layout metadata, FNV-1a layout hash, and compile-time
//!   size/alignment/offset assertions for a `#[repr(C)]` struct.
//! - `#[export]`: validates a pure or state-taking function signature and emits a safe wire
//!   dispatch shim with writeback support and panic containment.
//! - `module!`: emits the four ABI v1 C exports (`efe_native_describe_v1`,
//!   `efe_native_create_v1`, `efe_native_destroy_v1`, `efe_native_call_v1`) and a Rust helper
//!   `efe_native_descriptor()` with zero global constructors and no callbacks.

use proc_macro::TokenStream;

mod export;
mod module;
mod native_struct;

/// Derives `::efe_native::NativeStruct` for a `#[repr(C)]` struct of primitive fields.
#[proc_macro_derive(NativeStruct, attributes(efe_native))]
pub fn derive_native_struct(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    native_struct::expand(input).unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Exports a function as part of a native mod's ABI v1 symbol table.
///
/// Forms:
/// - `#[efe_native::export(doc = "Return the dot product.")]` (stateless)
/// - `#[efe_native::export(state, doc = "Read the state.")]` (first param `&State`)
/// - `#[efe_native::export(state_mut, doc = "Mutate the state.")]` (first param `&mut State`)
///
/// When `doc = "..."` is omitted, `///` doc comments on the function are used instead.
#[proc_macro_attribute]
pub fn export(attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = syn::parse_macro_input!(item as syn::ItemFn);
    export::expand(attr.into(), item).unwrap_or_else(syn::Error::into_compile_error).into()
}

/// Generates the ABI v1 C exports and `efe_native_descriptor()` helper for a native mod.
///
/// Stateless:
/// ```ignore
/// efe_native::module!("fastmath", "1.0.0", exports = [dot, scale]);
/// ```
///
/// Stateful:
/// ```ignore
/// efe_native::module!("counter", "1.0.0", state = Counter, init = init_counter, exports = [add, get]);
/// ```
#[proc_macro]
pub fn module(input: TokenStream) -> TokenStream {
    module::expand(input.into()).unwrap_or_else(syn::Error::into_compile_error).into()
}
