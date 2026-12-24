//! `--flag value` arguments.

use std::str::FromStr;

pub struct Args(Vec<String>);

impl Args {
    pub fn from_env() -> Self {
        Self(efeengine_platform::env::args_os().into_iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect())
    }

    /// Remove a flag without a value.
    pub fn flag(&mut self, name: &str) -> bool {
        let found = self.0.iter().position(|a| a == name);
        found.map(|i| self.0.remove(i)).is_some()
    }

    /// Remove a flag and its value.
    pub fn value<T: FromStr>(&mut self, name: &str) -> Result<Option<T>, String> {
        let Some(i) = self.0.iter().position(|a| a == name) else { return Ok(None) };
        if i + 1 >= self.0.len() {
            return Err(format!("{name} needs a value"));
        }
        let value = self.0.remove(i + 1);
        self.0.remove(i);
        value.parse().map(Some).map_err(|_| format!("{name}: bad value {value:?}"))
    }

    /// Everything must have been taken.
    pub fn finish(self) -> Result<(), String> {
        match self.0.first() {
            Some(a) => Err(format!("unknown argument {a:?}")),
            None => Ok(()),
        }
    }
}
