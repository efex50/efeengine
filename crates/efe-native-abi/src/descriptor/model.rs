//! Data types for declarative ABI v1 native descriptors (`*.efnative.json`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::types::{FunctionDesc, LayoutDesc};
use crate::{EXPORT_CALL_V1, EXPORT_CREATE_V1, EXPORT_DESCRIBE_V1, EXPORT_DESTROY_V1};

/// Error produced when parsing, validating, comparing, or merging a declarative symbol table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DescriptorError {
    /// Descriptor `abi` field does not match [`ABI_VERSION`].
    VersionMismatch { found: u32, expected: u32 },
    /// Malformed JSON syntax.
    Syntax(String),
    /// Schema, hash, path, or invariant violation.
    Invalid(String),
}

impl fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DescriptorError::VersionMismatch { found, expected } => {
                write!(f, "ABI version mismatch: found {found}, expected {expected}")
            }
            DescriptorError::Syntax(m) | DescriptorError::Invalid(m) => f.write_str(m),
        }
    }
}

impl core::error::Error for DescriptorError {}

pub(super) fn invalid<T>(msg: impl Into<String>) -> Result<T, DescriptorError> {
    Err(DescriptorError::Invalid(msg.into()))
}

/// Versioned content-hash algorithm identifier for library binaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HashAlgorithm {
    /// BLAKE3 (32-byte digest, 64 lowercase hex characters).
    Blake3,
}

impl HashAlgorithm {
    /// Canonical JSON identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            HashAlgorithm::Blake3 => "blake3",
        }
    }

    /// Parses a JSON algorithm name.
    pub fn parse(s: &str) -> Result<Self, DescriptorError> {
        match s {
            "blake3" => Ok(HashAlgorithm::Blake3),
            other => invalid(format!("unsupported hash algorithm `{other}` (expected `blake3`)")),
        }
    }

    /// Expected lowercase hex digest length.
    pub const fn hex_len(self) -> usize {
        match self {
            HashAlgorithm::Blake3 => 64,
        }
    }
}

/// Where a platform's native library binary lives relative to the `.efmod` package.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LibraryLocation {
    /// Stored inside the `.efmod` at `native/<target>/<filename>`.
    Embedded { path: String },
    /// Stored as a separate file beside the `.efmod`, referenced only by plain filename.
    External { file: String },
}

/// Names of the four ABI v1 lifecycle exports required on a platform library.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AbiExports {
    pub describe: String,
    pub create: String,
    pub destroy: String,
    pub call: String,
}

impl Default for AbiExports {
    fn default() -> Self {
        AbiExports {
            describe: String::from(EXPORT_DESCRIBE_V1),
            create: String::from(EXPORT_CREATE_V1),
            destroy: String::from(EXPORT_DESTROY_V1),
            call: String::from(EXPORT_CALL_V1),
        }
    }
}

/// One typed function export recorded under a platform entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlatformExport {
    pub id: u32,
    pub name: String,
    pub signature_hash: u64,
}

/// Per-platform library location, content hash, and verified export table.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlatformEntry {
    pub target: String,
    pub library: LibraryLocation,
    pub hash_algorithm: HashAlgorithm,
    /// Lowercase hex digest of the exact library bytes.
    pub hash: String,
    /// Optional exact byte size of the library file (must be `> 0` when present).
    pub size: Option<u64>,
    pub abi_exports: AbiExports,
    pub exports: Vec<PlatformExport>,
}

/// Complete declarative symbol table (`*.efnative.json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDescriptor {
    pub abi: u32,
    pub id: String,
    pub version: String,
    pub flags: u32,
    pub layouts: Vec<LayoutDesc>,
    pub functions: Vec<FunctionDesc>,
    pub platforms: Vec<PlatformEntry>,
}
