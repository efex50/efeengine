use std::collections::BTreeMap;

macro_rules! labels {
    ($($id:ident => $value:literal),+ $(,)?) => {
        /// Stable keys for translating the built-in consent screen.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum TextKey { $(#[doc = $value] $id),+ }

        impl TextKey {
            /// Every label used by the built-in screen.
            pub const ALL: &'static [Self] = &[$(Self::$id),+];

            /// Default English label.
            pub const fn english(self) -> &'static str {
                match self { $(Self::$id => $value),+ }
            }
        }
    };
}

labels! {
    Title => "Review mod permissions", Deny => "Deny", RunScript => "Run script", Fallback => "Run fallback",
    Native => "Allow native library", Cancel => "Close", Back => "Back", Confirm => "Confirm native access",
    Warning => "This library gets the same access to the computer as the game. Run it only if you trust its source.",
    Source => "Source", Version => "Version", Authors => "Authors", Permissions => "Permissions",
    Dependencies => "Dependencies", Libraries => "Native libraries", FallbackPresent => "Portable fallback available",
    FallbackAbsent => "No portable fallback", Changes => "Changes since approval", Package => "Package contents changed",
    PermissionAdded => "Permission added", PermissionRemoved => "Permission removed", Limits => "Script limits",
    LimitsChanged => "Script limits changed", LibraryChanged => "Native library declarations changed",
    AvailabilityChanged => "The previous approval no longer applies here", PreviousVersion => "Previously approved version",
    Low => "Low risk", Medium => "Medium risk", High => "High risk", FullAccess => "Full access",
    Embedded => "Embedded", Separate => "Separate file", Selected => "Current target", OtherTarget => "Other target",
    NeverAsked => "Awaiting review", Approved => "Approved", Denied => "Denied", Changed => "Changed since approval",
    First => "First review", Unchanged => "Unchanged", Added => "Added", Removed => "Removed", Updated => "Changed",
    ScriptOnly => "No native library", NativePackage => "Package declares native code",
    NativeRequired => "This mod requires native code", NoFallback => "This mod ships no portable fallback",
    Browser => "Browsers cannot run native libraries", HostDisabled => "This game has disabled native loading",
    MissingTarget => "No native library for this platform", Policy => "Game policy or dependencies prohibit this choice",
    Budget => "Work per frame", Pages => "Memory pages",
}

/// Replace labels and permission explanations for the game's language.
#[derive(Default)]
pub struct ConsentLabels {
    labels: BTreeMap<TextKey, String>,
    permissions: BTreeMap<String, (String, String)>,
}

impl ConsentLabels {
    /// Returns an override or the English default.
    pub fn get(&self, key: TextKey) -> &str {
        self.labels.get(&key).map_or(key.english(), String::as_str)
    }

    /// Sets a translation of a screen label.
    pub fn set(&mut self, key: TextKey, value: impl Into<String>) {
        self.labels.insert(key, value.into());
    }

    /// Sets translations for a permission's stable id.
    pub fn set_permission(&mut self, id: impl Into<String>, title: impl Into<String>, description: impl Into<String>) {
        self.permissions.insert(id.into(), (title.into(), description.into()));
    }

    pub(super) fn permission<'a>(&'a self, permission: &'a efeengine_core::mods::consent_request::ConsentPermission) -> (&'a str, &'a str) {
        self.permissions
            .get(&permission.id)
            .map_or((&permission.default_title, &permission.default_text), |(a, b)| (a.as_str(), b.as_str()))
    }
}
