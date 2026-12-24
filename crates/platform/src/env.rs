//! Process environment. In the browser there is none: variables are the allowlist given to the web
//! boot (`fs::web::BootConfig::env`), arguments are empty and host directories are unsupported.

use std::{ffi::OsString, path::PathBuf};

use crate::{Error, Result};

/// `Ok(None)` when unset; an error when the value is not UTF-8.
pub fn var(key: &str) -> Result<Option<String>> {
    match var_os(key)? {
        None => Ok(None),
        Some(v) => {
            v.into_string().map(Some).map_err(|_| Error::new(crate::ErrorKind::InvalidData, "env.var", format!("{key} is not UTF-8")))
        }
    }
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    use super::*;

    pub fn var_os(key: &str) -> Result<Option<OsString>> {
        Ok(std::env::var_os(key))
    }
    pub fn args_os() -> Vec<OsString> {
        std::env::args_os().collect()
    }
    pub fn current_dir() -> Result<PathBuf> {
        std::env::current_dir().map_err(|e| Error::io("env.current_dir", e))
    }
    pub fn current_exe() -> Result<PathBuf> {
        std::env::current_exe().map_err(|e| Error::io("env.current_exe", e))
    }
    pub fn temp_dir() -> Result<PathBuf> {
        Ok(std::env::temp_dir())
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use super::*;
    use std::{collections::BTreeMap, sync::Mutex};

    use crate::sync::lock_nb;

    static VARS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

    pub(crate) fn set_vars(vars: impl IntoIterator<Item = (String, String)>) {
        lock_nb(&VARS).extend(vars);
    }
    pub fn var_os(key: &str) -> Result<Option<OsString>> {
        Ok(lock_nb(&VARS).get(key).map(OsString::from))
    }
    pub fn args_os() -> Vec<OsString> {
        Vec::new()
    }
    pub fn current_dir() -> Result<PathBuf> {
        Err(Error::unsupported("env.current_dir"))
    }
    pub fn current_exe() -> Result<PathBuf> {
        Err(Error::unsupported("env.current_exe"))
    }
    pub fn temp_dir() -> Result<PathBuf> {
        Err(Error::unsupported("env.temp_dir"))
    }
}

#[cfg(target_family = "wasm")]
pub(crate) use imp::set_vars;
pub use imp::{args_os, current_dir, current_exe, temp_dir, var_os};
