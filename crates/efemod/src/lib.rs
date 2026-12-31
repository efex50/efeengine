//! Mod packages (`.efmod`) for efeengine, specified in `crates/efevm/MOD_PACKAGE.md`.
//!
//! A package is a 7z archive in a restricted profile (section 1): one folder per entry,
//! LZMA2 or COPY, a plain header, no encryption. The crate does no I/O and builds for
//! `wasm32-unknown-unknown`; it reads with `sevenz-rust2` (no AES, bzip2 or PPMd) after
//! checking the archive's structure itself. It provides:
//!
//! - [`Package`]: [`Package::read`] checks bytes in the order of section 7 and gives the
//!   manifest, the decoded module, the assets and the optional `module.roots` bytes and the ignored entries; [`Package::write`]
//!   writes the canonical archive; [`Package::index`] is the mod's own API index.
//! - [`inspect_mod`]: pure, bounded inspection producing [`ModInspection`] (requests, provides,
//!   systems, components, per-platform native libraries/exports, content hash, and warnings).
//! - [`Manifest`] (`manifest.json`, section 3) with [`Permissions`], [`SystemDecl`] and
//!   [`check_module`], the manifest-against-module rules.
//! - [`Role`], [`Side`], [`SystemKind`], [`SystemDecl`] and [`validate_systems`] (shared
//!   system-side types and format 2 validation).
//! - [`Version`] and [`VersionReq`] (SemVer and ranges, section 5).
//! - [`resolve()`]: dependency resolution and load order over [`Candidate`]s.
//! - [`container`] (the 7z profile, sections 1, 2), [`ReadLimits`] (section 6) and
//!   [`PackageError`].
//!
//! # Features
//!
//! - `write` (off by default): the canonical writer, [`Package::write`] and
//!   `container::write`, with the LZMA2 encoder. The packer enables it
//!   (`efemod = { path = "../efemod", features = ["write"] }`); the engine does not, so its
//!   build has the decoder only.
// Strict lints for code that reads untrusted bytes (roadmap E9.1). Tests are exempt.
#![cfg_attr(
    not(test),
    deny(
        // A reachable panic, overflow or lossy cast is a bug in this crate.
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm,
        // The part of `clippy::pedantic` worth keeping. Hidden copies and allocations:
        clippy::cloned_instead_of_copied,
        clippy::implicit_clone,
        clippy::inefficient_to_string,
        clippy::large_stack_arrays,
        clippy::large_types_passed_by_value,
        clippy::needless_pass_by_value,
        // Control flow that reads as something else than it does:
        clippy::manual_let_else,
        clippy::map_unwrap_or,
        clippy::semicolon_if_nothing_returned,
        clippy::used_underscore_binding,
        clippy::maybe_infinite_iter,
        clippy::unnested_or_patterns,
        // Iteration and closures:
        clippy::explicit_iter_loop,
        clippy::flat_map_option,
        clippy::redundant_closure_for_method_calls,
        // Left out: `must_use_candidate`, `missing_errors_doc`, `doc_markdown`, `too_many_lines`
        // (style, not safety) and the `cast_*` group (`as_conversions` already forbids `as`).
    )
)]
#![forbid(unsafe_code)]

pub mod components;
pub mod container;
pub mod error;
pub mod inspection;
pub mod limits;
pub mod manifest;
pub mod native;
pub mod package;
pub mod resolve;
pub mod systems;
pub mod version;

pub use components::api_fragment;
pub use error::PackageError;
pub use inspection::{
    ImportRequest, InspectionWarning, ModInspection, NATIVE_WARNING, NativeExportSummary, NativeInspection, NativePlatformInspection,
    ProvideSummary, WarningKind, inspect_mod, inspect_package,
};
pub use limits::ReadLimits;
pub use manifest::{MAX_META_BYTES, MAX_META_DEPTH, Manifest, Permissions, ShaderPermission, ShaderPermissions};
pub use native::{
    ALLOWED_NATIVE_EXTENSIONS, ExternalLibraryError, MAX_NATIVE_DESCRIPTOR_BYTES, MAX_NATIVE_LIB_BYTES, NATIVE_DESCRIPTOR_ENTRY,
    NATIVE_ENTRY_PREFIX, NativeDescriptor, NativeManifest, NativePackage, NativePlatform, blake3_hex, check_fallback_matches_descriptor,
    check_native_against_module, native_layout_matches, validate_embedded_library_path, validate_library_filename,
    validate_native_descriptor, validate_native_manifest, verify_external_library,
};
pub use package::{Package, check_module, is_shader_ns};
pub use resolve::{Candidate, Dependency, Resolution, ResolveProblem, resolve};
pub use systems::{MAX_SYSTEM_EXPORT_LEN, MAX_SYSTEMS, Role, Side, SystemDecl, SystemKind, validate_systems};
pub use version::{Version, VersionError, VersionReq};
