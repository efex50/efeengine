//! Log ring buffer and logger wrapper for the debug menu.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use efeengine_core::log::{LogMsg, Logger};

/// How many log lines are kept.
pub const MAX_LINES: usize = 200;
/// While auto scroll is off the buffer may grow to this many lines (so the lines the user is reading
/// do not shift when the oldest would be dropped); it is trimmed again when auto scroll is back on.
pub(super) const HELD_LINES: usize = 1000;
/// Set while auto scroll is off: the ring buffer keeps its oldest lines (see [`HELD_LINES`]).
pub(super) static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone)]
pub(super) struct Line {
    pub(super) id: u64,
    pub(super) text: String,
}

pub(super) struct Store {
    pub(super) next_id: u64,
    pub(super) lines: VecDeque<Line>,
}

static LINES: OnceLock<Mutex<Store>> = OnceLock::new();

pub(super) fn lines() -> &'static Mutex<Store> {
    LINES.get_or_init(|| Mutex::new(Store { next_id: 0, lines: VecDeque::new() }))
}

pub(super) fn push(prefix: &str, msg: &str) {
    if let Ok(mut s) = lines().lock() {
        let limit = if HOLD.load(std::sync::atomic::Ordering::Relaxed) { HELD_LINES } else { MAX_LINES };
        while s.lines.len() >= limit {
            s.lines.pop_front();
        }
        let id = s.next_id;
        s.next_id += 1;
        s.lines.push_back(Line { id, text: format!("{prefix}{msg}") });
    }
}

/// A line with several lines in it is long whatever the width; a one-line text is long when the
/// backend reports it does not fit its row (`Truncated`).
pub(super) fn is_multiline(t: &str) -> bool {
    t.contains('\n')
}

/// A multi-line text collapsed: its first line and `...`. (A one-line text is shown whole; the
/// backend cuts it to the row width.)
pub(super) fn collapsed(t: &str) -> String {
    format!("{}...", t.lines().next().unwrap_or(""))
}

/// Forwards to the previous default logger and keeps a copy for the window.
pub(super) struct Capture(pub(super) Box<dyn Logger>);

impl Logger for Capture {
    fn logger_name(&self) -> &str {
        "debug menu logger"
    }
    fn info(&mut self, log: &str) {
        push("", log);
        self.0.info(log);
    }
    fn warn(&mut self, log: &str) {
        push("[warn] ", log);
        self.0.warn(log);
    }
    fn error(&mut self, log: &str) {
        push("[error] ", log);
        self.0.error(log);
    }
    fn alert(&mut self, log: &str) {
        push("[alert] ", log);
        self.0.alert(log);
    }
    fn log(&mut self, log: &LogMsg) {
        match log {
            LogMsg::Info(m) => self.info(m),
            LogMsg::Warn(m) => self.warn(m),
            LogMsg::Alert(m) => self.alert(m),
            LogMsg::Error(m) => self.error(m),
        }
    }
}
