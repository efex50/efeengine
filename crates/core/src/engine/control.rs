//! Lifecycle control, messages and command application.

use super::*;

impl Engine {
    /// Ask for a shutdown (no effect once terminated).
    pub(super) fn request_shutdown(&mut self) {
        if self.lifecycle != Lifecycle::Terminated {
            self.lifecycle = Lifecycle::ShuttingDown;
        }
    }

    pub(super) fn set_frame_rate(&mut self, f: f32) {
        self.max_fps = sanitize_fps(f);
    }

    /// Run `Shutdown` (and apply its commands) unless it already ran.
    pub(super) fn shutdown_once(&mut self) {
        if self.lifecycle == Lifecycle::ShuttingDown {
            self.run_stage(Stage::Shutdown);
            self.lifecycle = Lifecycle::Terminated;
        }
    }

    /// If the engine was killed, run `Shutdown` once and return `true`: the caller must
    /// abort the rest of the frame.
    pub(super) fn abort_if_killed(&mut self) -> bool {
        if matches!(self.lifecycle, Lifecycle::ShuttingDown | Lifecycle::Terminated) {
            self.shutdown_once();
            true
        } else {
            false
        }
    }

    /// End the engine's life (loop exit through a failed frame request): request shutdown and
    /// run `Shutdown` once.
    #[cfg(target_family = "wasm")]
    pub(super) fn finish(&mut self) {
        self.request_shutdown();
        self.shutdown_once();
    }

    /// Engine-side handling of control messages (by reference; the message stays readable).
    /// Returns `true` when `Message::Stop` paused a running engine.
    pub(super) fn handle_message(&mut self, msg: &Message) -> bool {
        match msg {
            #[cfg(target_family = "wasm")]
            Message::SetCanvasId(s) => {
                self.windows.set_canvas_id(s.clone());
            }
            Message::Null => (),
            Message::Say(msg) => {
                self.logger.info(msg);
            }
            Message::Stop => {
                if self.lifecycle == Lifecycle::Running {
                    self.lifecycle = Lifecycle::Paused;
                    return true;
                }
            }
            Message::Start => {
                if self.lifecycle == Lifecycle::Paused {
                    self.lifecycle = Lifecycle::Running;
                }
            }
            Message::Kill => {
                self.request_shutdown();
            }
            Message::SetFrameRate(f) => {
                self.set_frame_rate(*f);
            }
            Message::SetThreads(n) => {
                self.set_threads(Threads::Fixed((*n).max(1)));
                let size = crate::thread_pool::global_pool_size();
                self.logger.info(&format!("threads: {}, pool size: {size}", self.threads()));
            }
            Message::ChangeTitle(tit) => {
                self.windows.set_title(WindowId::MAIN, tit.clone());
            }
            Message::Log(log_msg) => {
                self.logger.log(log_msg);
            }
        }
        false
    }

    /// Drain this engine's queue (and the global one when not headless), handle the
    /// control messages and make all of them readable this frame as `Events<Message>`.
    /// Returns `true` if `Message::Stop` paused a running engine during this drain.
    pub(super) fn drain_messages(&mut self) -> bool {
        let mut msgs: Vec<Message> = self.msg_rx.drain().collect();
        if !self.config.headless {
            msgs.extend(recv_messages());
        }
        let mut saw_pause = false;
        for m in &msgs {
            saw_pause |= self.handle_message(m);
        }
        if !msgs.is_empty() {
            self.events.get_mut::<Message>().extend_readable(msgs);
        }
        saw_pause
    }

    /// Apply what systems queued: world changes (in order), then control requests.
    pub(super) fn apply_commands(&mut self) {
        // One tick for everything applied: newer than every system of the stage, so each of
        // them (the one that queued it included) sees it as added/changed on its next run.
        let tick = self.state.world.increment_change_tick();
        self.state.resources.set_tick(tick);
        self.commands.apply(&mut self.state.world, &self.state.types);
        let sched = self.commands.take_sched();
        if !sched.is_empty() {
            self.schedule.apply_ops(sched);
        }
        let cmds: Vec<EngineCommand> = self.commands.drain().collect();
        for c in cmds {
            match c {
                EngineCommand::Quit => self.request_shutdown(),
                EngineCommand::Task(t) => {
                    if let Some(f) = t.take() {
                        f(self);
                    }
                }
                EngineCommand::SetTitle(t) => self.windows.set_title(WindowId::MAIN, t),
                EngineCommand::SetFrameRate(f) => self.set_frame_rate(f),
                // Cursor shape / visibility go to the window the pointer is in; grab and text input to the focused one.
                EngineCommand::SetCursorVisible(v) => {
                    self.windows.set_cursor_visible(self.state.input.pointer_window().unwrap_or(self.state.input.focus_window()), v);
                }
                EngineCommand::SetCursorIcon(i) => {
                    self.windows.set_cursor_icon(self.state.input.pointer_window().unwrap_or(self.state.input.focus_window()), i);
                }
                EngineCommand::SetCursorGrab(g) => self.windows.set_cursor_grab(self.state.input.focus_window(), g),
                EngineCommand::SetFullscreen(on) => self.windows.set_fullscreen(WindowId::MAIN, on),
                EngineCommand::SetTextInput(on) => self.windows.set_text_input(self.state.input.focus_window(), on),
                EngineCommand::SetTextInputArea { x, y, w, h, cursor } => {
                    self.windows.set_text_input_area(self.state.input.focus_window(), x, y, w, h, cursor);
                }
                EngineCommand::CreateWindow { id, desc } => {
                    if let Err(e) = self.open_window(id, desc) {
                        self.logger.error(&format!("create_window: {e}"));
                        // The id was handed out already: tell the game it will never exist.
                        self.windows.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::Closed), 0, id));
                    }
                }
                EngineCommand::CloseWindow(id) => self.close_window(id),
                EngineCommand::SetWindowTitle(id, t) => self.windows.set_title(id, t),
                EngineCommand::SetWindowFullscreen(id, on) => self.windows.set_fullscreen(id, on),
                EngineCommand::LoadScene(scene) => {
                    if let Err(e) = self.load_scene(&scene) {
                        self.logger.error(&format!("load_scene: {e}"));
                    }
                }
                EngineCommand::UnloadScene => self.unload_scene(),
                EngineCommand::ReloadMods => {
                    let report = self.reload_mods();
                    self.log_load_report(&report);
                }
                EngineCommand::UnloadMods => {
                    let report = self.unload_mods();
                    self.logger.info(&format!("mods: {} unloaded, {} could not be unloaded", report.unloaded.len(), report.failed.len()));
                    for id in &report.unloaded {
                        self.logger.info(&format!("mods: unloaded {id}"));
                    }
                    for (id, e) in &report.failed {
                        self.logger.warn(&format!("mods: {id} stays loaded: {e}"));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_fps_rejects_invalid() {
        use super::sanitize_fps;
        assert_eq!(sanitize_fps(30.0), Some(30.0));
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(sanitize_fps(bad), None);
        }
    }
}
