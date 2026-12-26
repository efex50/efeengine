//! [`Key`]: a validated logical path, the only way to name something in an asset or user store.

use std::{fmt, str::FromStr};

use crate::{Error, ErrorKind, Result};

pub const MAX_KEY_BYTES: usize = 240;
pub const MAX_KEY_SEGMENTS: usize = 16;
/// Segments starting with this are used by the platform itself (temporary files, probes).
pub(crate) const RESERVED_PREFIX: &str = ".efe-";

/// A relative, `/`-separated UTF-8 path that is safe and portable on every backend.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Key(String);

impl Key {
    pub fn parse(s: &str) -> Result<Self> {
        let reject = |why: &str| Err(Error::new(ErrorKind::InvalidPath, "fs.key", format!("{why}: {s:?}")));
        if s.is_empty() {
            return reject("empty key");
        }
        if s.len() > MAX_KEY_BYTES {
            return reject("key longer than 240 bytes");
        }
        if s.split('/').count() > MAX_KEY_SEGMENTS {
            return reject("more than 16 segments");
        }
        for segment in s.split('/') {
            if segment.is_empty() {
                return reject("empty segment or absolute path");
            }
            if segment == "." || segment == ".." {
                return reject("relative segment");
            }
            if segment.starts_with(RESERVED_PREFIX) {
                return reject("reserved segment");
            }
            // `:` also covers drive prefixes and NTFS streams.
            if segment.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
                return reject("forbidden character");
            }
            if segment.ends_with('.') || segment.ends_with(' ') {
                return reject("segment ends with a dot or space");
            }
            if is_device_name(segment) {
                return reject("Windows device name");
            }
        }
        Ok(Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `self/child`; `child` may itself contain `/` and the result is validated as a whole.
    pub fn join(&self, child: &str) -> Result<Self> {
        Self::parse(&format!("{}/{child}", self.0))
    }

    /// True when `self` is `prefix` or lies below it (whole segments only).
    pub fn starts_with(&self, prefix: &Key) -> bool {
        self.0.strip_prefix(&prefix.0).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    pub(crate) fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// The first two keys that differ only in letter case. Packaging should reject them: they are
    /// one file on case-insensitive filesystems.
    pub fn case_collision<'a>(keys: impl IntoIterator<Item = &'a Key>) -> Option<(&'a Key, &'a Key)> {
        let mut seen = std::collections::HashMap::new();
        for key in keys {
            // Compare every prefix, so that `A/x` and `a/y` collide as directories too.
            let mut end = 0;
            for segment in key.segments() {
                end += segment.len();
                let prefix = &key.0[..end];
                if let Some(&(other_prefix, other)) = seen.get(&prefix.to_lowercase())
                    && other_prefix != prefix
                {
                    return Some((other, key));
                }
                seen.entry(prefix.to_lowercase()).or_insert((prefix, key));
                end += 1;
            }
        }
        None
    }
}

fn is_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let Some(number) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else { return false };
    let mut chars = number.chars();
    matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Key {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted() {
        let long = "a".repeat(240);
        let deep = ["a"; 16].join("/");
        for key in [
            "a",
            "a/b.ron",
            "saves/slot 1.sav",
            ".hidden",
            "a..b",
            "türkçe/ğ.png",
            "console.txt",
            "com10",
            "nul_",
            "#1 %2F.png",
            &long,
            &deep,
        ] {
            assert_eq!(Key::parse(key).unwrap().as_str(), key);
        }
    }

    #[test]
    fn rejected() {
        let long = "a".repeat(241);
        let multibyte = "ğ".repeat(121);
        let deep = ["a"; 17].join("/");
        for key in [
            "",
            "/",
            "/etc/passwd",
            "a/",
            "a//b",
            ".",
            "..",
            "a/../b",
            "./a",
            "a\\b",
            "..\\a",
            "a\0b",
            "a\nb",
            "a\u{7f}",
            "\u{9f}",
            "C:",
            "c:/x",
            "a/b:stream",
            "a?b",
            "a*",
            "a|b",
            "a<b",
            "a>b",
            "a\"b",
            "a.",
            "a ",
            "a /b",
            "CON",
            "con.txt",
            "x/NUL",
            "aux .log",
            "COM1",
            "lpt9.bin",
            "COM¹",
            ".efe-tmp-1",
            "a/.efe-probe",
            &long,
            &multibyte,
            &deep,
        ] {
            assert_eq!(Key::parse(key).map_err(|e| e.kind), Err(ErrorKind::InvalidPath), "{key:?}");
        }
    }

    #[test]
    fn join_validates_the_result() {
        let base = Key::parse("saves").unwrap();
        assert_eq!(base.join("a/b").unwrap().as_str(), "saves/a/b");
        for child in ["..", "/a", "", "../../x"] {
            assert!(base.join(child).is_err(), "{child:?}");
        }
    }

    #[test]
    fn prefixes_are_whole_segments() {
        let k = |s| Key::parse(s).unwrap();
        assert!(k("a/b").starts_with(&k("a")));
        assert!(k("a").starts_with(&k("a")));
        assert!(!k("ab").starts_with(&k("a")));
    }

    #[test]
    fn case_collisions() {
        let keys = |v: &[&str]| v.iter().map(|s| Key::parse(s).unwrap()).collect::<Vec<_>>();
        assert!(Key::case_collision(&keys(&["a/b", "a/c", "d"])).is_none());
        assert!(Key::case_collision(&keys(&["a/b", "a/B"])).is_some());
        assert!(Key::case_collision(&keys(&["Art/x", "art/y"])).is_some());
        assert!(Key::case_collision(&keys(&["ğ", "Ğ"])).is_some());
    }
}
