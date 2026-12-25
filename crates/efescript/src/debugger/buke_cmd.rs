//! Command parsing, inspection output and display helpers for [`BukeDebugger`].

use std::io::{Result as IoResult, Write};

use buke_rt::Wake;
use efevm::op::{Op, Shape};

use crate::debugger::buke::{BukeBreakpoint, BukeDebugger, RunStop, TaskPhase};
use crate::debugger::inspect::{format_inspected_tree, format_inspected_value, inspect_frame_locals, lookup_path_in_frame, LookupResult};
use crate::debugger::{parse_u64, MAX_DUMP};
use crate::host::Host;
use crate::num::to_usize;
use crate::run_buke::BukeEnv;

impl<H: Host + 'static> BukeDebugger<H> {
    pub(super) fn dispatch_command(&mut self, line: &str, env: &mut BukeEnv<H>, out: &mut dyn Write) -> IoResult<bool> {
        if self.ended {
            writeln!(out, "program has ended")?;
            return Ok(false);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(true);
        }
        let (cmd, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((c, r)) => (c, r.trim()),
            None => (trimmed, ""),
        };

        match cmd {
            "break" | "b" => {
                self.cmd_break(rest, out)?;
                Ok(true)
            }
            "delete" | "d" => {
                self.cmd_delete(rest, out)?;
                Ok(true)
            }
            "continue" | "c" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: continue")?;
                    return Ok(true);
                }
                self.note_resuming_active(out)?;
                let stop = self.run_continue(env);
                self.report_stop(stop, out)
            }
            "step" | "s" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: step")?;
                    return Ok(true);
                }
                self.note_resuming_active(out)?;
                let stop = self.run_step(env);
                self.report_stop(stop, out)
            }
            "next" | "n" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: next")?;
                    return Ok(true);
                }
                self.note_resuming_active(out)?;
                let stop = self.run_next(env);
                self.report_stop(stop, out)
            }
            "finish" | "fin" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: finish")?;
                    return Ok(true);
                }
                self.cmd_finish(env, out)
            }
            "stepi" | "si" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: stepi")?;
                    return Ok(true);
                }
                self.note_resuming_active(out)?;
                let stop = self.run_stepi(env);
                self.report_stop(stop, out)
            }
            "bt" => {
                self.cmd_bt(rest, out)?;
                Ok(true)
            }
            "frame" | "f" => {
                self.cmd_frame(rest, out)?;
                Ok(true)
            }
            "locals" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: locals")?;
                    return Ok(true);
                }
                self.cmd_locals(env, out)?;
                Ok(true)
            }
            "print" | "p" => {
                self.cmd_print(rest, env, out)?;
                Ok(true)
            }
            "buke_inspect" | "inspect" => {
                self.cmd_buke_inspect(rest, env, out)?;
                Ok(true)
            }
            "tasks" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: tasks")?;
                    return Ok(true);
                }
                self.cmd_tasks(env, out)?;
                Ok(true)
            }
            "task" => {
                self.cmd_task(rest, out)?;
                Ok(true)
            }
            "list" | "l" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: list")?;
                    return Ok(true);
                }
                self.cmd_list(out)?;
                Ok(true)
            }
            "where" | "w" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: where")?;
                    return Ok(true);
                }
                self.print_selected_location(out)?;
                Ok(true)
            }
            "regs" => {
                if !rest.is_empty() {
                    writeln!(out, "usage: regs")?;
                    return Ok(true);
                }
                self.cmd_regs(out)?;
                Ok(true)
            }
            "mem" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                self.cmd_mem(&parts, out)?;
                Ok(true)
            }
            "quit" | "q" => {
                self.cancel_all(env);
                Ok(false)
            }
            "help" | "h" | "?" => {
                Self::cmd_help(out)?;
                Ok(true)
            }
            other => {
                writeln!(out, "unknown command `{other}`. Type 'help' for available commands.")?;
                Ok(true)
            }
        }
    }

    fn note_resuming_active(&self, out: &mut dyn Write) -> IoResult<()> {
        if let (Some(sel), Some(act)) = (self.selected_task, self.active.as_ref()) {
            if sel != act.seq {
                writeln!(out, "note: resuming active task {} (task {sel} is suspended)", act.seq)?;
            }
        }
        Ok(())
    }

    fn report_stop(&self, stop: RunStop, out: &mut dyn Write) -> IoResult<bool> {
        match stop {
            RunStop::Ended => {
                self.print_ended(out)?;
                Ok(false)
            }
            RunStop::Breakpoint => {
                writeln!(out, "breakpoint hit")?;
                self.print_selected_location(out)?;
                Ok(true)
            }
            RunStop::Paused => {
                self.print_selected_location(out)?;
                Ok(true)
            }
        }
    }

    fn cmd_finish(&mut self, env: &mut BukeEnv<H>, out: &mut dyn Write) -> IoResult<bool> {
        let Some(active_seq) = self.active.as_ref().map(|a| a.seq) else {
            // No active task paused mid-execution; start the next task first.
            if !self.ensure_active_task(env) {
                self.print_ended(out)?;
                return Ok(false);
            }
            self.print_selected_location(out)?;
            return Ok(true);
        };
        if let Some(sel) = self.selected_task {
            if sel != active_seq {
                writeln!(out, "cannot finish suspended task {sel}; select active task {active_seq} first")?;
                return Ok(true);
            }
        }
        let Some(target_fiber) = self.active.as_ref().map(|a| a.fiber) else {
            return Ok(true);
        };
        let target_outer_index = {
            let Some(frames) = self.inst.fiber_frames(target_fiber) else {
                writeln!(out, "no active frame")?;
                return Ok(true);
            };
            let Some((df, _)) = self.resolve_selected_frame(target_fiber, &frames) else {
                writeln!(out, "no active frame")?;
                return Ok(true);
            };
            df.outer_index
        };
        let stop = self.run_finish(env, target_fiber, target_outer_index);
        self.report_stop(stop, out)
    }

    fn cmd_break(&mut self, arg: &str, out: &mut dyn Write) -> IoResult<()> {
        let arg = arg.trim();
        if arg.is_empty() {
            writeln!(out, "usage: break <line|file:line|func>")?;
            return Ok(());
        }
        let targets = if let Some((file, line_str)) = arg.rsplit_once(':') {
            match line_str.trim().parse::<u32>() {
                Ok(line) => self.resolve_line_targets(Some(file.trim()), line),
                Err(_) => self.resolve_func_target(arg),
            }
        } else if let Ok(line) = arg.parse::<u32>() {
            self.resolve_line_targets(None, line)
        } else if arg.chars().all(|c| c.is_ascii_digit() || c == '-') && arg.starts_with('-') {
            Err(format!("invalid line number `{arg}`"))
        } else {
            self.resolve_func_target(arg)
        };
        let targets = match targets {
            Ok(t) => t,
            Err(msg) => {
                writeln!(out, "cannot set breakpoint: {msg}")?;
                return Ok(());
            }
        };
        let mut parts = Vec::with_capacity(targets.len());
        for &(func, pc) in &targets {
            let fname = self.func_name(func);
            if let Some((file, line, _)) = self.lookup_line(func, pc) {
                parts.push(format!("{fname} ({file}:{line})"));
            } else {
                parts.push(format!("{fname} (inst {pc})"));
            }
        }
        let desc = parts.join(", ");
        let id = self.next_bp_id;
        self.next_bp_id = id.saturating_add(1);
        self.breakpoints.push(BukeBreakpoint { id, targets });
        writeln!(out, "breakpoint {id} at {desc}")
    }

    fn cmd_delete(&mut self, arg: &str, out: &mut dyn Write) -> IoResult<()> {
        let arg = arg.trim();
        if arg.is_empty() {
            writeln!(out, "usage: delete <id>")?;
            return Ok(());
        }
        let Ok(id) = arg.parse::<u32>() else {
            writeln!(out, "invalid breakpoint number: {arg}")?;
            return Ok(());
        };
        if let Some(pos) = self.breakpoints.iter().position(|b| b.id == id) {
            self.breakpoints.remove(pos);
            writeln!(out, "deleted breakpoint {id}")?;
        } else {
            writeln!(out, "no breakpoint {id}")?;
        }
        Ok(())
    }

    fn cmd_bt(&self, arg: &str, out: &mut dyn Write) -> IoResult<()> {
        let include_synthetic = match arg.trim() {
            "" => false,
            "all" | "--all" => true,
            _ => {
                writeln!(out, "usage: bt [all]")?;
                return Ok(());
            }
        };
        let Some((seq, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let frames = self.display_frames(fiber, include_synthetic);
        if frames.is_empty() {
            let all = self.display_frames(fiber, true);
            if all.is_empty() {
                writeln!(out, "no backtrace available for task {seq}")?;
            } else {
                writeln!(out, "no user frames (use 'bt all' to show synthetic frames)")?;
            }
            return Ok(());
        }
        for (i, df) in frames.iter().enumerate() {
            let marker = if i == self.selected_frame { "*" } else { " " };
            let tag = if df.synthetic { " [synthetic]" } else { "" };
            if let Some((file, line, col)) = self.lookup_line(df.func, df.query_pc) {
                writeln!(out, "{marker} #{i}  {}{tag} at {file}:{line}:{col}", df.name)?;
            } else {
                writeln!(out, "{marker} #{i}  {}{tag} (inst {})", df.name, df.query_pc)?;
            }
        }
        Ok(())
    }

    fn cmd_frame(&mut self, arg: &str, out: &mut dyn Write) -> IoResult<()> {
        let Some((_, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let trimmed = arg.trim();
        if !trimmed.is_empty() {
            let Ok(idx) = trimmed.parse::<usize>() else {
                writeln!(out, "invalid frame index: {trimmed}")?;
                return Ok(());
            };
            let user_frames = self.display_frames(fiber, false);
            let avail = if user_frames.is_empty() { self.display_frames(fiber, true).len() } else { user_frames.len() };
            if idx >= avail {
                writeln!(out, "frame #{idx} out of range (0..{avail})")?;
                return Ok(());
            }
            self.selected_frame = idx;
        }
        self.print_selected_location(out)
    }

    fn cmd_locals(&self, env: &BukeEnv<H>, out: &mut dyn Write) -> IoResult<()> {
        let Some((_, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let Some(frames) = self.inst.fiber_frames(fiber) else {
            writeln!(out, "no frames available")?;
            return Ok(());
        };
        let Some((df, fv)) = self.resolve_selected_frame(fiber, &frames) else {
            writeln!(out, "no frame available")?;
            return Ok(());
        };
        let globals = self.collect_globals();
        let entries = inspect_frame_locals(fv, df.query_pc, &globals, env.meta(), self.debug_info(), env.heap());
        if entries.is_empty() {
            writeln!(out, "no locals")?;
            return Ok(());
        }
        for (name, val) in entries {
            writeln!(out, "{name}: {}", format_inspected_value(&val))?;
        }
        Ok(())
    }

    fn cmd_print(&self, arg: &str, env: &BukeEnv<H>, out: &mut dyn Write) -> IoResult<()> {
        let expr = arg.trim();
        if expr.is_empty() {
            writeln!(out, "usage: print <name>")?;
            return Ok(());
        }
        match self.lookup_selected(expr, env) {
            Ok(LookupResult::Found(val)) => writeln!(out, "{expr}: {}", format_inspected_value(&val)),
            Ok(LookupResult::Unavailable(val)) => writeln!(out, "{expr}: {}", format_inspected_value(&val)),
            Ok(LookupResult::NotFound) => writeln!(out, "no variable `{expr}` in current frame"),
            Err(msg) => writeln!(out, "{msg}"),
        }
    }

    fn cmd_buke_inspect(&self, arg: &str, env: &BukeEnv<H>, out: &mut dyn Write) -> IoResult<()> {
        let expr = arg.trim();
        if expr.is_empty() {
            writeln!(out, "usage: buke_inspect <name>")?;
            return Ok(());
        }
        match self.lookup_selected(expr, env) {
            Ok(LookupResult::Found(val) | LookupResult::Unavailable(val)) => {
                writeln!(out, "{}", format_inspected_tree(expr, &val))
            }
            Ok(LookupResult::NotFound) => writeln!(out, "no variable `{expr}` in current frame"),
            Err(msg) => writeln!(out, "{msg}"),
        }
    }

    fn lookup_selected(&self, expr: &str, env: &BukeEnv<H>) -> Result<LookupResult, &'static str> {
        let Some((_, fiber)) = self.selected_fiber() else {
            return Err("no task selected");
        };
        let Some(frames) = self.inst.fiber_frames(fiber) else {
            return Err("no frames available");
        };
        let Some((df, fv)) = self.resolve_selected_frame(fiber, &frames) else {
            return Err("no frame available");
        };
        let globals = self.collect_globals();
        Ok(lookup_path_in_frame(expr, fv, df.query_pc, &globals, env.meta(), self.debug_info(), env.heap()))
    }

    fn cmd_tasks(&self, env: &BukeEnv<H>, out: &mut dyn Write) -> IoResult<()> {
        if self.task_records.is_empty() && env.tasks().queued_count() == 0 && env.tasks().ready_count() == 0 {
            writeln!(out, "no tasks")?;
            return Ok(());
        }
        let now = env.clock_start().elapsed().as_secs_f64();
        let mut ready_fibers = 0usize;
        for rec in self.task_records.values() {
            let marker = if self.selected_task == Some(rec.seq) { "*" } else { " " };
            let role = if rec.is_main { " (main)" } else { "" };
            let state = match rec.status {
                TaskPhase::Active => "active".to_string(),
                TaskPhase::Ready { deferred: true, .. } => {
                    ready_fibers = ready_fibers.saturating_add(1);
                    "ready (deferred)".to_string()
                }
                TaskPhase::Ready { deferred: false, .. } => {
                    ready_fibers = ready_fibers.saturating_add(1);
                    "ready".to_string()
                }
                TaskPhase::Waiting { wake, deferred } => {
                    let def = if deferred { ", deferred" } else { "" };
                    match wake {
                        Wake::Frame(tick) => format!("waiting (frame >= {tick}{def})"),
                        Wake::Time { deadline, .. } => {
                            let rem = (deadline - now).max(0.0);
                            format!("waiting (time +{rem:.3}s{def})")
                        }
                    }
                }
            };
            let loc = self
                .display_frames(rec.fiber, false)
                .into_iter()
                .next()
                .or_else(|| self.display_frames(rec.fiber, true).into_iter().next())
                .map_or_else(String::new, |df| match self.lookup_line(df.func, df.query_pc) {
                    Some((file, line, col)) => format!(" at {} ({file}:{line}:{col})", df.name),
                    None => format!(" at {} (inst {})", df.name, df.query_pc),
                });
            writeln!(out, "{marker} #{}{role}  {state}{loc}", rec.seq)?;
        }
        let ready_spawns = env.tasks().ready_count().saturating_sub(ready_fibers);
        let unstarted = env.tasks().queued_count().saturating_add(ready_spawns);
        if unstarted > 0 {
            writeln!(out, "  (+{unstarted} queued spawn(s) not yet started)")?;
        }
        if env.tasks().staged_count() > 0 {
            writeln!(out, "  (+{} staged spawn(s))", env.tasks().staged_count())?;
        }
        Ok(())
    }

    fn cmd_task(&mut self, arg: &str, out: &mut dyn Write) -> IoResult<()> {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            match self.selected_task {
                Some(seq) => writeln!(out, "selected task #{seq}")?,
                None => writeln!(out, "no task selected")?,
            }
            return Ok(());
        }
        let Ok(seq) = trimmed.parse::<u64>() else {
            writeln!(out, "invalid task id: {trimmed}")?;
            return Ok(());
        };
        if !self.task_records.contains_key(&seq) {
            writeln!(out, "no task {seq}")?;
            return Ok(());
        }
        self.selected_task = Some(seq);
        self.selected_frame = 0;
        self.print_selected_location(out)
    }

    fn cmd_list(&mut self, out: &mut dyn Write) -> IoResult<()> {
        let Some((_, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let loc_info = self.inst.fiber_frames(fiber).and_then(|frames| {
            let (df, _) = self.resolve_selected_frame(fiber, &frames)?;
            Some((df.func, df.query_pc))
        });
        let Some((func, pc)) = loc_info else {
            writeln!(out, "program not paused")?;
            return Ok(());
        };
        if let Some((file, cur_line, _)) = self.lookup_line(func, pc) {
            if let Some(src) = self.read_source_text(&file) {
                let lines: Vec<&str> = src.lines().collect();
                if !lines.is_empty() {
                    let cur = to_usize(cur_line);
                    let start = cur.saturating_sub(2).max(1);
                    let end = start.saturating_add(4).min(lines.len());
                    let start = if end.saturating_sub(start) < 4 && start > 1 { end.saturating_sub(4).max(1) } else { start };
                    for (ln, text) in lines.iter().enumerate().take(end).skip(start.saturating_sub(1)) {
                        let ln = ln.saturating_add(1);
                        let marker = if ln == cur { ">" } else { " " };
                        writeln!(out, "{marker} {ln:>4} | {text}")?;
                    }
                    return Ok(());
                }
            }
        }
        writeln!(out, "{}", self.disasm_inst(func, pc))
    }

    fn cmd_regs(&self, out: &mut dyn Write) -> IoResult<()> {
        let Some((_, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let Some(frames) = self.inst.fiber_frames(fiber) else {
            writeln!(out, "no registers available")?;
            return Ok(());
        };
        let Some((df, fv)) = self.resolve_selected_frame(fiber, &frames) else {
            writeln!(out, "no registers available")?;
            return Ok(());
        };
        let names = &self.prog.compiled.module.data().names.regs;
        for (i, &val) in fv.regs.iter().enumerate() {
            let reg_name = names.iter().find(|(f, r, _)| *f == df.func && u32::try_from(i) == Ok(*r)).map(|(_, _, n)| n.as_str());
            if let Some(name) = reg_name {
                writeln!(out, "r{i} ({name}) = {val} (0x{val:x})")?;
            } else {
                writeln!(out, "r{i} = {val} (0x{val:x})")?;
            }
        }
        Ok(())
    }

    fn cmd_mem(&self, args: &[&str], out: &mut dyn Write) -> IoResult<()> {
        let [addr_arg, len_arg] = args else {
            writeln!(out, "usage: mem <addr> <len>")?;
            return Ok(());
        };
        let Some(addr) = parse_u64(addr_arg) else {
            writeln!(out, "invalid address: {addr_arg}")?;
            return Ok(());
        };
        let Some(len) = parse_u64(len_arg) else {
            writeln!(out, "invalid length: {len_arg}")?;
            return Ok(());
        };
        if len == 0 {
            return Ok(());
        }
        let Some(len) = usize::try_from(len).ok().filter(|_| len <= MAX_DUMP) else {
            writeln!(out, "length too large: {len}")?;
            return Ok(());
        };
        let mut buf = vec![0u8; len];
        if self.inst.memory().read(addr, &mut buf).is_err() {
            writeln!(out, "error: out of bounds memory access")?;
            return Ok(());
        }
        let mut line_addr = addr;
        for chunk in buf.chunks(16) {
            let mut hex_parts = Vec::with_capacity(chunk.len());
            let mut ascii_part = String::with_capacity(chunk.len());
            for &b in chunk {
                hex_parts.push(format!("{b:02x}"));
                ascii_part.push(if (0x20..=0x7e).contains(&b) { char::from(b) } else { '.' });
            }
            writeln!(out, "{line_addr:08x}  {:<47}  |{ascii_part}|", hex_parts.join(" "))?;
            line_addr = line_addr.saturating_add(16);
        }
        Ok(())
    }

    fn print_selected_location(&self, out: &mut dyn Write) -> IoResult<()> {
        let Some((seq, fiber)) = self.selected_fiber() else {
            writeln!(out, "no task selected")?;
            return Ok(());
        };
        let Some(frames) = self.inst.fiber_frames(fiber) else {
            writeln!(out, "task #{seq} has no frames")?;
            return Ok(());
        };
        let Some((df, _)) = self.resolve_selected_frame(fiber, &frames) else {
            writeln!(out, "task #{seq} has no frames")?;
            return Ok(());
        };
        let tag = if df.synthetic { " [synthetic]" } else { "" };
        if let Some((file, line, col)) = self.lookup_line(df.func, df.query_pc) {
            writeln!(out, "{}{tag} at {file}:{line}:{col}", df.name)?;
            if let Some(src) = self.source_cache.get(&file).and_then(Option::as_deref) {
                if let Some(text) = to_usize(line).checked_sub(1).and_then(|idx| src.lines().nth(idx)) {
                    writeln!(out, "  {line:>4} | {}", text.trim_end())?;
                    return Ok(());
                }
            }
        } else {
            writeln!(out, "{}{tag} at inst {}", df.name, df.query_pc)?;
        }
        writeln!(out, "    {}", self.disasm_inst(df.func, df.query_pc))
    }

    fn print_ended(&self, out: &mut dyn Write) -> IoResult<()> {
        match &self.outcome {
            Some(o) if o.error.is_some() => {
                if let Some(err) = &o.error {
                    writeln!(out, "{err}")?;
                }
            }
            Some(o) => writeln!(out, "program finished: {}", o.exit_code)?,
            None => writeln!(out, "program finished")?,
        }
        Ok(())
    }

    fn disasm_inst(&self, func: u32, inst_idx: u32) -> String {
        let data = self.prog.compiled.module.data();
        let nimports = data.imports.len();
        let Some(f_idx) = to_usize(func).checked_sub(nimports) else {
            return self.func_name(func);
        };
        let Some(f) = data.functions.get(f_idx) else {
            return format!("inst {inst_idx}");
        };
        let Some(inst) = f.code.get(to_usize(inst_idx)) else {
            return format!("inst {inst_idx}");
        };
        if inst.op == Op::Call {
            return format!("call {}, r{}", self.func_name(inst.a), inst.b);
        }
        let m = inst.op.name();
        match inst.op.shape() {
            Shape::None => m.to_string(),
            Shape::D => format!("{m} r{}", inst.a),
            Shape::DA => format!("{m} r{}, r{}", inst.a, inst.b),
            Shape::DAB | Shape::ABC => format!("{m} r{}, r{}, r{}", inst.a, inst.b, inst.c),
            Shape::ConstI32 => format!("{m} r{}, {}", inst.a, inst.b.cast_signed()),
            Shape::ConstI64 => format!("{m} r{}, {}", inst.a, inst.const_i64_value().cast_signed()),
            Shape::ConstF32 => format!("{m} r{}, {:?}", inst.a, f32::from_bits(inst.b)),
            Shape::ConstF64 => format!("{m} r{}, {:?}", inst.a, f64::from_bits(inst.const_i64_value())),
            Shape::Select => {
                let (ra, rb) = inst.select_regs();
                format!("{m} r{}, r{}, r{ra}, r{rb}", inst.a, inst.b)
            }
            Shape::Load | Shape::Store => format!("{m} r{}, r{}, {}", inst.a, inst.b, inst.c),
            Shape::GlobalGet => format!("{m} r{}, g{}", inst.a, inst.b),
            Shape::GlobalSet => format!("{m} g{}, r{}", inst.a, inst.b),
            Shape::Jmp => format!("{m} {}", inst.a),
            Shape::Br => format!("{m} r{}, {}", inst.a, inst.b),
            Shape::BrTable => format!("{m} r{}, br_table_{}", inst.a, inst.b),
            Shape::Call => format!("{m} {}, r{}", self.func_name(inst.a), inst.b),
            Shape::CallIndirect => format!("{m} type_{}, r{}, r{}", inst.a, inst.b, inst.c),
            Shape::Ret => {
                if data.func_type(func).is_none_or(|t| t.results.is_empty()) {
                    "ret".to_string()
                } else {
                    format!("{m} r{}", inst.a)
                }
            }
        }
    }

    fn cmd_help(out: &mut dyn Write) -> IoResult<()> {
        writeln!(out, "Available commands:")?;
        writeln!(out, "  break, b <LINE|FILE:LINE|FUNC>  Set a breakpoint on executable statement starts")?;
        writeln!(out, "  delete, d <N>                   Delete breakpoint N")?;
        writeln!(out, "  continue, c                     Run until breakpoint, end, trap or budget limit")?;
        writeln!(out, "  step, s                         Step to next user statement, entering calls")?;
        writeln!(out, "  next, n                         Step to next user statement at same or shallower depth")?;
        writeln!(out, "  finish, fin                     Run until the selected activation returns")?;
        writeln!(out, "  stepi, si                       Execute one VM instruction")?;
        writeln!(out, "  bt [all]                        Print backtrace (synthetic/prelude hidden by default)")?;
        writeln!(out, "  frame, f [N]                    Show or select activation N")?;
        writeln!(out, "  locals                          Show live locals and captures in selected frame")?;
        writeln!(out, "  print, p <NAME>                 Show typed value of local, capture or global")?;
        writeln!(out, "  buke_inspect <NAME>             Inspect object or nested value (bounded read-only)")?;
        writeln!(out, "  tasks                           List active, ready and waiting tasks")?;
        writeln!(out, "  task [N]                        Show or select task N for inspection")?;
        writeln!(out, "  list, l                         Show source lines around selected frame")?;
        writeln!(out, "  where, w                        Show selected location")?;
        writeln!(out, "  regs                            Show raw registers of selected frame")?;
        writeln!(out, "  mem <ADDR> <LEN>                Hex dump linear memory")?;
        writeln!(out, "  quit, q                         Exit debugger")?;
        writeln!(out, "  help, h                         Show this help")?;
        Ok(())
    }
}
