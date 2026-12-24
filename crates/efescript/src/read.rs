//! Bounded file reads: a path from a project file, a module or a command line may name an
//! endless or huge file (`/dev/zero`), which must be an error and not an allocation.

use std::io::{Error, ErrorKind, Read, Result};
use std::path::Path;

/// Sources, `mod.toml` and `.efapi` indices.
pub const MAX_TEXT: u64 = 16 * 1024 * 1024;
/// Modules and packages.
pub const MAX_BINARY: u64 = 256 * 1024 * 1024;

/// The contents of `path`, an error when it holds more than `max` bytes.
pub fn bytes(path: impl AsRef<Path>, max: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    std::fs::File::open(path)?.take(max.saturating_add(1)).read_to_end(&mut out)?;
    if u64::try_from(out.len()).is_ok_and(|n| n <= max) {
        Ok(out)
    } else {
        Err(Error::new(ErrorKind::InvalidData, format!("file is larger than {max} bytes")))
    }
}

/// [`bytes`] of a UTF-8 file of at most [`MAX_TEXT`] bytes.
pub fn text(path: impl AsRef<Path>) -> Result<String> {
    String::from_utf8(bytes(path, MAX_TEXT)?).map_err(|_| Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
}
