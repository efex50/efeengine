//! Parsing `[[system]]` declarations from `mod.toml` and converting Büke system decorators.

use efemod::{Side, SystemDecl, SystemKind};

type Table = toml::Table;

fn no_unknown(t: &Table, known: &[&str], table: &str) -> Result<(), String> {
    for k in t.keys() {
        if !known.contains(&k.as_str()) {
            return Err(format!("mod.toml: unknown key `{k}` in [{table}] (known: {})", known.join(", ")));
        }
    }
    Ok(())
}

fn req_str(t: &Table, key: &str, table: &str) -> Result<String, String> {
    match t.get(key) {
        Some(toml::Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("mod.toml: `{key}` in [{table}] must be a string")),
        None => Err(format!("mod.toml: [{table}] needs `{key}`")),
    }
}

/// Parses `[[system]]` tables from a `mod.toml` root table in declaration order.
///
/// Manifest-level rules on `export` (identifier format, length, reserved `init`, uniqueness,
/// maximum count) are checked by `Manifest::validate`; module-level rules are checked by
/// `efemod::validate_systems`.
pub(super) fn parse_systems(root: &Table) -> Result<Vec<SystemDecl>, String> {
    let Some(val) = root.get("system") else { return Ok(Vec::new()) };
    let toml::Value::Array(arr) = val else {
        return Err("mod.toml: `system` must be an array of tables (`[[system]]`)".to_string());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let table_name = format!("system[{i}]");
        let toml::Value::Table(t) = item else {
            return Err(format!("mod.toml: [[{table_name}]] must be a table"));
        };
        no_unknown(t, &["export", "kind", "side"], &table_name)?;
        let export = req_str(t, "export", &table_name)?;
        if export.is_empty() {
            return Err(format!("mod.toml: [{table_name}] `export` cannot be empty"));
        }
        let kind_s = req_str(t, "kind", &table_name)?;
        let Some(kind) = SystemKind::parse(&kind_s) else {
            return Err(format!("mod.toml: [{table_name}] `kind` must be `frame` or `entity`, got `{kind_s}`"));
        };
        let side_s = req_str(t, "side", &table_name)?;
        let Some(side) = Side::parse(&side_s) else {
            return Err(format!("mod.toml: [{table_name}] `side` must be `Server`, `Client`, or `Hybrid`, got `{side_s}`"));
        };
        out.push(SystemDecl { export, kind, side });
    }
    Ok(out)
}

/// Converts a Büke [`buke::CompiledSide`] to [`efemod::Side`].
#[cfg(feature = "buke")]
pub fn from_buke_side(side: buke::CompiledSide) -> Side {
    match side {
        buke::CompiledSide::Server => Side::Server,
        buke::CompiledSide::Client => Side::Client,
        buke::CompiledSide::Hybrid => Side::Hybrid,
    }
}

/// Converts a Büke [`buke::CompiledSystemKind`] to [`efemod::SystemKind`].
#[cfg(feature = "buke")]
pub fn from_buke_kind(kind: buke::CompiledSystemKind) -> SystemKind {
    match kind {
        buke::CompiledSystemKind::Frame => SystemKind::Frame,
        buke::CompiledSystemKind::Entity => SystemKind::Entity,
    }
}

/// Converts a Büke [`buke::CompiledSystem`] to [`efemod::SystemDecl`].
#[cfg(feature = "buke")]
pub fn from_buke_system(sys: &buke::CompiledSystem) -> SystemDecl {
    SystemDecl { export: sys.export.clone(), kind: from_buke_kind(sys.kind), side: from_buke_side(sys.side) }
}

/// Appends Büke system declarations (in source order) to `systems` from `mod.toml`.
///
/// If an export is declared in both `entry` and `mod.toml`, returns an error naming both
/// places even when the kind and side match.
#[cfg(feature = "buke")]
pub fn merge_buke_systems(entry: &str, systems: &mut Vec<SystemDecl>, compiled: &[buke::CompiledSystem]) -> Result<(), String> {
    for sys in compiled {
        let decl = from_buke_system(sys);
        if let Some((idx, existing)) = systems.iter().enumerate().find(|(_, s)| s.export == decl.export) {
            if existing.kind == decl.kind && existing.side == decl.side {
                return Err(format!(
                    "system `{}` is declared twice (even though both match): `@{}` ({}) in `{entry}` and `[[system]]` index {idx} ({}, side `{}`) in `mod.toml`",
                    decl.export,
                    sys.side.decorator_name(),
                    decl.kind.as_str(),
                    existing.kind.as_str(),
                    existing.side.as_str(),
                ));
            }
            return Err(format!(
                "system `{}` has conflicting declarations: `@{}` ({}, side `{}`) in `{entry}` and `[[system]]` index {idx} ({}, side `{}`) in `mod.toml`",
                decl.export,
                sys.side.decorator_name(),
                decl.kind.as_str(),
                decl.side.as_str(),
                existing.kind.as_str(),
                existing.side.as_str(),
            ));
        }
        systems.push(decl);
    }
    Ok(())
}
