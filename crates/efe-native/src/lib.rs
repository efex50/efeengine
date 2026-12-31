//! Rust author SDK for efeengine native mods (ABI v1, package D1).
//!
//! Exports:
//! - [`abi`]: re-export of `efe-native-abi` (constants, limits, status codes, wire encoding,
//!   declarative JSON symbol tables).
//! - [`export`], [`module`], [`NativeStruct`]: procedural macros from `efe-native-macros`.
//! - [`Entity`]: `#[repr(transparent)]` entity handle matching `efe-guest` and `efevm`.
//! - [`NativeStruct`]: trait implemented by `#[derive(NativeStruct)]` and generated bindings.
//! - [`StateTable`]: generation-tagged opaque `u64` handle table with explicit create/destroy,
//!   poison-on-panic handling, and zero callbacks.
//! - [`trap`]: raises an explicit mod trap reported as [`abi::Status::Trap`] on unwinding targets.
//!
//! # Panic strategy
//! On targets compiled with `panic = "unwind"`, the four ABI v1 exports catch panics with
//! [`std::panic::catch_unwind`] and convert them to [`abi::Status::Panic`] (or
//! [`abi::Status::Trap`] for [`trap`]). When compiled with `panic = "abort"` (including the
//! workspace `optimize` profile and default `wasm32-unknown-unknown`), unwinding is disabled and
//! a panic aborts/traps the process or Wasm instance instead. Panic catching is never crash or
//! memory-corruption isolation.
//!
//! # No global constructors
//! `module!` emits no `.init_array` / `DllMain` / linker-section constructors. Descriptor bytes
//! are built lazily on the first `efe_native_describe_v1` call, and state is created only by an
//! explicit `efe_native_create_v1(abi_version, out_state)` call.

pub use efe_native_abi as abi;
pub use efe_native_macros::{NativeStruct, export, module};

mod state;

pub use state::StateTable;

use abi::{FieldDesc, LayoutDesc, Prim};

/// `#[repr(transparent)]` entity handle matching `efe-guest::Entity` and `hecs::Entity::to_bits`.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Entity(pub u64);

impl Entity {
    /// Returns the raw 64-bit representation.
    pub const fn to_bits(self) -> u64 {
        self.0
    }

    /// Reconstructs an entity handle from its raw 64-bit representation.
    pub const fn from_bits(bits: u64) -> Self {
        Entity(bits)
    }
}

/// Metadata for one non-padding field of a [`NativeStruct`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldMeta {
    pub name: &'static str,
    pub offset: u32,
    pub ty: Prim,
    pub count: u32,
}

/// Trait implemented for `#[repr(C)]` structs that cross the native mod ABI v1 boundary.
///
/// # Safety
/// Implementors must be `#[repr(C)]` plain-data types where every bit pattern matching the
/// declared [`FieldMeta`] layout is valid to read via `ptr::read_unaligned`, and `SIZE`, `ALIGN`,
/// `FIELDS`, and `LAYOUT_HASH` must match the actual Rust memory layout. Use
/// `#[derive(NativeStruct)]`, which checks this at compile time.
pub unsafe trait NativeStruct: Copy + 'static {
    /// Name of the struct in the API index and descriptor.
    const NAME: &'static str;
    /// Exact byte size (`size_of::<Self>()`).
    const SIZE: u32;
    /// Exact alignment (`align_of::<Self>()`).
    const ALIGN: u32;
    /// Non-padding fields in ascending offset order.
    const FIELDS: &'static [FieldMeta];
    /// Deterministic FNV-1a 64-bit hash produced by `abi::types::compute_layout_hash_const`.
    const LAYOUT_HASH: u64;

    /// Builds an owned [`LayoutDesc`] matching this type's compile-time metadata.
    fn layout_desc() -> LayoutDesc {
        LayoutDesc {
            name: String::from(Self::NAME),
            size: Self::SIZE,
            align: Self::ALIGN,
            fields: Self::FIELDS
                .iter()
                .map(|f| FieldDesc { name: String::from(f.name), offset: f.offset, ty: f.ty, count: f.count })
                .collect(),
            layout_hash: Self::LAYOUT_HASH,
        }
    }
}

/// Internal payload carried by [`trap`] so `catch_unwind` distinguishes traps from unexpected panics.
#[allow(dead_code)] // Reserved for panic-hook/diagnostic reporting.
pub(crate) struct TrapSignal(pub String);

/// Raises an explicit native mod trap.
///
/// On unwinding builds, the ABI wrapper catches this and returns [`Status::Trap`] without
/// unwinding past the C boundary (and marks stateful instances poisoned). On aborting builds,
/// this panics/traps.
pub fn trap(message: impl Into<String>) -> ! {
    std::panic::panic_any(TrapSignal(message.into()));
}

/// Internal helpers invoked by code generated from `efe-native-macros`. Not part of the stable author API.
#[doc(hidden)]
pub mod __private {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr;
    use std::slice;

    use crate::abi::{CallValue, LayoutDesc, Prim, Status, decode_call_input, encode_call_output};
    use crate::{Entity, NativeStruct, TrapSignal};

    pub fn classify_panic(err: Box<dyn std::any::Any + Send>) -> Status {
        if err.is::<TrapSignal>() { Status::Trap } else { Status::Panic }
    }

    pub fn push_layout<T: NativeStruct>(out: &mut Vec<LayoutDesc>) {
        if !out.iter().any(|l| l.name == T::NAME) {
            out.push(T::layout_desc());
        }
    }

    pub fn expect_i32(args: &[CallValue], idx: usize) -> Result<i32, Status> {
        match args.get(idx) {
            Some(CallValue::I32(v)) => Ok(*v),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_i64(args: &[CallValue], idx: usize) -> Result<i64, Status> {
        match args.get(idx) {
            Some(CallValue::I64(v)) => Ok(*v),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_f32(args: &[CallValue], idx: usize) -> Result<f32, Status> {
        match args.get(idx) {
            Some(CallValue::F32(v)) => Ok(*v),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_f64(args: &[CallValue], idx: usize) -> Result<f64, Status> {
        match args.get(idx) {
            Some(CallValue::F64(v)) => Ok(*v),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_bool(args: &[CallValue], idx: usize) -> Result<bool, Status> {
        match args.get(idx) {
            Some(CallValue::Bool(v)) => Ok(*v),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_entity(args: &[CallValue], idx: usize) -> Result<Entity, Status> {
        match args.get(idx) {
            Some(CallValue::Entity(v)) => Ok(Entity::from_bits(*v)),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_str(args: &[CallValue], idx: usize) -> Result<&str, Status> {
        match args.get(idx) {
            Some(CallValue::Str(s)) => Ok(s.as_str()),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_bytes(args: &[CallValue], idx: usize) -> Result<&[u8], Status> {
        match args.get(idx) {
            Some(CallValue::Bytes(b)) => Ok(b.as_slice()),
            _ => Err(Status::BadInput),
        }
    }

    pub fn expect_struct<T: NativeStruct>(args: &[CallValue], idx: usize) -> Result<T, Status> {
        let Some(CallValue::Struct { layout_hash, bytes }) = args.get(idx) else {
            return Err(Status::BadInput);
        };
        if *layout_hash != T::LAYOUT_HASH || bytes.len() != T::SIZE as usize || T::SIZE as usize != core::mem::size_of::<T>() {
            return Err(Status::BadInput);
        }
        // Validate every `bool` field byte before reinterpreting wire bytes as `T`.
        for field in T::FIELDS {
            if field.ty == Prim::Bool {
                let start = field.offset as usize;
                let end = start.checked_add(field.count as usize).ok_or(Status::BadInput)?;
                let slice = bytes.get(start..end).ok_or(Status::BadInput)?;
                if slice.iter().any(|&b| b > 1) {
                    return Err(Status::BadInput);
                }
            }
        }
        // SAFETY: `bytes.len() == size_of::<T>()`, every `bool` field byte is `0` or `1`, and
        // `T: NativeStruct` is plain-data `Copy`. `read_unaligned` avoids any alignment precondition.
        Ok(unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<T>()) })
    }

    pub fn encode_struct<T: NativeStruct>(val: &T) -> Vec<u8> {
        let size = core::mem::size_of::<T>();
        let mut buf = vec![0u8; size];
        let src = ptr::from_ref(val).cast::<u8>();
        // Copy only declared non-padding fields so padding stays deterministic zeroes (no uninit reads).
        for field in T::FIELDS {
            let offset = field.offset as usize;
            let len = (field.ty.size() as usize).saturating_mul(field.count as usize);
            if let Some(dst) = buf.get_mut(offset..offset.saturating_add(len)) {
                // SAFETY: `T: NativeStruct` guarantees each field lies inside `size_of::<T>()` and is
                // initialized plain data; `dst` has length `len` and does not overlap `src`.
                unsafe { ptr::copy_nonoverlapping(src.add(offset), dst.as_mut_ptr(), len) };
            }
        }
        buf
    }

    /// # Safety
    /// `written` must be valid for writes when non-null; when `out` is non-null it must hold `capacity` writable bytes.
    pub unsafe fn abi_describe(bytes_fn: fn() -> Result<&'static [u8], Status>, out: *mut u8, capacity: u32, written: *mut u32) -> u32 {
        if written.is_null() {
            return Status::InvalidArg.code();
        }
        let res = catch_unwind(AssertUnwindSafe(|| {
            let bytes = match bytes_fn() {
                Ok(b) => b,
                Err(status) => {
                    // SAFETY: `written` was checked non-null above.
                    unsafe { *written = 0 };
                    return status;
                }
            };
            let Ok(need) = u32::try_from(bytes.len()) else {
                // SAFETY: `written` was checked non-null above.
                unsafe { *written = 0 };
                return Status::Internal;
            };
            // SAFETY: `written` was checked non-null above.
            unsafe { *written = need };
            if out.is_null() || capacity < need {
                return Status::BufferTooSmall;
            }
            // SAFETY: `out` is non-null and caller guarantees `capacity >= need` writable bytes.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
            Status::Ok
        }));
        match res {
            Ok(s) => s.code(),
            Err(p) => {
                // SAFETY: `written` was checked non-null above.
                unsafe { *written = 0 };
                classify_panic(p).code()
            }
        }
    }

    /// # Safety
    /// `out_state` must be valid for writes when non-null.
    pub unsafe fn abi_create(abi_version: u32, out_state: *mut u64, create_fn: impl FnOnce() -> Result<u64, Status>) -> u32 {
        if out_state.is_null() {
            return Status::InvalidArg.code();
        }
        // SAFETY: `out_state` was checked non-null above.
        unsafe { *out_state = 0 };
        if abi_version != crate::abi::ABI_VERSION {
            return Status::VersionMismatch.code();
        }
        let res = catch_unwind(AssertUnwindSafe(create_fn));
        match res {
            Ok(Ok(handle)) => {
                // SAFETY: `out_state` was checked non-null above.
                unsafe { *out_state = handle };
                Status::Ok.code()
            }
            Ok(Err(status)) => status.code(),
            Err(p) => classify_panic(p).code(),
        }
    }

    pub fn abi_destroy(destroy_fn: impl FnOnce() -> Result<(), Status>) -> u32 {
        let res = catch_unwind(AssertUnwindSafe(destroy_fn));
        match res {
            Ok(Ok(())) => Status::Ok.code(),
            Ok(Err(status)) => status.code(),
            Err(p) => classify_panic(p).code(),
        }
    }

    /// # Safety
    /// When `input_len > 0`, `input` must be readable for `input_len` bytes.
    /// `output_len` must be writable when non-null; when `output` is non-null it must be writable for `output_capacity` bytes.
    pub unsafe fn abi_call(
        input: *const u8,
        input_len: u32,
        output: *mut u8,
        output_capacity: u32,
        output_len: *mut u32,
        dispatch: impl FnOnce(&[u8]) -> Result<crate::abi::CallOutput, Status>,
    ) -> u32 {
        if output_len.is_null() {
            return Status::InvalidArg.code();
        }
        // SAFETY: `output_len` was checked non-null above.
        unsafe { *output_len = 0 };
        if input_len > crate::abi::MAX_CALL_INPUT_BYTES {
            return Status::BadInput.code();
        }
        if input_len > 0 && input.is_null() {
            return Status::InvalidArg.code();
        }
        let res = catch_unwind(AssertUnwindSafe(|| {
            let input_bytes = if input_len == 0 {
                &[][..]
            } else {
                // SAFETY: `input` is non-null and caller guarantees `input_len` readable bytes.
                unsafe { slice::from_raw_parts(input, input_len as usize) }
            };
            let call_out = match dispatch(input_bytes) {
                Ok(out) => out,
                Err(status) => return status,
            };
            let encoded = match encode_call_output(&call_out) {
                Ok(bytes) => bytes,
                Err(crate::abi::WireError::TooLarge(_)) => return Status::OutputTooLarge,
                Err(_) => return Status::Internal,
            };
            let Ok(need) = u32::try_from(encoded.len()) else {
                return Status::OutputTooLarge;
            };
            // SAFETY: `output_len` was checked non-null above.
            unsafe { *output_len = need };
            if output.is_null() || output_capacity < need {
                return Status::BufferTooSmall;
            }
            // SAFETY: `output` is non-null and caller guarantees `output_capacity >= need` writable bytes.
            unsafe { ptr::copy_nonoverlapping(encoded.as_ptr(), output, encoded.len()) };
            Status::Ok
        }));
        match res {
            Ok(s) => s.code(),
            Err(p) => {
                // SAFETY: `output_len` was checked non-null above.
                unsafe { *output_len = 0 };
                classify_panic(p).code()
            }
        }
    }

    pub fn decode_input_checked(bytes: &[u8]) -> Result<Vec<CallValue>, Status> {
        decode_call_input(bytes).map(|i| i.args).map_err(|_| Status::BadInput)
    }
}
