//! The current process and child processes (native only, except [`id`]'s error).

#[cfg(not(target_family = "wasm"))]
use std::ffi::OsStr;

use crate::Result;

pub fn id() -> Result<u32> {
    #[cfg(not(target_family = "wasm"))]
    return Ok(std::process::id());
    #[cfg(target_family = "wasm")]
    Err(crate::Error::unsupported("process.id"))
}

/// A child process builder for trusted tooling. Never expose this to guest scripts.
#[cfg(not(target_family = "wasm"))]
pub fn command(program: &OsStr) -> std::process::Command {
    std::process::Command::new(program)
}

#[cfg(not(target_family = "wasm"))]
pub fn exit(code: i32) -> ! {
    std::process::exit(code)
}
