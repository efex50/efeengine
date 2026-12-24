//! The one-line text field. iced's `text_input` draws no IME composition inline and does not say
//! where its caret is, so this is that widget rebuilt on the same iced editor and editor state
//! (keys, mouse, selection and clipboard behave the same), plus the preedit drawn underlined at
//! the caret and the input-method rectangle placed at the caret.

use std::sync::Arc;

use iced_core::text::editor::{self, Editor as _};
use iced_core::text::{self, Paragraph as _, Renderer as _};
use iced_core::widget::operation::Focusable;
use iced_core::widget::{Id, Operation, Tree, tree};
use iced_core::{
    Color, Event, InputMethod, Length, Padding, Pixels, Point, Rectangle, Renderer as _, Shell, Size, Theme, Widget, clipboard,
    input_method, keyboard, layout, mouse, renderer, shell, window,
};
use iced_wgpu::Renderer;
use iced_widget::text_input::{Status, Style};
use unicode_segmentation::UnicodeSegmentation;

type Editor = <Renderer as text::Renderer>::Editor;

const BULLET: char = '\u{2022}';

pub struct Field<'a, M> {
    id: Option<Id>,
    placeholder: &'a str,
    value: &'a str,
    secure: bool,
    /// An IME composition is shown (not in a read-only field).
    composes: bool,
    width: Length,
    padding: Padding,
    size: f32,
    font: iced_core::Font,
    on_input: Option<Box<dyn Fn(String) -> M + 'a>>,
    on_submit: Option<M>,
    style: Box<dyn Fn(Status) -> Style + 'a>,
    last_status: Option<Status>,
}

impl<'a, M> Field<'a, M> {
    pub fn new(placeholder: &'a str, value: &'a str, style: impl Fn(Status) -> Style + 'a) -> Self {
        Self {
            id: None,
            placeholder,
            value,
            secure: false,
            composes: true,
            width: Length::Fill,
            padding: Padding::ZERO,
            size: 16.0,
            font: iced_core::Font::DEFAULT,
            on_input: None,
            on_submit: None,
            style: Box::new(style),
            last_status: None,
        }
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }

    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    pub fn composes(mut self, composes: bool) -> Self {
        self.composes = composes;
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn padding(mut self, padding: Padding) -> Self {
        self.padding = padding;
        self
    }

    pub fn width(mut self, width: Length) -> Self {
        self.width = width;
        self
    }

    pub fn font(mut self, font: iced_core::Font) -> Self {
        self.font = font;
        self
    }

    pub fn on_input(mut self, f: impl Fn(String) -> M + 'a) -> Self {
        self.on_input = Some(Box::new(f));
        self
    }

    pub fn on_submit(mut self, message: M) -> Self {
        self.on_submit = Some(message);
        self
    }
}

struct State {
    editor: Editor,
    /// The bullets shown (and clicked on) instead of a password.
    secure: Option<Editor>,
    focus: editor::State,
    value: String,
    transaction: Option<shell::Tracking>,
    /// The IME composition: drawn at the caret, not part of the value.
    preedit: String,
    /// Nobody placed the caret since the text was set from outside: a keyboard focus starts at
    /// the end, as on the fallback.
    fresh: bool,
}

impl State {
    fn shown(&self) -> &Editor {
        self.secure.as_ref().unwrap_or(&self.editor)
    }

    fn composing(&self) -> bool {
        !self.preedit.is_empty() && self.focus.is_focused()
    }
}

impl Focusable for State {
    fn is_focused(&self) -> bool {
        self.focus.is_focused()
    }

    fn focus(&mut self) {
        if self.fresh && !self.focus.is_focused() {
            let end = |e: &mut Editor| {
                let index = e.line(0).map_or(0, |l| l.text.len());
                e.move_to(editor::Cursor { position: text::Position { line: 0, index }, selection: None });
            };
            end(&mut self.editor);
            if let Some(secure) = &mut self.secure {
                end(secure);
            }
        }
        self.focus.focus();
    }

    fn unfocus(&mut self) {
        self.focus.unfocus();
        self.preedit.clear();
    }
}

fn bullets(text: &str) -> String {
    text.graphemes(true).map(|_| BULLET).collect()
}

/// The text drawn while composing, the byte range of the preedit in it and the field's text
/// width in front of the caret.
struct Composition {
    text: String,
    before: f32,
    after: f32,
    scroll: f32,
}

impl<M> Field<'_, M> {
    fn paragraph(&self, content: &str) -> <Renderer as text::Renderer>::Paragraph {
        <Renderer as text::Renderer>::Paragraph::with_text(text::Text {
            content,
            bounds: Size::INFINITE,
            size: Pixels(self.size),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: iced_core::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::None,
            ellipsis: text::Ellipsis::None,
            hint_factor: None,
        })
    }

    /// The preedit inserted at the caret, scrolled so its end is inside `room`.
    fn composition(&self, state: &State, room: f32) -> Composition {
        let shown = if self.secure { bullets(&state.value) } else { state.value.clone() };
        let caret = state.shown().cursor().position.index.min(shown.len());
        let head = format!("{}{}", &shown[..caret], state.preedit);
        let width = |s: &str| self.paragraph(s).min_width();
        let (before, after) = (width(&shown[..caret]), width(&head));
        let text = head + &shown[caret..];
        Composition { text, before, after, scroll: (after - (room - 2.0).max(1.0)).max(0.0) }
    }

    /// Draws `content` on one line. The renderer keeps the string: a paragraph made here would
    /// be gone before the frame is presented.
    fn fill_line(&self, renderer: &mut Renderer, content: &str, at: Point, color: Color, clip: Rectangle) {
        let text = text::Text {
            content: content.to_string(),
            bounds: Size::INFINITE,
            size: Pixels(self.size),
            line_height: text::LineHeight::default(),
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: iced_core::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::None,
            ellipsis: text::Ellipsis::None,
            hint_factor: renderer.hint_factor(),
        };
        renderer.fill_text(text, at, color, clip);
    }

    fn line_height(&self) -> f32 {
        text::LineHeight::default().to_absolute(Pixels(self.size)).0
    }

    fn input_method(&self, state: &State, bounds: Rectangle) -> InputMethod<String> {
        let inner = bounds.shrink(self.padding);
        let purpose = if self.secure { input_method::Purpose::Secure } else { input_method::Purpose::Normal };
        let cursor = if state.composing() {
            let c = self.composition(state, inner.width);
            Rectangle::new(Point::new(inner.x + c.after - c.scroll, inner.y), Size::new(1.0, self.line_height()))
        } else {
            match state.focus.input_method(state.shown(), inner.position()) {
                InputMethod::Enabled { cursor, .. } => cursor,
                InputMethod::Disabled => return InputMethod::Disabled,
            }
        };
        InputMethod::Enabled { cursor, purpose, preedit: None }
    }

    /// Carries out what the editor state asked for; `true` when the text changed.
    fn apply(state: &mut State, update: editor::Update<M>, shell: &mut Shell<'_, M>) -> bool {
        use editor::{Action, Edit, Motion, Update};
        let edit = |editor: &mut Editor, action: Action| editor.perform(action);
        match update {
            Update::Action(action) => {
                state.fresh = false;
                let action = match action {
                    Action::Edit(Edit::Enter) | Action::Move(Motion::Up) | Action::Move(Motion::Down) => return false,
                    Action::Edit(Edit::Paste(text)) => Action::Edit(Edit::Paste(Arc::new(text.lines().collect()))),
                    action => action,
                };
                let is_edit = action.is_edit();
                if let Some(secure) = &mut state.secure {
                    match &action {
                        Action::Edit(Edit::Insert(_)) => edit(secure, Action::Edit(Edit::Insert(BULLET))),
                        Action::Edit(Edit::Paste(text)) => edit(secure, Action::Edit(Edit::Paste(Arc::new(bullets(text))))),
                        action => edit(secure, action.clone()),
                    }
                    if is_edit {
                        edit(&mut state.editor, action);
                    } else {
                        // Clicks and motions are positions among the bullets: map them back.
                        let cursor = secure.cursor();
                        let real = |p: text::Position| {
                            let n = p.index / BULLET.len_utf8();
                            let index = state.editor.line(0).map_or(0, |l| l.text.graphemes(true).take(n).map(str::len).sum());
                            text::Position { line: 0, index }
                        };
                        let cursor = editor::Cursor { position: real(cursor.position), selection: cursor.selection.map(real) };
                        state.editor.move_to(cursor);
                    }
                } else {
                    edit(&mut state.editor, action);
                }
                shell.capture_event();
                shell.request_redraw();
                is_edit
            }
            Update::Focus | Update::InputMethod => {
                shell.request_redraw();
                shell.capture_event();
                false
            }
            Update::Unfocus => {
                state.preedit.clear();
                shell.request_redraw();
                false
            }
            Update::Release => false,
            Update::Copy(text) => {
                shell.write_clipboard(text);
                shell.capture_event();
                false
            }
            Update::Paste => {
                shell.read_clipboard(clipboard::Kind::Text);
                shell.capture_event();
                false
            }
            Update::RedrawAt(at) => {
                shell.request_redraw_at(at);
                false
            }
            Update::Custom(message) => {
                shell.publish(message);
                shell.capture_event();
                false
            }
            Update::Sequence(updates) => {
                let mut changed = false;
                for u in updates {
                    changed |= Self::apply(state, u, shell);
                }
                changed
            }
        }
    }
}

impl<M: Clone> Widget<M, Theme, Renderer> for Field<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            editor: Editor::with_text(""),
            secure: None,
            focus: editor::State::new(),
            value: String::new(),
            transaction: None,
            preedit: String::new(),
            fresh: true,
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) {
        let state = tree.state.downcast_mut::<State>();
        // The value from the model wins once our own last edit has reached it.
        if state.value != self.value && state.transaction.as_ref().is_none_or(shell::Tracking::is_processed) {
            state.editor.overwrite(self.value);
            if let Some(secure) = &mut state.secure {
                secure.overwrite(&bullets(self.value));
            }
            state.value = self.value.to_string();
            state.fresh = true;
        }
        if !self.secure {
            state.secure = None;
        } else if state.secure.is_none() {
            state.secure = Some(Editor::with_text(&bullets(&state.editor.text())));
        }
        let limits = limits.width(self.width).height(Length::Shrink).shrink(self.padding);
        let hint = renderer.hint_factor();
        let editor = state.secure.as_mut().unwrap_or(&mut state.editor);
        editor.update(
            limits.bounds(),
            self.font,
            Pixels(self.size),
            text::LineHeight::default(),
            text::Wrapping::None,
            text::Alignment::Default,
            hint,
            &mut text::parser::PlainText,
        );
        tree.size = limits.resolve(self.width, Length::Shrink, editor.min_bounds()).expand(self.padding);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: layout::Layout,
        _viewport: &Rectangle,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.focusable(self.id.as_ref(), layout.bounds(), tree.state.downcast_mut::<State>());
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: layout::Layout,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();

        if let Some(on_input) = &self.on_input {
            if let Event::InputMethod(ime) = event {
                state.preedit = match ime {
                    input_method::Event::Preedit(text, _) if self.composes && state.focus.is_focused() => text.clone(),
                    _ => String::new(),
                };
            }
            let on_submit = &self.on_submit;
            let update = state.focus.update(state.secure.as_ref().unwrap_or(&state.editor), event, bounds, self.padding, cursor, |press| {
                if let Some(on_submit) = on_submit
                    && press.is_focused
                    && press.modified_key == keyboard::Key::Named(keyboard::key::Named::Enter)
                {
                    return Some(editor::Binding::Custom(on_submit.clone()));
                }
                editor::Binding::from_key_press(press)
            });
            if let Some(update) = update
                && Self::apply(state, update, shell)
            {
                state.value = state.editor.text();
                state.transaction = Some(shell.publish_and_track(on_input(state.value.clone())));
            }
        }

        let status = if self.on_input.is_none() {
            Status::Disabled
        } else if state.focus.is_focused() {
            Status::Focused { is_hovered: cursor.is_over(bounds) }
        } else if cursor.is_over(bounds) {
            Status::Hovered
        } else {
            Status::Active
        };
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            self.last_status = Some(status);
            shell.request_input_method(&self.input_method(state, bounds));
        } else if self.last_status.is_some_and(|last| last != status) {
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: layout::Layout,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let style = (self.style)(self.last_status.unwrap_or(Status::Disabled));
        let bounds = layout.bounds();
        renderer.fill_quad(renderer::Quad { bounds, border: style.border, ..renderer::Quad::default() }, style.background);

        let inner = bounds.shrink(self.padding);
        let Some(clip) = inner.intersection(viewport) else { return };
        if state.composing() {
            let c = self.composition(state, inner.width);
            let origin = Point::new(inner.x - c.scroll, inner.y);
            let line = self.line_height();
            let bar = |x: f32, y: f32, width: f32, height: f32| renderer::Quad {
                bounds: Rectangle { x, y, width, height },
                ..renderer::Quad::default()
            };
            self.fill_line(renderer, &c.text, origin, style.value, clip);
            renderer.with_layer(clip, |r| {
                r.fill_quad(bar(origin.x + c.before, origin.y + line - 1.0, c.after - c.before, 1.0), style.value);
                r.fill_quad(bar(origin.x + c.after, origin.y + 1.0, 1.0, line - 2.0), style.value);
            });
            return;
        }
        let editor = state.shown();
        if editor.is_empty() {
            self.fill_line(renderer, self.placeholder, inner.position(), style.placeholder, clip);
        }
        state.focus.draw(editor, renderer, inner.position(), clip, editor::Style { value: style.value, selection: style.selection });
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: layout::Layout,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        match (cursor.is_over(layout.bounds()), self.on_input.is_some()) {
            (true, true) => mouse::Interaction::Text,
            (true, false) => mouse::Interaction::Idle,
            (false, _) => mouse::Interaction::default(),
        }
    }
}

impl<M: Clone> iced_core::widget::Meta for Field<'_, M> {}
