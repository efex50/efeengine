//! The Büke developer console (Console tab of the Debug menu): state, input history, multi-line
//! continuation, built-in commands (`console` host namespace + prelude + `:` commands) and view.

pub mod commands;
pub mod history;
#[cfg(test)]
mod tests;
mod view;

use std::collections::VecDeque;

use efeengine_core::buke::{InputStatus, check_input};
use efeengine_core::engine::scripting::{RESET_COMMAND, RESET_MESSAGE};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ReplSession;

use crate::UiViews;
use crate::debug_types::{DEBUG_MENU_VIEW, DebugMsg, DebugState, DebugTab};

pub(crate) use commands::{ConsoleHost, register};
pub use history::{InputHistory, MAX_INPUT_HISTORY};
pub(crate) use view::console_tab;

/// How many output entries the Console keeps.
pub const CONSOLE_MAX: usize = 500;
/// Maximum pending lines kept while assembling a multi-line input.
const MAX_PENDING_LINES: usize = 500;
/// Maximum pending bytes kept while assembling a multi-line input.
const MAX_PENDING_BYTES: usize = 64 * 1024;

/// One Console output entry: what was submitted, what came back.
#[derive(Clone, Debug, PartialEq)]
pub struct ConsoleEntry {
    pub input: String,
    /// The printed output and last value, or the rendered error (line, column, caret).
    pub output: String,
    pub is_error: bool,
}

/// The Console tab: input line, pending multi-line block, history and the REPL session.
#[derive(Default)]
pub struct ConsoleState {
    pub input: String,
    pub history: VecDeque<ConsoleEntry>,
    /// Lines accumulated while waiting for the rest of a multi-line block.
    pub pending: Vec<String>,
    /// Whether the Console input field currently has keyboard focus.
    pub focused: bool,
    /// Earlier submitted inputs (Up/Down navigation; kept across `:reset` and `:clear`).
    pub input_history: InputHistory,
    expected_indent: usize,
    /// Created on the first submit. Taken out while an eval runs (so `cx` can be borrowed).
    repl: Option<ReplSession>,
    prelude_loaded: bool,
    host: Option<ConsoleHost>,
}

impl ConsoleState {
    pub(crate) fn with_host(host: ConsoleHost) -> Self {
        Self { host: Some(host), ..Self::default() }
    }

    pub(crate) fn push(&mut self, e: ConsoleEntry) {
        self.history.push_back(e);
        while self.history.len() > CONSOLE_MAX {
            self.history.pop_front();
        }
    }

    /// Clears the output log only (keeps the REPL session and input history).
    pub(crate) fn clear_output(&mut self) {
        self.history.clear();
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.expected_indent = 0;
    }

    fn append_pending(&mut self, norm: &str, indent: usize) -> Result<(), &'static str> {
        let lines: Vec<&str> = norm.strip_suffix('\n').unwrap_or(norm).split('\n').collect();
        let cur_bytes: usize = self.pending.iter().map(|s| s.len() + 1).sum();
        let add_bytes: usize = lines.iter().map(|s| s.len() + 1).sum();
        if self.pending.len().saturating_add(lines.len()) > MAX_PENDING_LINES || cur_bytes.saturating_add(add_bytes) > MAX_PENDING_BYTES {
            return Err("multi-line input exceeded console limit; pending block cleared");
        }
        for l in lines {
            self.pending.push(l.to_string());
        }
        self.expected_indent = indent;
        self.input = " ".repeat(indent);
        Ok(())
    }
}

fn normalize_newlines(src: &str) -> String {
    if !src.contains('\r') {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Runs `f` with `repl`, dropping the session on panic so guest code cannot bring the host down.
/// (Under `optimize` panic=abort this is a no-op, which is acceptable for a dev tool.)
fn run_repl_guarded(
    mut repl: ReplSession,
    f: impl FnOnce(&mut ReplSession) -> Result<String, String>,
) -> (Option<ReplSession>, Result<String, String>) {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let r = f(&mut repl);
        (repl, r)
    }));
    match res {
        Ok((repl, r)) => (Some(repl), r),
        Err(_) => (None, Err("internal error: the REPL panicked, the session was reset".to_string())),
    }
}

fn ensure_prelude(
    cx: &mut Ctx,
    host: Option<&ConsoleHost>,
    repl: &mut Option<ReplSession>,
    prelude_loaded: &mut bool,
) -> Result<(), String> {
    let Some(h) = host else { return Ok(()) };
    h.refresh(cx.scripting.registry().index(), cx.scripting.modules());
    if *prelude_loaded {
        return Ok(());
    }
    let session = repl.take().unwrap_or_default();
    let (next, res) = run_repl_guarded(session, |r| r.eval(cx, commands::PRELUDE).map_err(|e| e.to_string()));
    *repl = next;
    // Refresh modules again so `mods()` sees `$repl` on the very first eval.
    h.refresh_modules(cx.scripting.modules());
    match res {
        Ok(_) => {
            *prelude_loaded = true;
            Ok(())
        }
        Err(e) => Err(format!("console prelude failed: {e}")),
    }
}

fn eval_source(cx: &mut Ctx, src: &str, display: String) {
    let (host, mut repl, mut prelude_loaded) = match cx.resources.get_mut::<ConsoleState>() {
        Some(c) => (c.host.clone(), c.repl.take(), c.prelude_loaded),
        None => return,
    };
    let res = match ensure_prelude(cx, host.as_ref(), &mut repl, &mut prelude_loaded) {
        Ok(()) => {
            let session = repl.take().unwrap_or_default();
            let (next, r) = run_repl_guarded(session, |r| r.eval(cx, src).map_err(|e| e.to_string()));
            repl = next;
            if next_is_none(&repl) {
                prelude_loaded = false;
            }
            r
        }
        Err(e) => Err(e),
    };
    if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
        c.repl = repl;
        c.prelude_loaded = prelude_loaded;
        let (output, is_error) = match res {
            Ok(o) => (o, false),
            Err(e) => (e, true),
        };
        c.push(ConsoleEntry { input: display, output, is_error });
        c.input.clear();
        c.clear_pending();
    }
}

fn next_is_none(r: &Option<ReplSession>) -> bool {
    r.is_none()
}

fn handle_colon(cx: &mut Ctx, cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed == RESET_COMMAND {
        let (host, mut repl) = match cx.resources.get_mut::<ConsoleState>() {
            Some(c) => {
                c.input_history.push(trimmed);
                c.clear_pending();
                c.input.clear();
                (c.host.clone(), c.repl.take().unwrap_or_default())
            }
            None => return,
        };
        repl.reset();
        let mut repl_opt = Some(repl);
        let mut prelude_loaded = false;
        let prelude_res = ensure_prelude(cx, host.as_ref(), &mut repl_opt, &mut prelude_loaded);
        if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
            c.repl = repl_opt;
            c.prelude_loaded = prelude_loaded;
            match prelude_res {
                Ok(()) => c.push(ConsoleEntry { input: trimmed.to_string(), output: RESET_MESSAGE.to_string(), is_error: false }),
                Err(e) => c.push(ConsoleEntry { input: trimmed.to_string(), output: e, is_error: true }),
            }
        }
        return;
    }
    if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
        c.input_history.push(trimmed);
        c.input.clear();
        c.clear_pending();
        match trimmed {
            ":help" => c.push(ConsoleEntry { input: trimmed.to_string(), output: commands::help_summary(), is_error: false }),
            ":clear" => c.clear_output(),
            ":history" => {
                let output = c.input_history.format_bounded(commands::CMD_OUTPUT_CAP);
                c.push(ConsoleEntry { input: trimmed.to_string(), output, is_error: false });
            }
            other => c.push(ConsoleEntry {
                input: other.to_string(),
                output: format!("unknown console command `{other}` (try :help)"),
                is_error: true,
            }),
        }
    }
}

/// Drives the Console tab: focus tracking, Up/Down history, Escape cancellation of pending blocks,
/// `:` commands, multi-line completeness checks and REPL evaluation.
pub(crate) fn console_update(cx: &mut Ctx) {
    let msgs: Vec<DebugMsg> = cx.events::<DebugMsg>().iter().cloned().collect();
    let shown = cx.resources.get::<UiViews>().is_some_and(|v| v.is_enabled(DEBUG_MENU_VIEW))
        && cx.resources.get::<DebugState>().is_some_and(|s| s.tab == DebugTab::Console);
    // Capture focus before applying `msgs` so Escape + backend blur arriving on the same frame
    // still cancels a pending multi-line block.
    let was_focused = cx.resources.get::<ConsoleState>().is_some_and(|c| c.focused);
    let active = shown && was_focused;
    let escape = active && cx.input.just_pressed(KeyCode::Escape);
    let up = active && cx.input.just_pressed(KeyCode::Up);
    let down = active && cx.input.just_pressed(KeyCode::Down);

    let has_console_msg = msgs
        .iter()
        .any(|m| matches!(m, DebugMsg::ConsoleInput(_) | DebugMsg::ConsoleSubmit(_) | DebugMsg::ConsoleFocus(_) | DebugMsg::Tab(_)));
    if !has_console_msg && !escape && !up && !down {
        return;
    }

    if escape
        && cx.resources.get::<ConsoleState>().is_some_and(|c| !c.pending.is_empty())
        && let Some(c) = cx.resources.get_mut::<ConsoleState>()
    {
        c.clear_pending();
        c.input.clear();
        c.input_history.reset_nav();
    }

    if up && !down {
        if let Some(c) = cx.resources.get_mut::<ConsoleState>()
            && let Some(prev) = c.input_history.up(&c.input).map(str::to_string)
        {
            c.input = prev;
        }
    } else if down
        && !up
        && let Some(c) = cx.resources.get_mut::<ConsoleState>()
        && let Some(next) = c.input_history.down()
    {
        c.input = next;
    }

    for m in msgs {
        match m {
            DebugMsg::Tab(_) => {
                if cx.resources.get::<ConsoleState>().is_some_and(|c| c.focused)
                    && let Some(c) = cx.resources.get_mut::<ConsoleState>()
                {
                    c.focused = false;
                }
            }
            DebugMsg::ConsoleFocus(on) => {
                if cx.resources.get::<ConsoleState>().is_some_and(|c| c.focused != on)
                    && let Some(c) = cx.resources.get_mut::<ConsoleState>()
                {
                    c.focused = on;
                }
            }
            DebugMsg::ConsoleInput(t) => {
                if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
                    c.input = t;
                }
            }
            DebugMsg::ConsoleSubmit(raw) => {
                let norm = normalize_newlines(&raw);
                let pending_empty = cx.resources.get::<ConsoleState>().is_some_and(|c| c.pending.is_empty());
                if pending_empty {
                    if norm.trim().is_empty() {
                        continue;
                    }
                    if !norm.contains('\n') && norm.trim_start().starts_with(':') {
                        handle_colon(cx, &norm);
                        continue;
                    }
                    match check_input(&norm) {
                        InputStatus::Complete => {
                            let display = norm.strip_suffix('\n').unwrap_or(&norm).to_string();
                            if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
                                c.input_history.push(&display);
                            }
                            eval_source(cx, &norm, display);
                        }
                        InputStatus::NeedsMore { indent } => {
                            if let Some(c) = cx.resources.get_mut::<ConsoleState>()
                                && let Err(msg) = c.append_pending(&norm, indent)
                            {
                                c.clear_pending();
                                c.input.clear();
                                c.push(ConsoleEntry { input: norm, output: msg.to_string(), is_error: true });
                            }
                        }
                    }
                } else {
                    let (candidate, display) = {
                        let Some(c) = cx.resources.get::<ConsoleState>() else { continue };
                        let joined = c.pending.join("\n");
                        let tail = if norm.ends_with('\n') { norm.clone() } else { format!("{norm}\n") };
                        let candidate = format!("{joined}\n{tail}");
                        let display =
                            if norm.trim().is_empty() { joined } else { format!("{joined}\n{}", norm.strip_suffix('\n').unwrap_or(&norm)) };
                        (candidate, display)
                    };
                    match check_input(&candidate) {
                        InputStatus::Complete => {
                            if let Some(c) = cx.resources.get_mut::<ConsoleState>() {
                                c.clear_pending();
                                c.input_history.push(&display);
                            }
                            eval_source(cx, &candidate, display);
                        }
                        InputStatus::NeedsMore { indent } => {
                            if let Some(c) = cx.resources.get_mut::<ConsoleState>()
                                && let Err(msg) = c.append_pending(&norm, indent)
                            {
                                c.clear_pending();
                                c.input.clear();
                                c.push(ConsoleEntry { input: display, output: msg.to_string(), is_error: true });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
