use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, KeyCode, Modifiers, MouseButton, NamedKey};
use efeengine_ui::*;

/// Window size, logical and physical px.
pub const SIZE: (u32, u32) = (640, 480);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    #[cfg(feature = "fallback")]
    Fallback,
    #[cfg(feature = "iced")]
    Iced,
}

/// `both!(scenario)`: a test per compiled-in backend of `fn scenario(Kind)`.
macro_rules! both {
    ($name:ident) => {
        mod $name {
            #[cfg(feature = "fallback")]
            #[test]
            fn fallback() {
                super::$name($crate::harness::Kind::Fallback);
            }

            #[cfg(feature = "iced")]
            #[test]
            #[ignore = "needs a GPU (wgpu adapter)"]
            fn iced() {
                super::$name($crate::harness::Kind::Iced);
            }
        }
    };
}
pub(crate) use both;

/// One backend driven like the plugin does it: input events in, signals out, value changes
/// written back into the tree.
pub struct H {
    pub tree: UiTree,
    be: Box<dyn UiBackend>,
    cx: UiBackendCx,
    /// The signals since the last [`H::take`].
    log: Vec<UiSignal>,
    /// The iced backend ignores input without a device; it also has to draw between events.
    #[cfg(feature = "iced")]
    gpu: Option<efeengine_core::render::OffscreenGpu>,
}

impl H {
    pub fn new(kind: Kind, build: impl FnOnce(&mut UiTree)) -> H {
        let mut tree = UiTree::new();
        build(&mut tree);
        let mut cx = UiBackendCx::new((SIZE.0 as f32, SIZE.1 as f32), 1.0);
        let be: Box<dyn UiBackend> = match kind {
            #[cfg(feature = "fallback")]
            Kind::Fallback => Box::new(efeengine_ui::fallback::FallbackBackend::new()),
            #[cfg(feature = "iced")]
            Kind::Iced => Box::new(efeengine_ui::native::IcedBackend::new()),
        };
        let mut h = H {
            tree,
            be,
            cx: cx.clone(),
            log: Vec::new(),
            #[cfg(feature = "iced")]
            gpu: None,
        };
        h.be.init(&mut cx);
        #[cfg(feature = "iced")]
        if kind == Kind::Iced {
            let gpu = efeengine_core::render::OffscreenGpu::new(SIZE).expect("a GPU adapter");
            h.be.gpu_init(&gpu.gpu());
            h.gpu = Some(gpu);
        }
        h.sync();
        h
    }

    fn frame(&mut self) {
        #[cfg(feature = "iced")]
        if let Some(off) = &self.gpu {
            self.be.render(&off.gpu(), off.view());
        }
        let mut out = Vec::new();
        self.be.drain_signals(&mut out);
        for s in &out {
            if let UiSignalKind::Changed(v) = &s.kind {
                let _ = self.tree.write_back(s.widget, v.clone());
            }
        }
        self.log.extend(out);
    }

    /// Hands the tree's journal to the backend.
    pub fn sync(&mut self) {
        let changes = self.tree.take_changes();
        let theme = self.tree.theme().clone();
        if !changes.is_empty() {
            self.be.sync(&self.tree, &changes, &theme, &mut self.cx);
        }
        self.frame();
    }

    /// Whether the UI kept the event from the game.
    pub fn send(&mut self, kind: InputEventKind) -> bool {
        let f = self.be.input(&InputEvent::new(kind));
        self.frame();
        f == Filter::Captured
    }

    /// Press and release; whether both were captured.
    pub fn key_with(&mut self, key: Key, code: KeyCode, mods: Modifiers) -> (bool, bool) {
        let down = self.send(InputEventKind::key(code, key.clone(), ElementState::Pressed, false, mods));
        (down, self.send(InputEventKind::key(code, key, ElementState::Released, false, mods)))
    }

    pub fn named(&mut self, key: NamedKey) -> (bool, bool) {
        let code = match key {
            NamedKey::Tab => KeyCode::Tab,
            NamedKey::Enter => KeyCode::Enter,
            NamedKey::Space => KeyCode::Space,
            NamedKey::Escape => KeyCode::Escape,
            NamedKey::Home => KeyCode::Home,
            NamedKey::End => KeyCode::End,
            NamedKey::ArrowLeft => KeyCode::Left,
            NamedKey::ArrowRight => KeyCode::Right,
            NamedKey::ArrowUp => KeyCode::Up,
            NamedKey::ArrowDown => KeyCode::Down,
            NamedKey::Backspace => KeyCode::Backspace,
            _ => KeyCode::A,
        };
        self.key_with(Key::Named(key), code, Modifiers::NONE)
    }

    pub fn tab(&mut self) {
        self.named(NamedKey::Tab);
    }

    pub fn shift_tab(&mut self) {
        self.key_with(Key::Named(NamedKey::Tab), KeyCode::Tab, Modifiers::LSHIFT);
    }

    pub fn click_at(&mut self, x: f32, y: f32) {
        self.send(InputEventKind::MouseMotion { pos: (x, y), delta: (0.0, 0.0) });
        for state in [ElementState::Pressed, ElementState::Released] {
            self.send(InputEventKind::MouseButton { button: MouseButton::Left, state, pos: (x, y) });
        }
    }

    pub fn captures_keyboard(&self) -> bool {
        self.be.capture().keyboard
    }

    pub fn text_input(&mut self) -> Option<Option<TextInputArea>> {
        self.be.take_text_input()
    }

    /// The signals since the last call, as `(widget key, kind)`.
    pub fn take(&mut self) -> Vec<(String, UiSignalKind)> {
        let name = |s: &UiSignal| {
            let key = self.tree.get(s.widget).and_then(|n| n.key());
            key.unwrap_or("?").to_string()
        };
        let out = self.log.iter().map(|s| (name(s), s.kind.clone())).collect();
        self.log.clear();
        out
    }
}
