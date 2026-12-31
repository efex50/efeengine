//! Small, isolated `unsafe` ABI v1 bindings and safe provider instance wrapper.
//!
//! Every pointer and byte count returned by the native library is validated before reading or
//! returning it to the engine. See the crate-level documentation for faults and panics that
//! cannot be caught in-process.

use std::collections::BTreeMap;
use std::ptr;
use std::sync::Arc;

use efe_native_abi::descriptor::validate_schema;
use efe_native_abi::types::{FunctionDesc, LayoutDesc};
use efe_native_abi::{
    ABI_VERSION, EXPORT_CALL_V1, EXPORT_CREATE_V1, EXPORT_DESCRIBE_V1, EXPORT_DESTROY_V1, MAX_CALL_INPUT_BYTES, MAX_CALL_OUTPUT_BYTES,
    MAX_DESCRIPTOR_BYTES, MODULE_HEADER_SIZE, NativeDescriptor, Status, WireError, decode_descriptor,
};
use efeengine_core::mods::{ExternalProvider, ProviderError};

use crate::image::MappedImage;
use crate::platform::OpenedLibrary;

/// C signature of `efe_native_describe_v1`.
pub(crate) type DescribeFn = unsafe extern "C" fn(out: *mut u8, capacity: u32, written: *mut u32) -> u32;
/// C signature of `efe_native_create_v1`.
pub(crate) type CreateFn = unsafe extern "C" fn(abi_version: u32, out_state: *mut u64) -> u32;
/// C signature of `efe_native_destroy_v1`.
pub(crate) type DestroyFn = unsafe extern "C" fn(state: u64) -> u32;
/// C signature of `efe_native_call_v1`.
pub(crate) type CallFn = unsafe extern "C" fn(
    state: u64,
    function_id: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_capacity: u32,
    output_len: *mut u32,
) -> u32;

/// Copyable table of the four ABI v1 entry points resolved from a pinned library image.
///
/// The backing OS library handle is stored permanently in the global image registry so these
/// function pointers stay valid until process exit.
#[derive(Clone, Copy)]
pub(crate) struct AbiFns {
    pub describe: DescribeFn,
    pub create: CreateFn,
    pub destroy: DestroyFn,
    pub call: CallFn,
}

fn c_symbol_bytes(name: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(name.len().saturating_add(1));
    b.extend_from_slice(name.as_bytes());
    b.push(0);
    b
}

/// Resolves the four required ABI v1 C exports from `lib`.
///
/// # Safety
/// `lib` must stay mapped for the lifetime of the returned function pointers (guaranteed by
/// pinning `lib` in `image::global_registry()` immediately after opening). The resolved symbols
/// are verified against the ABI v1 descriptor and version handshake before calling `create`/`call`,
/// though a hostile or miscompiled approved binary could still have mismatched C signatures.
pub(crate) unsafe fn resolve_abi_fns(lib: &OpenedLibrary) -> Result<AbiFns, ProviderError> {
    let describe_sym = c_symbol_bytes(EXPORT_DESCRIBE_V1);
    let create_sym = c_symbol_bytes(EXPORT_CREATE_V1);
    let destroy_sym = c_symbol_bytes(EXPORT_DESTROY_V1);
    let call_sym = c_symbol_bytes(EXPORT_CALL_V1);

    // SAFETY: Caller guarantees `lib` stays pinned forever; ABI v1 specifies exact C signatures
    // for these four exported symbols.
    let describe = unsafe {
        lib.get_symbol::<DescribeFn>(&describe_sym)
            .map_err(|e| ProviderError::PrepareFailed(format!("missing symbol `{EXPORT_DESCRIBE_V1}`: {e}")))?
    };
    // SAFETY: Same lifetime and ABI v1 symbol signature contract as `describe` above.
    let create = unsafe {
        lib.get_symbol::<CreateFn>(&create_sym)
            .map_err(|e| ProviderError::PrepareFailed(format!("missing symbol `{EXPORT_CREATE_V1}`: {e}")))?
    };
    // SAFETY: Same lifetime and ABI v1 symbol signature contract as `describe` above.
    let destroy = unsafe {
        lib.get_symbol::<DestroyFn>(&destroy_sym)
            .map_err(|e| ProviderError::PrepareFailed(format!("missing symbol `{EXPORT_DESTROY_V1}`: {e}")))?
    };
    // SAFETY: Same lifetime and ABI v1 symbol signature contract as `describe` above.
    let call = unsafe {
        lib.get_symbol::<CallFn>(&call_sym).map_err(|e| ProviderError::PrepareFailed(format!("missing symbol `{EXPORT_CALL_V1}`: {e}")))?
    };
    Ok(AbiFns { describe, create, destroy, call })
}

fn call_describe_raw(describe: DescribeFn, out: *mut u8, capacity: u32, written: &mut u32) -> u32 {
    *written = 0;
    // SAFETY: `written` is a valid stack slot; when `out` is non-null the caller passes a buffer
    // with `capacity` writable bytes matching the ABI v1 contract.
    unsafe { describe(out, capacity, ptr::from_mut(written)) }
}

fn call_create_raw(create: CreateFn, abi_version: u32, handle: &mut u64) -> u32 {
    *handle = 0;
    // SAFETY: `handle` is a valid stack slot matching `efe_native_create_v1`'s contract.
    unsafe { create(abi_version, ptr::from_mut(handle)) }
}

fn call_destroy_raw(destroy: DestroyFn, handle: u64) -> u32 {
    // SAFETY: `handle` is a live opaque handle previously returned by `efe_native_create_v1` on
    // this same image and is destroyed at most once.
    unsafe { destroy(handle) }
}

fn call_invoke_raw(call: CallFn, state: u64, function_id: u32, input: &[u8], output: &mut [u8], out_cap: u32, written: &mut u32) -> u32 {
    *written = 0;
    let in_len = u32::try_from(input.len()).unwrap_or(u32::MAX);
    let in_ptr = if in_len == 0 { ptr::null() } else { input.as_ptr() };
    // SAFETY: `in_ptr` is null when `in_len == 0` and otherwise readable for `in_len` bytes;
    // `output` is writable for `out_cap <= output.len()` bytes; `written` is a valid stack slot.
    unsafe { call(state, function_id, in_ptr, in_len, output.as_mut_ptr(), out_cap, ptr::from_mut(written)) }
}

fn status_to_provider_error(context: &str, code: u32, detail: Option<String>) -> ProviderError {
    match Status::from_u32(code) {
        Some(Status::Trap) => ProviderError::Trap(detail.unwrap_or_else(|| format!("{context}: native function trapped"))),
        Some(Status::Panic) => {
            ProviderError::Trap(detail.unwrap_or_else(|| format!("{context}: native panic or exception caught at ABI boundary")))
        }
        Some(Status::VersionMismatch) => {
            ProviderError::DescriptorMismatch(detail.unwrap_or_else(|| format!("{context}: ABI version mismatch")))
        }
        Some(Status::BadInput) => ProviderError::BadInput(detail.unwrap_or_else(|| format!("{context}: malformed call input"))),
        Some(Status::InvalidState) => {
            ProviderError::InvalidState(detail.unwrap_or_else(|| format!("{context}: invalid, destroyed, or poisoned state handle")))
        }
        Some(Status::OutputTooLarge) => ProviderError::BadOutput(detail.unwrap_or_else(|| format!("{context}: output exceeded ABI limit"))),
        Some(Status::BufferTooSmall) => {
            ProviderError::BadOutput(detail.unwrap_or_else(|| format!("{context}: output buffer too small (call was not retried)")))
        }
        Some(s) => ProviderError::Status { code, message: detail.unwrap_or_else(|| format!("{context}: {}", s.message())) },
        None => ProviderError::Status { code, message: detail.unwrap_or_else(|| format!("{context}: unknown ABI status code {code}")) },
    }
}

/// Queries, bounds-checks, decodes, and validates the runtime descriptor from a newly opened image.
pub(crate) fn describe_and_validate(fns: &AbiFns) -> Result<NativeDescriptor, ProviderError> {
    let mut needed = 0u32;
    let probe_rc = call_describe_raw(fns.describe, ptr::null_mut(), 0, &mut needed);
    if probe_rc != Status::BufferTooSmall.code() {
        return Err(match Status::from_u32(probe_rc) {
            Some(Status::Ok) => {
                ProviderError::DescriptorMismatch("efe_native_describe_v1 returned Ok for a zero-capacity probe".to_string())
            }
            Some(Status::VersionMismatch) => {
                ProviderError::DescriptorMismatch(format!("efe_native_describe_v1 reported ABI version mismatch (expected {ABI_VERSION})"))
            }
            Some(Status::Trap | Status::Panic) => status_to_provider_error("efe_native_describe_v1", probe_rc, None),
            _ => ProviderError::DescriptorMismatch(format!(
                "efe_native_describe_v1 size probe returned unexpected status {probe_rc} (expected {})",
                Status::BufferTooSmall.code()
            )),
        });
    }
    let min_bytes = u32::try_from(MODULE_HEADER_SIZE).unwrap_or(48);
    if needed < min_bytes || needed > MAX_DESCRIPTOR_BYTES {
        return Err(ProviderError::DescriptorMismatch(format!(
            "runtime descriptor size {needed} bytes is outside allowed range {min_bytes}..={MAX_DESCRIPTOR_BYTES}"
        )));
    }
    let mut buf = vec![0u8; needed as usize];
    let mut written = 0u32;
    let fill_rc = call_describe_raw(fns.describe, buf.as_mut_ptr(), needed, &mut written);
    if fill_rc != Status::Ok.code() {
        return Err(match Status::from_u32(fill_rc) {
            Some(Status::VersionMismatch) => {
                ProviderError::DescriptorMismatch(format!("efe_native_describe_v1 reported ABI version mismatch (expected {ABI_VERSION})"))
            }
            Some(Status::Trap | Status::Panic) => status_to_provider_error("efe_native_describe_v1", fill_rc, None),
            _ => ProviderError::DescriptorMismatch(format!("efe_native_describe_v1 fill call failed with status {fill_rc}")),
        });
    }
    if written < min_bytes || written > needed || written > MAX_DESCRIPTOR_BYTES {
        return Err(ProviderError::DescriptorMismatch(format!(
            "efe_native_describe_v1 reported invalid written length {written} (buffer capacity {needed}, max {MAX_DESCRIPTOR_BYTES})"
        )));
    }
    if written != needed {
        return Err(ProviderError::DescriptorMismatch(format!(
            "efe_native_describe_v1 size changed between probe ({needed}) and fill ({written})"
        )));
    }
    decode_descriptor(&buf[..written as usize]).map_err(|e| match e {
        WireError::VersionMismatch { found, expected } => {
            ProviderError::DescriptorMismatch(format!("runtime descriptor ABI version mismatch: found {found}, expected {expected}"))
        }
        other => ProviderError::DescriptorMismatch(format!("invalid runtime descriptor: {other}")),
    })
}

/// Checks that `runtime` matches `approved`'s full semantic interface before creating an instance.
///
/// Documentation strings are excluded because they do not affect binary layout or signatures.
pub(crate) fn compare_runtime_descriptor(approved: &NativeDescriptor, runtime: &NativeDescriptor) -> Result<(), ProviderError> {
    validate_schema(runtime).map_err(|e| ProviderError::DescriptorMismatch(format!("invalid runtime descriptor: {e}")))?;
    if runtime.abi != approved.abi {
        return Err(ProviderError::DescriptorMismatch(format!("ABI version mismatch: approved {}, runtime {}", approved.abi, runtime.abi)));
    }
    if runtime.id != approved.id {
        return Err(ProviderError::DescriptorMismatch(format!("mod id mismatch: approved `{}`, runtime `{}`", approved.id, runtime.id)));
    }
    if runtime.version != approved.version {
        return Err(ProviderError::DescriptorMismatch(format!(
            "mod version mismatch: approved `{}`, runtime `{}`",
            approved.version, runtime.version
        )));
    }
    if runtime.flags != approved.flags {
        return Err(ProviderError::DescriptorMismatch(format!(
            "module flags mismatch: approved {}, runtime {}",
            approved.flags, runtime.flags
        )));
    }
    if runtime.layouts.len() != approved.layouts.len() {
        return Err(ProviderError::DescriptorMismatch(format!(
            "struct layout count mismatch: approved {}, runtime {}",
            approved.layouts.len(),
            runtime.layouts.len()
        )));
    }
    let rt_layouts: BTreeMap<&str, &LayoutDesc> = runtime.layouts.iter().map(|l| (l.name.as_str(), l)).collect();
    for a in &approved.layouts {
        let Some(r) = rt_layouts.get(a.name.as_str()) else {
            return Err(ProviderError::DescriptorMismatch(format!("missing struct layout `{}` in runtime descriptor", a.name)));
        };
        if a.size != r.size || a.align != r.align || a.layout_hash != r.layout_hash || a.fields.len() != r.fields.len() {
            return Err(ProviderError::DescriptorMismatch(format!(
                "struct layout `{}` mismatch: approved (size {}, align {}, hash {:016x}), runtime (size {}, align {}, hash {:016x})",
                a.name, a.size, a.align, a.layout_hash, r.size, r.align, r.layout_hash
            )));
        }
        let mut af: Vec<_> = a.fields.iter().collect();
        af.sort_by_key(|f| (f.offset, f.name.as_str()));
        let mut rf: Vec<_> = r.fields.iter().collect();
        rf.sort_by_key(|f| (f.offset, f.name.as_str()));
        for (x, y) in af.into_iter().zip(rf) {
            if x != y {
                return Err(ProviderError::DescriptorMismatch(format!(
                    "struct `{}` field mismatch: approved ({}: {}[{}] @{}), runtime ({}: {}[{}] @{})",
                    a.name, x.name, x.ty, x.count, x.offset, y.name, y.ty, y.count, y.offset
                )));
            }
        }
    }
    if runtime.functions.len() != approved.functions.len() {
        return Err(ProviderError::DescriptorMismatch(format!(
            "function count mismatch: approved {}, runtime {}",
            approved.functions.len(),
            runtime.functions.len()
        )));
    }
    let rt_funcs: BTreeMap<u32, &FunctionDesc> = runtime.functions.iter().map(|f| (f.id, f)).collect();
    for a in &approved.functions {
        let Some(r) = rt_funcs.get(&a.id) else {
            return Err(ProviderError::DescriptorMismatch(format!("missing function id {} (`{}`) in runtime descriptor", a.id, a.name)));
        };
        if a.name != r.name || a.flags != r.flags || a.signature_hash != r.signature_hash || a.params != r.params || a.results != r.results
        {
            return Err(ProviderError::DescriptorMismatch(format!(
                "function `{}` (id {}) signature mismatch: approved hash {:016x}, runtime `{}` hash {:016x}",
                a.name, a.id, a.signature_hash, r.name, r.signature_hash
            )));
        }
    }
    Ok(())
}

/// Creates one live opaque instance handle through `efe_native_create_v1`.
pub(crate) fn create_instance(fns: &AbiFns) -> Result<u64, ProviderError> {
    let mut handle = 0u64;
    let rc = call_create_raw(fns.create, ABI_VERSION, &mut handle);
    if rc != Status::Ok.code() {
        return Err(match Status::from_u32(rc) {
            Some(Status::VersionMismatch) => {
                ProviderError::DescriptorMismatch(format!("efe_native_create_v1 rejected ABI version {ABI_VERSION}"))
            }
            Some(Status::Trap | Status::Panic) => status_to_provider_error("efe_native_create_v1", rc, None),
            _ => ProviderError::PrepareFailed(format!(
                "efe_native_create_v1 failed with status {rc} ({})",
                Status::from_u32(rc).map_or("unknown", Status::message)
            )),
        });
    }
    if handle == 0 {
        return Err(ProviderError::PrepareFailed("efe_native_create_v1 returned Ok with zero state handle".to_string()));
    }
    Ok(handle)
}

/// Live instance backed by a pinned native library image.
///
/// Dropping this value performs logical unload: `efe_native_destroy_v1` frees the instance's
/// state, while the library image stays mapped until process exit.
pub(crate) struct NativeProvider {
    image: Arc<MappedImage>,
    state: u64,
}

impl NativeProvider {
    pub(crate) fn new(image: Arc<MappedImage>, state: u64) -> Self {
        Self { image, state }
    }
}

impl ExternalProvider for NativeProvider {
    fn descriptor(&self) -> &NativeDescriptor {
        &self.image.descriptor
    }

    fn call(&mut self, function: u32, input: &[u8], output: &mut [u8]) -> Result<usize, ProviderError> {
        if self.state == 0 {
            return Err(ProviderError::InvalidState("native provider instance is already destroyed".to_string()));
        }
        if input.len() > MAX_CALL_INPUT_BYTES as usize {
            return Err(ProviderError::BadInput(format!("native call input is {} bytes (max {MAX_CALL_INPUT_BYTES})", input.len())));
        }
        let max_out = MAX_CALL_OUTPUT_BYTES as usize;
        let out_cap = u32::try_from(output.len().min(max_out)).unwrap_or(MAX_CALL_OUTPUT_BYTES);
        if out_cap == 0 {
            return Err(ProviderError::BadInput("native call output buffer must be non-empty".to_string()));
        }
        let mut written = 0u32;
        let rc = call_invoke_raw(self.image.fns.call, self.state, function, input, output, out_cap, &mut written);
        if rc != Status::Ok.code() {
            let detail = (rc == Status::BufferTooSmall.code())
                .then(|| format!("native call output ({written} bytes) exceeded buffer capacity ({out_cap} bytes); call was not retried"));
            return Err(status_to_provider_error("efe_native_call_v1", rc, detail));
        }
        if written > out_cap || written > MAX_CALL_OUTPUT_BYTES {
            return Err(ProviderError::BadOutput(format!(
                "native library reported output length {written} exceeding buffer capacity {out_cap} (max {MAX_CALL_OUTPUT_BYTES})"
            )));
        }
        Ok(written as usize)
    }
}

impl Drop for NativeProvider {
    fn drop(&mut self) {
        let handle = std::mem::replace(&mut self.state, 0);
        if handle != 0 {
            let _ = call_destroy_raw(self.image.fns.destroy, handle);
        }
    }
}
