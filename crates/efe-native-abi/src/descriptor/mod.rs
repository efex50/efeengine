//! Declarative symbol table (`*.efnative.json`) shared by the SDK, generator, packer, and host.
//!
//! Each platform entry specifies whether its library is embedded inside the `.efmod` archive
//! (`native/<target>/<file>`) or kept as a separate plain-named file beside the `.efmod`. In both
//! cases, the typed symbol table and the library content hash live in this declarative file.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

mod json_io;
mod model;
mod validate;

pub use model::{AbiExports, DescriptorError, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, PlatformExport};
pub use validate::{
    format_hex_u64, is_valid_blake3_hex, validate_descriptor, validate_embedded_path, validate_external_file, validate_mod_id,
    validate_schema, validate_semver, validate_target,
};

use crate::json;
use crate::types::{ParamDesc, compute_layout_hash, compute_signature_hash};
use model::invalid;

impl NativeDescriptor {
    /// Recomputes all layout hashes, function signature hashes, and platform export entries,
    /// sorts layouts by name, functions by id, and platforms by target, and validates everything.
    pub fn finalize(&mut self) -> Result<(), DescriptorError> {
        self.layouts.sort_by(|a, b| a.name.cmp(&b.name));
        for lay in &mut self.layouts {
            lay.fields.sort_by_key(|f| (f.offset, f.name.clone()));
            lay.layout_hash = compute_layout_hash(lay);
        }
        self.functions.sort_by_key(|f| f.id);
        for (idx, func) in self.functions.iter_mut().enumerate() {
            let expected = u32::try_from(idx).map_err(|_| DescriptorError::Invalid(String::from("function index overflow")))?;
            if func.id != expected {
                return invalid(format!("function `{}` has id {}, expected consecutive id {expected}", func.name, func.id));
            }
            func.signature_hash = compute_signature_hash(func, &self.layouts)
                .ok_or_else(|| DescriptorError::Invalid(format!("function `{}` references an unknown struct layout", func.name)))?;
        }
        let exports: Vec<PlatformExport> =
            self.functions.iter().map(|f| PlatformExport { id: f.id, name: f.name.clone(), signature_hash: f.signature_hash }).collect();
        self.platforms.sort_by(|a, b| a.target.cmp(&b.target));
        for p in &mut self.platforms {
            p.exports = exports.clone();
        }
        self.validate()
    }

    /// Validates both the schema and all per-platform entries.
    pub fn validate(&self) -> Result<(), DescriptorError> {
        validate::validate_descriptor(self)
    }

    /// Checks that two descriptors expose the exact same ABI schema (ignoring `platforms`).
    pub fn schema_eq(&self, other: &NativeDescriptor) -> Result<(), DescriptorError> {
        if self.abi != other.abi {
            return Err(DescriptorError::VersionMismatch { found: other.abi, expected: self.abi });
        }
        if self.id != other.id {
            return invalid(format!("module id mismatch: `{}` vs `{}`", self.id, other.id));
        }
        if self.version != other.version {
            return invalid(format!("module version mismatch: `{}` vs `{}`", self.version, other.version));
        }
        if self.flags != other.flags {
            return invalid(format!("module flags mismatch: 0x{:x} vs 0x{:x}", self.flags, other.flags));
        }
        let mut a_lay = self.layouts.clone();
        let mut b_lay = other.layouts.clone();
        a_lay.sort_by(|x, y| x.name.cmp(&y.name));
        b_lay.sort_by(|x, y| x.name.cmp(&y.name));
        for lay in &mut a_lay {
            lay.fields.sort_by_key(|f| (f.offset, f.name.clone()));
        }
        for lay in &mut b_lay {
            lay.fields.sort_by_key(|f| (f.offset, f.name.clone()));
        }
        if a_lay != b_lay {
            return invalid("struct layout mismatch between descriptors");
        }
        let mut a_fn = self.functions.clone();
        let mut b_fn = other.functions.clone();
        a_fn.sort_by_key(|f| f.id);
        b_fn.sort_by_key(|f| f.id);
        if a_fn != b_fn {
            return invalid("function descriptor mismatch between descriptors");
        }
        Ok(())
    }

    /// Merges platform entries from `other` into `self` after verifying identical schemas.
    pub fn merge_platforms(&mut self, other: &NativeDescriptor) -> Result<(), DescriptorError> {
        self.schema_eq(other)?;
        for p in &other.platforms {
            if self.platforms.iter().any(|existing| existing.target == p.target) {
                return invalid(format!("duplicate platform target `{}` while merging descriptors", p.target));
            }
            self.platforms.push(p.clone());
        }
        self.platforms.sort_by(|a, b| a.target.cmp(&b.target));
        self.validate()
    }

    /// Parses and validates a declarative `*.efnative.json` document.
    pub fn from_json(text: &str) -> Result<Self, DescriptorError> {
        json_io::parse_descriptor_json(text)
    }

    /// Serializes this descriptor to deterministic, canonical JSON (two-space indented).
    pub fn to_json(&self) -> String {
        let mut layouts = self.layouts.clone();
        layouts.sort_by(|a, b| a.name.cmp(&b.name));
        for lay in &mut layouts {
            lay.fields.sort_by_key(|f| (f.offset, f.name.clone()));
        }
        let mut functions = self.functions.clone();
        functions.sort_by_key(|f| f.id);
        let mut platforms = self.platforms.clone();
        platforms.sort_by(|a, b| a.target.cmp(&b.target));
        for p in &mut platforms {
            p.exports.sort_by_key(|e| e.id);
        }

        let mut o = String::new();
        o.push_str("{\n");
        let _ = writeln!(o, "  \"abi\": {},", self.abi);
        o.push_str("  \"id\": ");
        json::push_quoted(&mut o, &self.id);
        o.push_str(",\n  \"version\": ");
        json::push_quoted(&mut o, &self.version);
        let _ = writeln!(o, ",\n  \"flags\": {},", self.flags);

        o.push_str("  \"layouts\": [");
        if !layouts.is_empty() {
            o.push('\n');
            for (i, lay) in layouts.iter().enumerate() {
                if i > 0 {
                    o.push_str(",\n");
                }
                o.push_str("    {\n      \"name\": ");
                json::push_quoted(&mut o, &lay.name);
                let _ = writeln!(o, ",\n      \"size\": {},\n      \"align\": {},", lay.size, lay.align);
                o.push_str("      \"fields\": [");
                if !lay.fields.is_empty() {
                    o.push('\n');
                    for (j, f) in lay.fields.iter().enumerate() {
                        if j > 0 {
                            o.push_str(",\n");
                        }
                        o.push_str("        {\"name\": ");
                        json::push_quoted(&mut o, &f.name);
                        let _ = write!(o, ", \"offset\": {}, \"type\": \"{}\", \"count\": {}}}", f.offset, f.ty.name(), f.count);
                    }
                    o.push_str("\n      ");
                }
                o.push_str("],\n      \"layout_hash\": \"");
                o.push_str(&format_hex_u64(lay.layout_hash));
                o.push_str("\"\n    }");
            }
            o.push_str("\n  ");
        }
        o.push_str("],\n");

        o.push_str("  \"functions\": [");
        if !functions.is_empty() {
            o.push('\n');
            for (i, f) in functions.iter().enumerate() {
                if i > 0 {
                    o.push_str(",\n");
                }
                let _ = writeln!(o, "    {{\n      \"id\": {},", f.id);
                o.push_str("      \"name\": ");
                json::push_quoted(&mut o, &f.name);
                o.push_str(",\n      \"doc\": ");
                json::push_quoted(&mut o, &f.doc);
                o.push_str(",\n      \"params\": [");
                write_params(&mut o, &f.params);
                o.push_str("],\n      \"results\": [");
                write_params(&mut o, &f.results);
                let _ = writeln!(o, "],\n      \"flags\": {},", f.flags);
                o.push_str("      \"signature_hash\": \"");
                o.push_str(&format_hex_u64(f.signature_hash));
                o.push_str("\"\n    }");
            }
            o.push_str("\n  ");
        }
        o.push_str("],\n");

        o.push_str("  \"platforms\": [");
        if !platforms.is_empty() {
            o.push('\n');
            for (i, p) in platforms.iter().enumerate() {
                if i > 0 {
                    o.push_str(",\n");
                }
                o.push_str("    {\n      \"target\": ");
                json::push_quoted(&mut o, &p.target);
                o.push_str(",\n      \"library\": ");
                match &p.library {
                    LibraryLocation::Embedded { path } => {
                        o.push_str("{\"mode\": \"embedded\", \"path\": ");
                        json::push_quoted(&mut o, path);
                        o.push('}');
                    }
                    LibraryLocation::External { file } => {
                        o.push_str("{\"mode\": \"external\", \"file\": ");
                        json::push_quoted(&mut o, file);
                        o.push('}');
                    }
                }
                o.push_str(",\n      \"hash_algorithm\": ");
                json::push_quoted(&mut o, p.hash_algorithm.as_str());
                o.push_str(",\n      \"hash\": ");
                json::push_quoted(&mut o, &p.hash);
                if let Some(size) = p.size {
                    let _ = write!(o, ",\n      \"size\": {size}");
                }
                o.push_str(",\n      \"abi_exports\": {\n        \"describe\": ");
                json::push_quoted(&mut o, &p.abi_exports.describe);
                o.push_str(",\n        \"create\": ");
                json::push_quoted(&mut o, &p.abi_exports.create);
                o.push_str(",\n        \"destroy\": ");
                json::push_quoted(&mut o, &p.abi_exports.destroy);
                o.push_str(",\n        \"call\": ");
                json::push_quoted(&mut o, &p.abi_exports.call);
                o.push_str("\n      },\n      \"exports\": [");
                if !p.exports.is_empty() {
                    o.push('\n');
                    for (j, e) in p.exports.iter().enumerate() {
                        if j > 0 {
                            o.push_str(",\n");
                        }
                        let _ = write!(o, "        {{\"id\": {}, \"name\": ", e.id);
                        json::push_quoted(&mut o, &e.name);
                        o.push_str(", \"signature_hash\": \"");
                        o.push_str(&format_hex_u64(e.signature_hash));
                        o.push_str("\"}");
                    }
                    o.push_str("\n      ");
                }
                o.push_str("]\n    }");
            }
            o.push_str("\n  ");
        }
        o.push_str("]\n}\n");
        o
    }
}

fn write_params(o: &mut String, params: &[ParamDesc]) {
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            o.push_str(", ");
        }
        o.push_str("{\"name\": ");
        json::push_quoted(o, &p.name);
        o.push_str(", \"type\": ");
        json::push_quoted(o, &p.ty.spelling());
        o.push('}');
    }
}
