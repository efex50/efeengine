//! Ready-made consent view backed by the host-only Rust consent API.

mod dialog;
mod labels;
#[cfg(test)]
mod tests;

use efeengine_core::input::{GamepadButton, KeyCode};
use efeengine_core::mods::consent_request::{Choice, ConsentChoice, ConsentRequest, NativeRiskAccepted};
use efeengine_core::prelude::*;

use crate::{Layer, UiTree, UiView, UiViews, view::changed};

pub use labels::{ConsentLabels, TextKey};

const VIEW: &str = "mod_consent";

/// Result of a single consent screen opening.
pub struct ConsentReply {
    /// The same request passed to the screen.
    pub request: ConsentRequest,
    /// The selected choice. Closing the screen leaves this empty.
    pub choice: Option<Choice>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Select(ConsentChoice),
    Cancel,
    Back,
    Confirm,
}

#[derive(Clone, Copy)]
struct Msg {
    generation: u64,
    action: Action,
}

struct Open {
    request: ConsentRequest,
    actions: Vec<Action>,
    cursor: usize,
    detail: usize,
    warning: bool,
    released: bool,
}

/// Game-owned screen state. Poll [Self::take_reply] and answer against freshly read bytes.
#[derive(Default)]
pub struct ModConsent {
    /// Override any labels before opening the screen.
    pub labels: ConsentLabels,
    open: Option<Open>,
    reply: Option<ConsentReply>,
    generation: u64,
}

impl ModConsent {
    /// Opens a request. A previous opening must be finished and its reply consumed first.
    pub fn open(&mut self, request: ConsentRequest) -> Result<(), Box<ConsentRequest>> {
        if self.open.is_some() || self.reply.is_some() {
            return Err(Box::new(request));
        }
        let mut actions: Vec<_> = request
            .view()
            .options
            .iter()
            .filter(|option| option.unavailable.is_none())
            .map(|option| Action::Select(option.choice))
            .collect();
        actions.push(Action::Cancel);
        self.generation = self.generation.wrapping_add(1);
        self.open = Some(Open { request, actions, cursor: 0, detail: 0, warning: false, released: false });
        Ok(())
    }

    /// Closes the current request with no decision.
    pub fn close(&mut self) {
        self.finish(None);
    }

    /// Consumes the result once.
    pub fn take_reply(&mut self) -> Option<ConsentReply> {
        self.reply.take()
    }

    fn finish(&mut self, choice: Option<Choice>) {
        if let Some(open) = self.open.take() {
            self.reply = Some(ConsentReply { request: open.request, choice });
        }
    }

    fn act(&mut self, action: Action) {
        let Some(open) = self.open.as_mut() else { return };
        if !open.actions.contains(&action) && action != Action::Cancel {
            return;
        }
        match action {
            Action::Cancel => self.close(),
            Action::Select(ConsentChoice::Deny) => self.finish(Some(Choice::Deny)),
            Action::Select(ConsentChoice::RunScript) => self.finish(Some(Choice::Script)),
            Action::Select(ConsentChoice::RunFallback) => self.finish(Some(Choice::Fallback)),
            Action::Select(ConsentChoice::AllowNative) => {
                self.generation = self.generation.wrapping_add(1);
                open.warning = true;
                open.released = false;
                open.cursor = 0;
                open.actions = vec![Action::Back, Action::Confirm];
            }
            Action::Back => {
                let request = self.open.take().expect("open checked above").request;
                let _ = self.open(request);
            }
            Action::Confirm if open.released => self.finish(Some(Choice::Native(NativeRiskAccepted::player_confirmed()))),
            Action::Confirm => {}
        }
    }

    fn input(&mut self, cancel: bool, direction: i32, pressed: bool, held: bool) {
        if cancel {
            self.close();
            return;
        }
        let Some(open) = self.open.as_mut() else { return };
        if !held {
            open.released = true;
        }
        if direction != 0 {
            open.cursor = (open.cursor as i32 + direction).rem_euclid(open.actions.len() as i32) as usize;
        }
        if pressed && open.released {
            let action = open.actions[open.cursor];
            self.act(action);
        }
    }
}

fn update(cx: &mut Ctx) {
    let pending = cx.resources.get::<ModConsent>().and_then(|screen| screen.open.as_ref().map(|open| (screen.generation, !open.released)));
    if let Some((generation, needs_release)) = pending {
        let any = |button| cx.gamepads.pads().any(|pad| pad.just_pressed(button));
        let keys = cx.input;
        let cancel = keys.just_pressed(KeyCode::Escape) || any(GamepadButton::East);
        let direction = i32::from(keys.just_pressed(KeyCode::Right) || any(GamepadButton::DPadRight))
            - i32::from(keys.just_pressed(KeyCode::Left) || any(GamepadButton::DPadLeft));
        let scroll = i32::from(keys.just_pressed(KeyCode::Down) || any(GamepadButton::DPadDown))
            - i32::from(keys.just_pressed(KeyCode::Up) || any(GamepadButton::DPadUp));
        if scroll != 0 && !cancel {
            scroll_detail(cx.resources, scroll);
        }
        let activate = keys.just_pressed(KeyCode::Enter) || any(GamepadButton::South);
        let held =
            keys.pressed(KeyCode::Enter) || keys.pressed(KeyCode::Space) || cx.gamepads.pads().any(|pad| pad.pressed(GamepadButton::South));
        let action = cx.events::<Msg>().iter().find(|msg| msg.generation == generation).map(|msg| msg.action);
        if cancel || direction != 0 || activate || action.is_some() || (needs_release && !held) {
            let screen = cx.resources.get_mut::<ModConsent>().expect("screen exists");
            screen.input(cancel, direction, activate && action.is_none(), held);
            if !cancel
                && let Some(action) = action
                && (action != Action::Confirm || !held)
            {
                screen.act(action);
            }
        }
    }
    let shown = cx.resources.get::<ModConsent>().is_some_and(|s| s.open.is_some());
    if cx.resources.get::<UiViews>().is_some_and(|v| v.is_enabled(VIEW) != shown)
        && let Some(views) = cx.resources.get_mut::<UiViews>()
    {
        views.set_enabled(VIEW, shown);
    }
}

fn scroll_detail(resources: &mut efeengine_core::ecs::Resources, direction: i32) {
    let Some(tree) = resources.get::<UiTree>() else { return };
    let Some(body) = tree.find("mod_consent/details/body") else { return };
    let count = tree.children(body).len();
    if count == 0 {
        return;
    }
    drop(tree);
    let Some(screen) = resources.get_mut::<ModConsent>() else { return };
    let Some(open) = screen.open.as_mut() else { return };
    open.detail = open.detail.saturating_add_signed(direction as isize).min(count - 1);
    let detail = open.detail;
    if let Some(tree) = resources.get_mut::<UiTree>()
        && let Some(&row) = tree.children(body).get(detail)
    {
        tree.scroll_into_view(row);
    }
}

/// Installs a modal consent screen. Add [crate::UiPlugin] first.
pub struct ModConsentPlugin;

impl Plugin for ModConsentPlugin {
    fn dependencies(&self) -> &[&'static str] {
        &["efeengine-ui"]
    }

    fn build(&self, engine: &mut Engine) {
        engine.insert_resource(ModConsent::default());
        engine.add_system(Stage::Update, update).name("mod_consent");
        engine
            .add_plugin(UiView::new(VIEW, dialog::view).layer(Layer::fill(1000).modal()).enabled(false).when(changed::<ModConsent>()))
            .expect("consent view");
    }
}
