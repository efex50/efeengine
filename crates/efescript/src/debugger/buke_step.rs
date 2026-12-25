//! Breakpoint resolution and execution-control loops (`continue`, `step`, `next`, `finish`,
//! `stepi`) for [`BukeDebugger`].

use std::collections::BTreeMap;

use buke::metadata::DebugStmtHit;
use efevm::FiberId;

use crate::debugger::buke::{BukeDebugger, RunStop, StepResult};
use crate::host::Host;
use crate::run_buke::BukeEnv;

impl<H: Host + 'static> BukeDebugger<H> {
    /// Resolves a `file:line` or `line` breakpoint across all non-synthetic executable statement
    /// starts, returning one target `(func, pc)` per distinct function on that line.
    pub(super) fn resolve_line_targets(&self, file_opt: Option<&str>, line: u32) -> Result<Vec<(u32, u32)>, String> {
        if line == 0 {
            return Err("line number must be >= 1".into());
        }
        let files = &self.prog.compiled.module.data().lines.files;
        let hits: Vec<DebugStmtHit> = if let Some(file_name) = file_opt {
            let Some(file_idx) = match_file_index(files, file_name) else {
                return Err(format!("unknown source file `{file_name}`"));
            };
            let Ok(file_id) = u32::try_from(file_idx) else {
                return Err("source file index overflow".into());
            };
            self.debug_info().stmts_for_file_line(file_id, line)
        } else {
            // Prefer the selected frame's file when paused in a user function.
            let preferred_file = self
                .selected_fiber()
                .and_then(|(_, f)| self.inst.fiber_location(f))
                .and_then(|(func, _)| self.debug_info().function(func))
                .filter(|f| !f.synthetic)
                .map(|f| f.file_id);
            match preferred_file {
                Some(fid) => {
                    let h = self.debug_info().stmts_for_file_line(fid, line);
                    if h.is_empty() {
                        self.debug_info().stmts_for_line(line)
                    } else {
                        h
                    }
                }
                None => self.debug_info().stmts_for_line(line),
            }
        };

        let mut per_func: BTreeMap<u32, u32> = BTreeMap::new();
        for h in hits {
            if h.synthetic {
                continue;
            }
            per_func.entry(h.func).and_modify(|pc| *pc = (*pc).min(h.pc)).or_insert(h.pc);
        }
        if per_func.is_empty() {
            return Err(match file_opt {
                Some(f) => format!("line {f}:{line} is not an executable statement"),
                None => format!("line {line} is not an executable statement"),
            });
        }
        Ok(per_func.into_iter().collect())
    }

    pub(super) fn resolve_func_target(&self, name: &str) -> Result<Vec<(u32, u32)>, String> {
        let mut targets = Vec::new();
        for f in &self.debug_info().functions {
            if !f.synthetic && f.name == name {
                let pc = f.stmts.first().map_or(0, |s| s.pc);
                targets.push((f.func, pc));
            }
        }
        if targets.is_empty() {
            return Err(format!("unknown function `{name}`"));
        }
        Ok(targets)
    }

    /// Runs from the current instruction (executing at least one step before testing breakpoints)
    /// until a breakpoint, program end, trap or budget exhaustion.
    pub(super) fn run_continue(&mut self, env: &mut BukeEnv<H>) -> RunStop {
        let mut skip_bp_once = true;
        loop {
            if !self.ensure_active_task(env) {
                return RunStop::Ended;
            }
            if !skip_bp_once {
                if let Some(loc) = self.active_location() {
                    if self.is_breakpoint(loc) {
                        self.reset_selection_to_active();
                        return RunStop::Breakpoint;
                    }
                }
            }
            skip_bp_once = false;
            match self.step_once(env) {
                StepResult::Stepped { .. } | StepResult::TaskChanged => {}
                StepResult::Ended => return RunStop::Ended,
            }
        }
    }

    /// Advances to the next user statement start (entering calls).
    pub(super) fn run_step(&mut self, env: &mut BukeEnv<H>) -> RunStop {
        let start_loc = self
            .active_location()
            .filter(|&(func, pc)| self.is_user_stmt(func, pc))
            .map(|(func, pc)| (self.active.as_ref().map(|a| a.fiber), func, pc));
        let mut first = true;
        loop {
            if !self.ensure_active_task(env) {
                return RunStop::Ended;
            }
            if !first {
                if let Some(loc) = self.active_location() {
                    if self.is_breakpoint(loc) {
                        self.reset_selection_to_active();
                        return RunStop::Breakpoint;
                    }
                    let cur_fiber = self.active.as_ref().map(|a| a.fiber);
                    if self.is_user_stmt(loc.0, loc.1) && start_loc != Some((cur_fiber, loc.0, loc.1)) {
                        self.reset_selection_to_active();
                        return RunStop::Paused;
                    }
                }
            }
            first = false;
            match self.step_once(env) {
                StepResult::Stepped { .. } | StepResult::TaskChanged => {}
                StepResult::Ended => return RunStop::Ended,
            }
        }
    }

    /// Advances to the next user statement start at the same or shallower call depth.
    pub(super) fn run_next(&mut self, env: &mut BukeEnv<H>) -> RunStop {
        let mut start = self.active.as_ref().and_then(|a| {
            let loc = self.inst.fiber_location(a.fiber)?;
            if self.is_synthetic(loc.0) {
                return None;
            }
            let depth = self.inst.fiber_frames(a.fiber)?.len();
            let stmt = self.is_user_stmt(loc.0, loc.1).then_some(loc);
            Some((a.fiber, depth, stmt))
        });
        let mut first = true;
        loop {
            if !self.ensure_active_task(env) {
                return RunStop::Ended;
            }
            if !first {
                if let Some(loc) = self.active_location() {
                    if self.is_breakpoint(loc) {
                        self.reset_selection_to_active();
                        return RunStop::Breakpoint;
                    }
                    if self.is_user_stmt(loc.0, loc.1) {
                        let cur_fiber = self.active.as_ref().map(|a| a.fiber);
                        let cur_depth = self.active_depth().unwrap_or(0);
                        let reached = match start {
                            None => true,
                            Some((sf, sd, sl)) => cur_fiber == Some(sf) && cur_depth <= sd && sl != Some(loc),
                        };
                        if reached {
                            self.reset_selection_to_active();
                            return RunStop::Paused;
                        }
                    }
                }
            }
            first = false;
            let prev_fiber = self.active.as_ref().map(|a| a.fiber);
            match self.step_once(env) {
                StepResult::Stepped { .. } => {}
                StepResult::TaskChanged => {
                    // Clear the target fiber once it has actually finished (not merely yielded to wait).
                    if let Some((sf, _, _)) = start {
                        if prev_fiber == Some(sf) && self.inst.status(sf).is_none() {
                            start = None;
                        }
                    }
                }
                StepResult::Ended => return RunStop::Ended,
            }
        }
    }

    /// Runs until the activation at `target_outer_index` on `target_fiber` returns.
    pub(super) fn run_finish(&mut self, env: &mut BukeEnv<H>, target_fiber: FiberId, target_outer_index: usize) -> RunStop {
        let mut target_active = true;
        let mut first = true;
        loop {
            if !self.ensure_active_task(env) {
                return RunStop::Ended;
            }
            if !first {
                if let Some(loc) = self.active_location() {
                    if self.is_breakpoint(loc) {
                        self.reset_selection_to_active();
                        return RunStop::Breakpoint;
                    }
                    let cur_fiber = self.active.as_ref().map(|a| a.fiber);
                    if target_active {
                        let depth = self.active_depth().unwrap_or(0);
                        if cur_fiber == Some(target_fiber) && depth <= target_outer_index {
                            // Continue past synthetic wrappers (`$main`, `$init`, `$task`) to the next user statement.
                            if !self.is_synthetic(loc.0) {
                                self.reset_selection_to_active();
                                return RunStop::Paused;
                            }
                            target_active = false;
                        }
                    } else if self.is_user_stmt(loc.0, loc.1) {
                        self.reset_selection_to_active();
                        return RunStop::Paused;
                    }
                }
            }
            first = false;
            match self.step_once(env) {
                StepResult::Stepped { .. } => {}
                StepResult::TaskChanged => {
                    if self.inst.status(target_fiber).is_none() {
                        target_active = false;
                    }
                }
                StepResult::Ended => return RunStop::Ended,
            }
        }
    }

    /// Executes exactly one VM instruction (GC yields remain transparent).
    pub(super) fn run_stepi(&mut self, env: &mut BukeEnv<H>) -> RunStop {
        if !self.ensure_active_task(env) {
            return RunStop::Ended;
        }
        match self.step_once(env) {
            StepResult::Stepped { .. } => {
                self.reset_selection_to_active();
                RunStop::Paused
            }
            StepResult::TaskChanged => {
                if self.ensure_active_task(env) {
                    self.reset_selection_to_active();
                    RunStop::Paused
                } else {
                    RunStop::Ended
                }
            }
            StepResult::Ended => RunStop::Ended,
        }
    }
}

fn match_file_index(files: &[String], file_name: &str) -> Option<usize> {
    let tail = |long: &str, short: &str| long.strip_suffix(short).is_some_and(|h| h.ends_with('/'));
    files
        .iter()
        .position(|f| f == file_name)
        .or_else(|| files.iter().position(|f| tail(f, file_name)))
        .or_else(|| files.iter().position(|f| tail(file_name, f)))
}
