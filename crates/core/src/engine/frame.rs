//! The frame function and stage execution.

use super::*;

impl Engine {
    /// Run every system of `stage` once, then apply the commands they queued.
    pub(super) fn run_stage(&mut self, stage: Stage) {
        {
            let Engine { schedule, state, events, commands, exec, .. } = self;
            let EngineState { world, types, windows, input, gamepads, time, resources, scripting } = state;
            let mut cx = Ctx::new(world, &*types, resources, &*time, &*input, &*gamepads, &*windows, commands, scripting, events, exec);
            schedule.run(stage, &mut cx, exec);
        }
        self.apply_commands();
        self.flush_script_logs();
    }

    pub(super) fn run_fixed_step(&mut self) {
        self.state.time.set_in_fixed(true);
        self.run_stage(Stage::FixedUpdate);
        self.state.time.set_in_fixed(false);
    }

    /// The one shared frame function: runs one full frame at time `now_secs`
    /// (seconds, any monotonic origin). Frame order: `docs/design-io-and-loop.md` section 9.
    ///
    /// The first frame has delta 0, so N frames at `dt == fixed_dt` run N-1 fixed steps.
    /// Kill (from `CloseRequested`, `Message::Kill` or `commands.quit()`) aborts the rest of
    /// the frame (remaining stages and render are skipped), then `Shutdown` runs once;
    /// `Startup` is skipped if the engine is killed before it. After that this is a no-op.
    ///
    /// While paused (`Message::Stop`) a frame only polls window events and handles messages
    /// (so `Start`, `Kill` and close requests still work): no stage runs, nothing renders,
    /// and game time does not advance (the clock is only tracked, so resuming does not see
    /// the paused time as one big delta).
    pub fn frame(&mut self, now_secs: f64) {
        let first = self.lifecycle == Lifecycle::Created;
        if first {
            // The first frame closes API registration (`game_loop` closed it already).
            self.close_api();
            self.lifecycle = Lifecycle::Running;
        }
        if self.lifecycle == Lifecycle::Terminated {
            return;
        }
        let steps = if self.lifecycle == Lifecycle::Paused {
            self.state.time.track(now_secs);
            0
        } else {
            self.state.time.advance(now_secs)
        };
        self.events.update_all();
        // Poll first so input/resize events from this frame are handled this frame.
        self.state.input.begin_frame();
        self.event_buf.clear();
        self.windows.poll_events(&mut self.event_buf);
        let events = std::mem::take(&mut self.event_buf);
        let mut events = events;
        for ev in &mut events {
            let mut captured = false;
            for f in &mut self.input_filters {
                captured |= f.filter(ev) == Filter::Captured;
            }
            ev.captured = captured;
            self.handle_window_event(ev);
            self.state.input.apply(ev);
        }
        self.event_buf = events;
        // Kill aborts the rest of the frame (remaining stages and render are skipped),
        // then Shutdown runs once.
        if self.abort_if_killed() {
            return;
        }
        self.state.gamepads.begin_frame();
        self.windows.poll_gamepads(&mut self.state.gamepads);
        self.drain_messages();
        if self.abort_if_killed() {
            return;
        }

        if first {
            self.run_stage(Stage::Startup);
            if self.abort_if_killed() {
                return;
            }
        }
        if self.lifecycle == Lifecycle::Paused {
            return;
        }
        self.run_stage(Stage::PreUpdate);
        if self.abort_if_killed() {
            return;
        }
        for _ in 0..steps {
            self.run_fixed_step();
            if self.abort_if_killed() {
                return;
            }
        }
        for stage in [Stage::Update, Stage::PostUpdate, Stage::RenderExtract] {
            self.run_stage(stage);
            if self.abort_if_killed() {
                return;
            }
        }

        self.state.world.maybe_check_change_ticks();
        self.state.resources.check_ticks(self.state.world.change_tick());
        #[cfg(feature = "client")]
        self.render_frame_to_surface();
    }

    /// Run `n` frames with a synthetic clock advancing `dt` seconds per frame (continuing
    /// from where the previous `run_frames` stopped), stopping early when the engine is killed.
    /// The first frame ever has delta 0, so N frames at `dt == fixed_dt` give N-1 fixed steps.
    pub fn run_frames(&mut self, n: usize, dt: f64) {
        for _ in 0..n {
            if !self.is_running() {
                break;
            }
            let t = self.clock;
            self.frame(t);
            self.clock = t + dt;
        }
    }

    /// Read the platform clock and run one frame.
    pub fn tick(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        let now = self.start.elapsed().as_secs_f64();
        #[cfg(target_family = "wasm")]
        let now = {
            match web_sys::window().and_then(|w| w.performance()) {
                Some(p) => p.now() / 1000.0,
                None => self.clock + 1.0 / 60.0,
            }
        };
        #[cfg(target_family = "wasm")]
        {
            self.clock = now;
        }
        self.frame(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parrrralel() {
        let t = std::thread::available_parallelism().unwrap();
        let h = std::thread::spawn(|| {});
        println!("{}", t)
    }
}
