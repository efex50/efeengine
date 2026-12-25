//! Shell-style input history for the Büke developer console.

use std::collections::VecDeque;

/// Maximum number of earlier inputs retained by [`InputHistory`].
pub const MAX_INPUT_HISTORY: usize = 200;

/// Bounded ring of submitted console inputs with Up/Down navigation and draft preservation.
///
/// Consecutive duplicate entries are stored once. Navigating up from the live input saves the
/// unsent draft; navigating back down past the newest entry restores it.
#[derive(Clone, Debug, Default)]
pub struct InputHistory {
    entries: VecDeque<String>,
    /// `None` while editing the live draft; `Some(i)` while browsing `entries[i]`.
    cursor: Option<usize>,
    /// Saved unsent draft captured when starting to browse with [`up`](Self::up).
    draft: String,
}

impl InputHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a submitted input (ignoring empty strings and consecutive duplicates) and leaves
    /// navigation mode.
    pub fn push(&mut self, input: &str) {
        self.reset_nav();
        if input.is_empty() {
            return;
        }
        if self.entries.back().is_some_and(|last| last == input) {
            return;
        }
        self.entries.push_back(input.to_string());
        while self.entries.len() > MAX_INPUT_HISTORY {
            self.entries.pop_front();
        }
    }

    /// Moves to an older entry, saving `current` as the draft on the first step from live editing.
    /// Returns `None` when history is empty or already at the oldest entry.
    pub fn up(&mut self, current: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        let next = match self.cursor {
            None => {
                self.draft = current.to_string();
                self.entries.len() - 1
            }
            Some(0) => return None,
            Some(i) => i - 1,
        };
        self.cursor = Some(next);
        self.entries.get(next).map(String::as_str)
    }

    /// Moves to a newer entry, or restores the saved draft when stepping past the newest entry.
    /// Returns `None` when not currently browsing history.
    pub fn down(&mut self) -> Option<String> {
        let i = self.cursor?;
        if i + 1 < self.entries.len() {
            let next = i + 1;
            self.cursor = Some(next);
            self.entries.get(next).cloned()
        } else {
            self.cursor = None;
            Some(std::mem::take(&mut self.draft))
        }
    }

    /// Cancels history browsing and clears the saved draft (entries are kept).
    pub fn reset_nav(&mut self) {
        self.cursor = None;
        self.draft.clear();
    }

    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Formats the recorded inputs with 1-based line numbers, capped at `max_bytes`.
    pub fn format_bounded(&self, max_bytes: usize) -> String {
        if self.entries.is_empty() {
            return "(history is empty)".to_string();
        }
        let mut out = String::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let display = entry.replace('\n', "\\n");
            let line = format!("{}: {display}", i + 1);
            let sep = usize::from(!out.is_empty());
            if out.len() + sep + line.len() > max_bytes {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("... (truncated)");
                break;
            }
            if sep > 0 {
                out.push('\n');
            }
            out.push_str(&line);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_down_preserves_draft_and_handles_bounds() {
        let mut h = InputHistory::new();
        assert_eq!(h.up("draft"), None);
        assert_eq!(h.down(), None);

        h.push("first");
        h.push("second");
        assert_eq!(h.up("my draft"), Some("second"));
        assert_eq!(h.up("second"), Some("first"));
        assert_eq!(h.up("first"), None, "stays at oldest entry");
        assert_eq!(h.down().as_deref(), Some("second"));
        assert_eq!(h.down().as_deref(), Some("my draft"));
        assert_eq!(h.down(), None);
    }

    #[test]
    fn consecutive_duplicates_are_stored_once() {
        let mut h = InputHistory::new();
        h.push("a");
        h.push("a");
        h.push("b");
        h.push("a");
        h.push("a");
        let got: Vec<&str> = h.entries().collect();
        assert_eq!(got, ["a", "b", "a"]);
    }

    #[test]
    fn history_is_bounded_at_max() {
        let mut h = InputHistory::new();
        for i in 0..MAX_INPUT_HISTORY + 25 {
            h.push(&format!("cmd {i}"));
        }
        assert_eq!(h.len(), MAX_INPUT_HISTORY);
        assert_eq!(h.entries().next(), Some("cmd 25"));
        assert_eq!(h.entries().last(), Some(&*format!("cmd {}", MAX_INPUT_HISTORY + 24)));
    }
}
