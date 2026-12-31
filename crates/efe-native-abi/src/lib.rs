//! Stable C ABI v1 contract for efeengine native mods (package D1).
//!
//! This crate is `#![no_std]` (with `alloc`), dependency-free, and `#![forbid(unsafe_code)]`.
//! It defines:
//!
//! - ABI version, byte limits, status codes, and module flags.
//! - Fixed-width `#[repr(C)]` header structs matching `include/efe_native.h` (zero pointers).
//! - Explicit lifecycle export names (`describe`, `create`, `destroy`, `call`) with opaque
//!   generation-tagged `u64` state handles and no callbacks.
//! - Type, layout, and signature descriptors with deterministic FNV-1a 64-bit hashes.
//! - Bounded little-endian binary encoding for descriptors and call input/output frames.
//! - Declarative JSON symbol tables (`*.efnative.json`) supporting both embedded libraries
//!   (inside `.efmod`) and external libraries (plain filename beside `.efmod` with content hash),
//!   produced without loading or running the library.
#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm
    )
)]

extern crate alloc;

pub mod descriptor;
pub mod json;
pub mod types;
pub mod wire;

pub use descriptor::{
    AbiExports, DescriptorError, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, PlatformExport, format_hex_u64,
    is_valid_blake3_hex, validate_embedded_path, validate_external_file, validate_mod_id, validate_semver, validate_target,
};
pub use types::{
    ApiType, FieldDesc, Fnv1a64, FunctionDesc, LayoutDesc, ParamDesc, Prim, compute_layout_hash, compute_signature_hash, fnv1a64, is_ident,
};
pub use wire::{
    CallInput, CallOutput, CallValue, WireError, Writeback, decode_call_input, decode_call_output, decode_descriptor, encode_call_input,
    encode_call_output, encode_descriptor,
};

/// Current native mod ABI version.
pub const ABI_VERSION: u32 = 1;

/// Magic bytes at the start of an encoded binary descriptor (`"EFEN"` in little-endian: `0x4E45_4645`).
pub const DESCRIPTOR_MAGIC: [u8; 4] = *b"EFEN";
/// [`DESCRIPTOR_MAGIC`] interpreted as a little-endian `u32`.
pub const DESCRIPTOR_MAGIC_U32: u32 = u32::from_le_bytes(DESCRIPTOR_MAGIC);

/// Maximum byte size of an encoded binary descriptor (64 KiB).
pub const MAX_DESCRIPTOR_BYTES: u32 = 64 * 1024;
/// Maximum byte size of a declarative JSON descriptor document (256 KiB).
pub const MAX_DESCRIPTOR_JSON_BYTES: usize = 256 * 1024;
/// Maximum number of exported functions in one native module.
pub const MAX_FUNCTIONS: u32 = 256;
/// Maximum number of parameters on one exported function.
pub const MAX_PARAMS: usize = 32;
/// Maximum number of struct layouts in one native module.
pub const MAX_LAYOUTS: usize = 256;
/// Maximum number of fields in one struct layout.
pub const MAX_FIELDS: usize = 64;
/// Maximum byte size of one struct layout (64 KiB, matching `efevm::api::MAX_COMPONENT_BYTES`).
pub const MAX_LAYOUT_BYTES: u32 = 64 * 1024;
/// Maximum byte size of one call input frame (1 MiB).
pub const MAX_CALL_INPUT_BYTES: u32 = 1024 * 1024;
/// Maximum byte size of one call output frame (1 MiB).
pub const MAX_CALL_OUTPUT_BYTES: u32 = 1024 * 1024;
/// Maximum byte length of an identifier (mod, function, parameter, result, struct, or field name).
pub const MAX_NAME_BYTES: usize = 128;
/// Maximum byte length of a function doc string.
pub const MAX_DOC_BYTES: usize = 16 * 1024;
/// Maximum number of platform entries in one declarative symbol table.
pub const MAX_PLATFORMS: usize = 32;
/// Maximum byte length of an embedded path or external filename.
pub const MAX_PATH_BYTES: usize = 240;
/// Maximum byte length of a target triple.
pub const MAX_TARGET_BYTES: usize = 64;
/// Maximum byte length of a SemVer string.
pub const MAX_VERSION_BYTES: usize = 64;

/// C export name that writes the canonical binary descriptor into a caller buffer.
pub const EXPORT_DESCRIBE_V1: &str = "efe_native_describe_v1";
/// C export name that creates one opaque state handle after checking `abi_version`.
pub const EXPORT_CREATE_V1: &str = "efe_native_create_v1";
/// C export name that destroys an opaque state handle and releases all state.
pub const EXPORT_DESTROY_V1: &str = "efe_native_destroy_v1";
/// C export name that invokes a function id on an active opaque state handle.
pub const EXPORT_CALL_V1: &str = "efe_native_call_v1";

/// Module flag: the module allocates per-instance state in `create_v1` and frees it in `destroy_v1`.
pub const MODULE_FLAG_STATEFUL: u32 = 1 << 0;
/// Bitmask of all module flags defined in ABI v1.
pub const MODULE_FLAG_KNOWN_MASK: u32 = MODULE_FLAG_STATEFUL;

/// Status code returned by every ABI v1 C export.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// Call succeeded.
    Ok = 0,
    /// A pointer argument was null or an argument violated a basic precondition.
    InvalidArg = 1,
    /// Caller buffer was too small; the required byte size was written to the out-length pointer.
    ///
    /// From `efe_native_call_v1` this means that the function HAS run and its output is lost:
    /// repeating the call runs it again. A host therefore passes a buffer that always suffices
    /// ([`MAX_CALL_OUTPUT_BYTES`]) and never retries. Only `efe_native_describe_v1` may be repeated.
    BufferTooSmall = 2,
    /// `function_id` is not exported by this module.
    UnknownFunction = 3,
    /// Call input frame was malformed, truncated, oversized, or mismatched the signature/layout.
    BadInput = 4,
    /// A panic (Rust) or exception (C++) was caught before crossing the ABI boundary.
    Panic = 5,
    /// The caller's `abi_version` or the descriptor's `abi_version` does not match [`ABI_VERSION`].
    VersionMismatch = 6,
    /// State handle is `0`, unknown, already destroyed, or poisoned after a prior panic.
    InvalidState = 7,
    /// Exported function raised an explicit trap.
    Trap = 8,
    /// Encoded call output exceeded [`MAX_CALL_OUTPUT_BYTES`].
    OutputTooLarge = 9,
    /// Unexpected internal failure inside the SDK wrapper (for example, a poisoned table lock).
    Internal = 10,
    /// Module initializer failed during `efe_native_create_v1`.
    CreateFailed = 11,
}

impl Status {
    /// Converts a raw `u32` status code to a known [`Status`].
    pub const fn from_u32(code: u32) -> Option<Status> {
        match code {
            0 => Some(Status::Ok),
            1 => Some(Status::InvalidArg),
            2 => Some(Status::BufferTooSmall),
            3 => Some(Status::UnknownFunction),
            4 => Some(Status::BadInput),
            5 => Some(Status::Panic),
            6 => Some(Status::VersionMismatch),
            7 => Some(Status::InvalidState),
            8 => Some(Status::Trap),
            9 => Some(Status::OutputTooLarge),
            10 => Some(Status::Internal),
            11 => Some(Status::CreateFailed),
            _ => None,
        }
    }

    /// Raw `u32` representation for C exports.
    pub const fn code(self) -> u32 {
        match self {
            Status::Ok => 0,
            Status::InvalidArg => 1,
            Status::BufferTooSmall => 2,
            Status::UnknownFunction => 3,
            Status::BadInput => 4,
            Status::Panic => 5,
            Status::VersionMismatch => 6,
            Status::InvalidState => 7,
            Status::Trap => 8,
            Status::OutputTooLarge => 9,
            Status::Internal => 10,
            Status::CreateFailed => 11,
        }
    }

    /// Short English description of this status code.
    pub const fn message(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::InvalidArg => "invalid ABI argument",
            Status::BufferTooSmall => "output buffer too small",
            Status::UnknownFunction => "unknown function id",
            Status::BadInput => "malformed call input",
            Status::Panic => "panic caught at ABI boundary",
            Status::VersionMismatch => "ABI version mismatch",
            Status::InvalidState => "invalid or destroyed state handle",
            Status::Trap => "native function trapped",
            Status::OutputTooLarge => "call output exceeds limit",
            Status::Internal => "internal native SDK error",
            Status::CreateFailed => "module state initialization failed",
        }
    }
}

/// Fixed-width binary descriptor header (48 bytes, 4-byte aligned, little-endian, no pointers).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfeNativeModule {
    /// Must equal [`DESCRIPTOR_MAGIC_U32`].
    pub magic: u32,
    /// Must equal [`ABI_VERSION`].
    pub abi_version: u32,
    /// Total byte length of the descriptor buffer.
    pub descriptor_size: u32,
    /// Number of [`EfeNativeFn`] entries at `functions_offset`.
    pub function_count: u32,
    /// Number of [`EfeNativeLayout`] entries at `layouts_offset`.
    pub layout_count: u32,
    /// Bitmask of `MODULE_FLAG_*`.
    pub flags: u32,
    /// Byte offset of the UTF-8 module id.
    pub id_offset: u32,
    /// Byte length of the UTF-8 module id.
    pub id_len: u32,
    /// Byte offset of the UTF-8 SemVer string.
    pub version_offset: u32,
    /// Byte length of the UTF-8 SemVer string.
    pub version_len: u32,
    /// Byte offset of the [`EfeNativeFn`] array (8-byte aligned).
    pub functions_offset: u32,
    /// Byte offset of the [`EfeNativeLayout`] array (8-byte aligned).
    pub layouts_offset: u32,
}

/// Fixed-width binary descriptor entry for one exported function (48 bytes, 8-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfeNativeFn {
    /// Canonical function id (`0..function_count`).
    pub id: u32,
    /// Byte offset of the UTF-8 function name.
    pub name_offset: u32,
    /// Byte length of the UTF-8 function name.
    pub name_len: u32,
    /// Byte offset of the UTF-8 doc string.
    pub doc_offset: u32,
    /// Byte length of the UTF-8 doc string.
    pub doc_len: u32,
    /// Byte offset of the [`EfeNativeParam`] parameter array (4-byte aligned).
    pub params_offset: u32,
    /// Number of parameters.
    pub param_count: u32,
    /// Byte offset of the [`EfeNativeParam`] result array (4-byte aligned).
    pub results_offset: u32,
    /// Number of results (`0` or `1` in ABI v1).
    pub result_count: u32,
    /// Reserved flags; must be `0` in ABI v1.
    pub flags: u32,
    /// Deterministic FNV-1a 64-bit hash of the canonical signature and referenced struct layouts.
    pub signature_hash: u64,
}

/// Fixed-width binary descriptor entry for one parameter or result (24 bytes, 4-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfeNativeParam {
    /// Byte offset of the UTF-8 parameter/result name.
    pub name_offset: u32,
    /// Byte length of the UTF-8 parameter/result name.
    pub name_len: u32,
    /// Numeric type tag from [`ApiType::tag`].
    pub ty_tag: u32,
    /// Byte offset of the UTF-8 struct name when `ty_tag == 8`, otherwise `0`.
    pub struct_name_offset: u32,
    /// Byte length of the UTF-8 struct name when `ty_tag == 8`, otherwise `0`.
    pub struct_name_len: u32,
    /// Reserved; must be `0` in ABI v1.
    pub reserved: u32,
}

/// Fixed-width binary descriptor entry for one `repr(C)` struct layout (32 bytes, 8-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfeNativeLayout {
    /// Byte offset of the UTF-8 struct name.
    pub name_offset: u32,
    /// Byte length of the UTF-8 struct name.
    pub name_len: u32,
    /// Struct size in bytes (a multiple of `align`).
    pub size: u32,
    /// Struct alignment in bytes (a power of two).
    pub align: u32,
    /// Byte offset of the [`EfeNativeField`] array (4-byte aligned).
    pub fields_offset: u32,
    /// Number of fields.
    pub field_count: u32,
    /// Deterministic FNV-1a 64-bit hash covering name, size, align, and all fields.
    pub layout_hash: u64,
}

/// Fixed-width binary descriptor entry for one struct field (24 bytes, 4-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfeNativeField {
    /// Byte offset of the UTF-8 field name.
    pub name_offset: u32,
    /// Byte length of the UTF-8 field name.
    pub name_len: u32,
    /// Field byte offset inside the struct.
    pub offset: u32,
    /// Numeric primitive tag from [`Prim::tag`].
    pub prim_tag: u32,
    /// Element count (`1` for scalar, `N` for `[T; N]`).
    pub count: u32,
    /// Reserved; must be `0` in ABI v1.
    pub reserved: u32,
}

/// Size of [`EfeNativeModule`] on the wire.
pub const MODULE_HEADER_SIZE: usize = 48;
/// Size of [`EfeNativeFn`] on the wire.
pub const FN_ENTRY_SIZE: usize = 48;
/// Size of [`EfeNativeParam`] on the wire.
pub const PARAM_ENTRY_SIZE: usize = 24;
/// Size of [`EfeNativeLayout`] on the wire.
pub const LAYOUT_ENTRY_SIZE: usize = 32;
/// Size of [`EfeNativeField`] on the wire.
pub const FIELD_ENTRY_SIZE: usize = 24;
/// Size of a call input header (`arg_count: u32, reserved: u32`).
pub const CALL_INPUT_HEADER_SIZE: usize = 8;
/// Size of a call output header (`result_count: u32, writeback_count: u32`).
pub const CALL_OUTPUT_HEADER_SIZE: usize = 8;

const _: () = {
    assert!(core::mem::size_of::<EfeNativeModule>() == MODULE_HEADER_SIZE);
    assert!(core::mem::align_of::<EfeNativeModule>() == 4);
    assert!(core::mem::offset_of!(EfeNativeModule, magic) == 0);
    assert!(core::mem::offset_of!(EfeNativeModule, abi_version) == 4);
    assert!(core::mem::offset_of!(EfeNativeModule, descriptor_size) == 8);
    assert!(core::mem::offset_of!(EfeNativeModule, function_count) == 12);
    assert!(core::mem::offset_of!(EfeNativeModule, layout_count) == 16);
    assert!(core::mem::offset_of!(EfeNativeModule, flags) == 20);
    assert!(core::mem::offset_of!(EfeNativeModule, id_offset) == 24);
    assert!(core::mem::offset_of!(EfeNativeModule, id_len) == 28);
    assert!(core::mem::offset_of!(EfeNativeModule, version_offset) == 32);
    assert!(core::mem::offset_of!(EfeNativeModule, version_len) == 36);
    assert!(core::mem::offset_of!(EfeNativeModule, functions_offset) == 40);
    assert!(core::mem::offset_of!(EfeNativeModule, layouts_offset) == 44);

    assert!(core::mem::size_of::<EfeNativeFn>() == FN_ENTRY_SIZE);
    assert!(core::mem::align_of::<EfeNativeFn>() == 8);
    assert!(core::mem::offset_of!(EfeNativeFn, id) == 0);
    assert!(core::mem::offset_of!(EfeNativeFn, name_offset) == 4);
    assert!(core::mem::offset_of!(EfeNativeFn, name_len) == 8);
    assert!(core::mem::offset_of!(EfeNativeFn, doc_offset) == 12);
    assert!(core::mem::offset_of!(EfeNativeFn, doc_len) == 16);
    assert!(core::mem::offset_of!(EfeNativeFn, params_offset) == 20);
    assert!(core::mem::offset_of!(EfeNativeFn, param_count) == 24);
    assert!(core::mem::offset_of!(EfeNativeFn, results_offset) == 28);
    assert!(core::mem::offset_of!(EfeNativeFn, result_count) == 32);
    assert!(core::mem::offset_of!(EfeNativeFn, flags) == 36);
    assert!(core::mem::offset_of!(EfeNativeFn, signature_hash) == 40);

    assert!(core::mem::size_of::<EfeNativeParam>() == PARAM_ENTRY_SIZE);
    assert!(core::mem::align_of::<EfeNativeParam>() == 4);
    assert!(core::mem::offset_of!(EfeNativeParam, name_offset) == 0);
    assert!(core::mem::offset_of!(EfeNativeParam, name_len) == 4);
    assert!(core::mem::offset_of!(EfeNativeParam, ty_tag) == 8);
    assert!(core::mem::offset_of!(EfeNativeParam, struct_name_offset) == 12);
    assert!(core::mem::offset_of!(EfeNativeParam, struct_name_len) == 16);
    assert!(core::mem::offset_of!(EfeNativeParam, reserved) == 20);

    assert!(core::mem::size_of::<EfeNativeLayout>() == LAYOUT_ENTRY_SIZE);
    assert!(core::mem::align_of::<EfeNativeLayout>() == 8);
    assert!(core::mem::offset_of!(EfeNativeLayout, name_offset) == 0);
    assert!(core::mem::offset_of!(EfeNativeLayout, name_len) == 4);
    assert!(core::mem::offset_of!(EfeNativeLayout, size) == 8);
    assert!(core::mem::offset_of!(EfeNativeLayout, align) == 12);
    assert!(core::mem::offset_of!(EfeNativeLayout, fields_offset) == 16);
    assert!(core::mem::offset_of!(EfeNativeLayout, field_count) == 20);
    assert!(core::mem::offset_of!(EfeNativeLayout, layout_hash) == 24);

    assert!(core::mem::size_of::<EfeNativeField>() == FIELD_ENTRY_SIZE);
    assert!(core::mem::align_of::<EfeNativeField>() == 4);
    assert!(core::mem::offset_of!(EfeNativeField, name_offset) == 0);
    assert!(core::mem::offset_of!(EfeNativeField, name_len) == 4);
    assert!(core::mem::offset_of!(EfeNativeField, offset) == 8);
    assert!(core::mem::offset_of!(EfeNativeField, prim_tag) == 12);
    assert!(core::mem::offset_of!(EfeNativeField, count) == 16);
    assert!(core::mem::offset_of!(EfeNativeField, reserved) == 20);
};
