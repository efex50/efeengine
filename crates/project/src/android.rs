//! The `<Android>` section: what `build.py` writes into the Android manifest.

/// Values `<Orientation>` takes.
pub const ANDROID_ORIENTATIONS: &[&str] = &["any", "landscape", "portrait"];

/// Every property is optional; the Android build has a default for each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Android {
    pub application_id: Option<String>,
    pub version_code: Option<u32>,
    pub version_name: Option<String>,
    pub orientation: Option<String>,
    pub internet: Option<bool>,
}

/// The element names of the section, in the order they are written.
pub(crate) const PROPERTIES: [&str; 5] = ["ApplicationId", "VersionCode", "VersionName", "Orientation", "Internet"];

fn valid_application_id(id: &str) -> bool {
    let mut parts = id.split('.');
    let mut count = 0usize;
    for part in parts.by_ref() {
        count += 1;
        let mut chars = part.chars();
        if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return false;
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
    }
    count >= 2
}

impl Android {
    /// Set the property of element `name` from its text; the error says what is wrong.
    pub(crate) fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let already = match name {
            "ApplicationId" => self.application_id.is_some(),
            "VersionCode" => self.version_code.is_some(),
            "VersionName" => self.version_name.is_some(),
            "Orientation" => self.orientation.is_some(),
            "Internet" => self.internet.is_some(),
            _ => return Err(format!("unknown element <{name}> here")),
        };
        if already {
            return Err(format!("<{name}> appears twice"));
        }
        if value.is_empty() {
            return Err(format!("<{name}> must not be empty"));
        }
        match name {
            "ApplicationId" => {
                if !valid_application_id(value) {
                    return Err(format!("<ApplicationId> `{value}` is not a valid Android application id"));
                }
                self.application_id = Some(value.to_string());
            }
            "VersionCode" => {
                let Ok(code) = value.parse::<u32>() else {
                    return Err(format!("<VersionCode> `{value}` is not a positive integer"));
                };
                if !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("<VersionCode> `{value}` is not a positive integer"));
                }
                if code == 0 {
                    return Err("<VersionCode> must be at least 1".to_string());
                }
                self.version_code = Some(code);
            }
            "VersionName" => {
                self.version_name = Some(value.to_string());
            }
            "Orientation" => {
                if !ANDROID_ORIENTATIONS.contains(&value) {
                    return Err(format!("<Orientation> `{value}` is not one of {}", ANDROID_ORIENTATIONS.join(", ")));
                }
                self.orientation = Some(value.to_string());
            }
            "Internet" => {
                self.internet = Some(match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err(format!("<Internet> `{value}` must be true or false")),
                });
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    /// The set properties as `(element name, value)`, in writing order.
    pub(crate) fn properties(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(v) = &self.application_id {
            out.push((PROPERTIES[0], v.clone()));
        }
        if let Some(v) = self.version_code {
            out.push((PROPERTIES[1], v.to_string()));
        }
        if let Some(v) = &self.version_name {
            out.push((PROPERTIES[2], v.clone()));
        }
        if let Some(v) = &self.orientation {
            out.push((PROPERTIES[3], v.clone()));
        }
        if let Some(v) = self.internet {
            out.push((PROPERTIES[4], if v { "true" } else { "false" }.to_string()));
        }
        out
    }
}
