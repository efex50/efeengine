//! The `buke.*` host functions (namespace `buke`, version 1): the runtime half of the Buke
//! language. Every value is an `Any`, an `i64` holding a NaN-box (`buke::abi`); objects live in the
//! calling module's [`crate::BukeHeap`], reached through [`BukeHost`].
//!
//! The lowered signatures are `buke::abi::HOST_FUNCS`. Failures are `Trap::Host("buke: ...")`;
//! guest input never panics the host. Functions that allocate may answer `HostOk::Yield` when the
//! heap is over its soft threshold: [`crate::drive_gc`] then collects and resumes the same fiber.

mod bytes;
mod collection;
mod object;
mod scalar;
mod task;
mod text;
mod value;

use efevm::{HostRegistry, RegistryError};

use crate::host::BukeHost;

/// Namespace name of the Buke runtime host functions.
pub const NS: &str = "buke";
/// Namespace version of the Buke runtime host functions.
pub const NS_VERSION: u32 = 1;
/// Default namespace owner for standalone hosts (the engine registers with `"engine"`).
pub const DEFAULT_OWNER: &str = "buke";

const NS_DOC: &str = "Runtime of the Buke language. Every value is an `Any`: an `i64` holding a NaN-box (floats are their own bits; null, bool, small int, symbol and function reference are tagged; strings, bytes, lists, dicts, entities and big ints are generational handles into the calling module's own heap). A stale or forged handle, a wrong type, an out of range index, integer overflow, division by zero or a heap quota trap with a `buke: ...` message, never a crash. The namespace needs no permission: it touches only the caller's own heap, which has quotas. Allocating functions may suspend the call so the heap can be collected; the program does not notice.";

/// Registers the `buke` namespace (version 1) with [`DEFAULT_OWNER`].
pub fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    register_with_owner(r, DEFAULT_OWNER)
}

/// Registers the `buke` namespace (version 1) with an explicit `owner` string.
pub fn register_with_owner<H: BukeHost + 'static>(r: &mut HostRegistry<H>, owner: &str) -> Result<(), RegistryError> {
    r.define_namespace(NS, NS_VERSION, owner, NS_DOC)?;
    scalar::register_scalars(r)?;
    text::register(r)?;
    collection::register_operators(r)?;
    collection::register_containers(r)?;
    collection::register_lists(r)?;
    collection::register_dicts(r)?;
    scalar::register_misc(r)?;
    value::register(r)?;
    object::register(r)?;
    bytes::register(r)?;
    task::register(r)
}
