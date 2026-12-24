//! World, resources, textures, time and input access.

use super::*;

impl Engine {
    pub fn world(&self) -> &hecs::World {
        &self.state.world
    }

    /// The world's current change tick (see `docs/THREADING.md`, "Change ticks").
    pub fn change_tick(&self) -> hecs::Tick {
        self.state.world.change_tick()
    }

    /// Record add/change ticks for component `T` (forwards to the world). Change filters on an
    /// untracked component match everything. `Transform` and `GlobalTransform` are tracked.
    pub fn track_changes<T: hecs::Component>(&mut self) -> &mut Self {
        self.state.world.track_changes::<T>();
        self
    }

    pub fn world_mut(&mut self) -> &mut hecs::World {
        &mut self.state.world
    }

    /// Register event type `T` (it is also registered on first send).
    pub fn add_event<T: Send + Sync + 'static>(&mut self) -> &mut Self {
        self.events.register::<T>();
        self
    }

    pub fn insert_resource<T: Send + Sync + 'static>(&mut self, value: T) -> &mut Self {
        let tick = self.state.world.increment_change_tick();
        self.state.resources.set_tick(tick);
        self.state.resources.insert(value);
        self
    }

    pub fn resources(&self) -> &Resources {
        &self.state.resources
    }

    /// Exclusive access to the resources. Advances the world's change tick (like applying
    /// commands does), so writes through it are newer than any tick saved before the call.
    pub fn resources_mut(&mut self) -> &mut Resources {
        let tick = self.state.world.increment_change_tick();
        self.state.resources.set_tick(tick);
        &mut self.state.resources
    }

    /// Whether resource `T` was inserted or changed after `since` (e.g. a tick saved from
    /// [`change_tick`](Self::change_tick) earlier); `false` if missing.
    pub fn res_changed<T: Send + Sync + 'static>(&self, since: hecs::Tick) -> bool {
        self.state.resources.is_changed::<T>(since, self.state.world.change_tick())
    }

    #[cfg(feature = "client")]
    /// The texture store. Changes made here reach the renderer through `RenderFrame::textures`.
    pub fn textures(&self) -> Res<'_, Textures> {
        self.state.resources.get::<Textures>().expect("Textures resource")
    }

    #[cfg(feature = "client")]
    pub fn textures_mut(&mut self) -> &mut Textures {
        self.state.resources.get_mut::<Textures>().expect("Textures resource")
    }

    #[cfg(feature = "client")]
    /// The last built [`RenderFrame`] (rebuilt every frame in `Stage::RenderExtract`).
    pub fn render_frame(&self) -> Res<'_, RenderFrame> {
        self.state.resources.get::<RenderFrame>().expect("RenderFrame resource")
    }

    pub fn time(&self) -> &Time {
        &self.state.time
    }

    pub fn input(&self) -> &InputState {
        &self.state.input
    }

    pub fn gamepads(&self) -> &GamepadState {
        &self.state.gamepads
    }

    /// A sender for this engine's own message queue.
    pub fn sender(&self) -> flume::Sender<Message> {
        self.msg_tx.clone()
    }

    /// Queue an input event for the next frame (tests, headless mode).
    pub fn inject(&mut self, ev: InputEvent) {
        self.windows.inject(ev);
    }

    /// `false` once a shutdown was requested (kill, quit, close request). A paused engine
    /// is still running in this sense.
    pub fn is_running(&self) -> bool {
        !matches!(self.lifecycle, Lifecycle::ShuttingDown | Lifecycle::Terminated)
    }

    /// `true` while paused by `Message::Stop`.
    pub fn is_paused(&self) -> bool {
        self.lifecycle == Lifecycle::Paused
    }

    pub fn lifecycle(&self) -> Lifecycle {
        self.lifecycle
    }

    /// Add an [`InputFilter`]: asked about every raw input event (also in headless mode and for
    /// injected events) before `InputState::apply`, in add order; any `Captured` marks the
    /// event (`InputEvent::captured`).
    pub fn add_input_filter(&mut self, f: impl InputFilter) -> &mut Self {
        self.input_filters.push(Box::new(f));
        self
    }
}
