//! Minimal command-line flag and value reader shared by the native binaries.

pub struct Args(Vec<String>);

impl Args {
    pub fn from_env() -> Self {
        Self(std::env::args().skip(1).collect())
    }

    pub fn flag(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                self.0.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn value<T: std::str::FromStr>(&mut self, name: &str) -> Result<Option<T>, String>
    where
        T::Err: std::fmt::Display,
    {
        let Some(i) = self.0.iter().position(|a| a == name) else { return Ok(None) };
        if i + 1 >= self.0.len() {
            return Err(format!("{name} needs a value"));
        }
        let raw = self.0.remove(i + 1);
        self.0.remove(i);
        raw.parse().map(Some).map_err(|e| format!("bad {name} {raw:?}: {e}"))
    }

    pub fn finish(self) -> Result<(), String> {
        if let Some(arg) = self.0.first() {
            return Err(format!("unknown argument {arg:?}"));
        }
        Ok(())
    }
}
