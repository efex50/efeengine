//! What happened to saves: the [`StorageEvent`]s and the [`StorageStatus`] resource built from them.

use std::collections::BTreeMap;
use std::fmt;

use efeengine_platform::{ErrorKind, fs::Key, fs::Persistence};

/// What a save, delete or load was about.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Target {
    /// A scene or prefab file, by its path below the game's content root.
    File(Key),
    /// A [`Saves`](crate::Saves) slot.
    Slot(String),
    /// A file of the user's mods (`<id>.efmod`, or the disabled list).
    Mod(String),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::File(key) => key.fmt(f),
            Target::Slot(name) => write!(f, "slot {name}"),
            Target::Mod(file) => write!(f, "mod file {file}"),
        }
    }
}

/// Sent as an engine event (`ctx.events::<StorageEvent>()`).
#[derive(Clone, Debug, PartialEq)]
pub enum StorageEvent {
    /// The saved files and slots are loaded; scenes and slots can be read.
    Ready,
    /// A write or delete was queued.
    Saving(Target),
    /// The write is stored; reads return the new content from now on.
    Saved(Target),
    /// The delete is stored; a deleted overlay shows the bundled file again.
    Deleted(Target),
    /// Nothing changed: reads return what they returned before.
    Failed { target: Target, kind: ErrorKind, reason: String },
    /// A saved file is unreadable or corrupt; the bundled one is used. `target` is `None` when the
    /// list of saved files itself could not be read.
    LoadFailed { target: Option<Target>, reason: String },
    /// There is no persistent storage: saves are lost when the game closes. Tell the player.
    MemoryOnly,
}

/// The latest state of one file or slot.
#[derive(Clone, Debug, PartialEq)]
pub enum SaveState {
    Saving,
    Saved,
    Deleted,
    Failed { kind: ErrorKind, reason: String },
}

/// Resource: the state of storage, updated at the start of each frame.
#[derive(Default)]
pub struct StorageStatus {
    pub(crate) ready: bool,
    pub(crate) persistence: Option<Persistence>,
    pub(crate) pending: usize,
    states: BTreeMap<Target, SaveState>,
    quota_exceeded: bool,
    load_errors: Vec<String>,
}

impl StorageStatus {
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn persistence(&self) -> Option<Persistence> {
        self.persistence
    }

    /// Saves are lost when the game closes: show a warning.
    pub fn memory_only(&self) -> bool {
        self.persistence == Some(Persistence::Memory)
    }

    /// Writes and deletes that are not acknowledged yet.
    pub fn pending(&self) -> usize {
        self.pending
    }

    pub fn state(&self, target: &Target) -> Option<&SaveState> {
        self.states.get(target)
    }

    /// The last write failed because the storage is full; cleared by the next successful one.
    pub fn quota_exceeded(&self) -> bool {
        self.quota_exceeded
    }

    /// Saved files that could not be loaded at startup.
    pub fn load_errors(&self) -> &[String] {
        &self.load_errors
    }

    pub(crate) fn apply(&mut self, event: &StorageEvent) {
        let (target, state) = match event {
            StorageEvent::Ready => return self.ready = true,
            StorageEvent::MemoryOnly => return,
            StorageEvent::LoadFailed { target, reason } => {
                let what = target.as_ref().map_or_else(|| "saved files".into(), Target::to_string);
                return self.load_errors.push(format!("{what}: {reason}"));
            }
            StorageEvent::Saving(t) => (t, SaveState::Saving),
            StorageEvent::Saved(t) => (t, SaveState::Saved),
            StorageEvent::Deleted(t) => (t, SaveState::Deleted),
            StorageEvent::Failed { target, kind, reason } => (target, SaveState::Failed { kind: *kind, reason: reason.clone() }),
        };
        match &state {
            SaveState::Saved | SaveState::Deleted => self.quota_exceeded = false,
            SaveState::Failed { kind: ErrorKind::QuotaExceeded, .. } => self.quota_exceeded = true,
            _ => {}
        }
        self.states.insert(target.clone(), state);
    }
}
