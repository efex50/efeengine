//! Themes and class resolution (API.md section 6).

use std::collections::HashMap;
use std::sync::Arc;

use crate::node::KindTag;
use crate::style::{Border, Color, Edges, Size, Style, TextAlign};

/// Interaction state of a node while resolving its style.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct WidgetState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

#[derive(Clone, PartialEq, Default, Debug)]
pub struct StateStyles {
    pub normal: Style,
    pub hovered: Style,
    pub pressed: Style,
    pub focused: Style,
    pub disabled: Style,
}

impl StateStyles {
    pub fn normal(style: Style) -> Self {
        Self { normal: style, ..Default::default() }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Theme {
    /// Defaults for every node.
    pub base: Style,
    /// Per node kind.
    pub kinds: HashMap<KindTag, StateStyles>,
    /// Named classes ("panel", "title", ...).
    pub classes: HashMap<Arc<str>, StateStyles>,
}

impl Default for Theme {
    fn default() -> Self {
        Theme::dark()
    }
}

impl Theme {
    /// No styles at all.
    pub fn empty() -> Self {
        Self { base: Style::default(), kinds: HashMap::new(), classes: HashMap::new() }
    }

    pub fn class(&self, name: &str) -> Option<&StateStyles> {
        self.classes.get(name)
    }

    pub fn set_class(&mut self, name: &str, styles: StateStyles) {
        self.classes.insert(name.into(), styles);
    }

    pub fn set_kind(&mut self, kind: KindTag, styles: StateStyles) {
        self.kinds.insert(kind, styles);
    }

    /// The resolved style of a node of `kind` with `classes` (in order), inline `inline` and
    /// interaction `state`.
    ///
    /// Order, later wins: `base`, the kind's `normal`, each class's `normal`, the inline style;
    /// then the active state styles on top of everything including the inline style, state by
    /// state in the order hovered, pressed, focused, disabled (for each state the kind's style,
    /// then each class's). So a later state beats an earlier one across kind and classes:
    /// `disabled` always wins.
    pub fn resolve<'a>(
        &self,
        kind: KindTag,
        classes: impl IntoIterator<Item = &'a str> + Clone,
        inline: &Style,
        state: WidgetState,
    ) -> Style {
        let kind_styles = self.kinds.get(&kind);
        let mut out = self.base;
        if let Some(k) = kind_styles {
            out.merge(&k.normal);
        }
        for c in classes.clone() {
            if let Some(c) = self.classes.get(c) {
                out.merge(&c.normal);
            }
        }
        out.merge(inline);
        // State layers on top of everything, one state at a time (hovered, pressed, focused,
        // disabled), the kind's before the classes': a later state always beats an earlier one,
        // whoever defines it, so `disabled` wins.
        #[allow(clippy::type_complexity)] // local table of (flag, field getter)
        let layers: [(bool, fn(&StateStyles) -> &Style); 4] = [
            (state.hovered, |s| &s.hovered),
            (state.pressed, |s| &s.pressed),
            (state.focused, |s| &s.focused),
            (state.disabled, |s| &s.disabled),
        ];
        for (on, pick) in layers {
            if !on {
                continue;
            }
            if let Some(k) = kind_styles {
                out.merge(pick(k));
            }
            for c in classes.clone() {
                if let Some(c) = self.classes.get(c) {
                    out.merge(pick(c));
                }
            }
        }
        out
    }

    /// The built-in dark theme (readable at 1x and 2x).
    pub fn dark() -> Self {
        let text = Color::hex(0xeef1f6);
        let muted = Color::hex(0xa0a8b8);
        let danger = Color::hex(0xff7b7b);
        let surface = Color::hex(0x252a34);
        let surface_header = Color::hex(0x2c323f);
        let line = Color::hex(0x3c4454);
        let control = Color::hex(0x384050);
        let control_hover = Color::hex(0x465064);
        let control_press = Color::hex(0x2d3442);
        let control_border = Color::hex(0x4d576b);
        let field_bg = Color::hex(0x1d222b);
        let field_border = Color::hex(0x434c5e);
        let accent = Color::hex(0x5ea0ff);
        let mut t = Theme::empty();
        t.base = Style::new().text_color(text).font_size(16.0).text_align(TextAlign::Start).opacity(1.0);

        t.set_kind(
            KindTag::Button,
            StateStyles {
                normal: Style::new()
                    .background(control)
                    .padding(Edges::symmetric(16.0, 8.0))
                    .border(Border::new(1.0, control_border, 6.0))
                    .text_align(TextAlign::Center),
                hovered: Style::new().background(control_hover),
                pressed: Style::new().background(control_press),
                focused: Style::new().border(Border::new(2.0, accent, 6.0)),
                disabled: Style::new().opacity(0.5),
            },
        );
        t.set_kind(
            KindTag::Checkbox,
            StateStyles {
                normal: Style::new().gap(8.0),
                hovered: Style::new().background(Color::hex(0x323846)),
                pressed: Style::default(),
                focused: Style::new().border(Border::new(2.0, accent, 4.0)),
                disabled: Style::new().opacity(0.5),
            },
        );
        t.set_kind(
            KindTag::Slider,
            StateStyles {
                normal: Style::new()
                    .width(Size::Px(200.0))
                    .background(control)
                    .border(Border::new(1.0, control_border, 6.0))
                    .text_color(accent),
                hovered: Style::new().background(control_hover).text_color(Color::hex(0x82b6ff)),
                pressed: Style::new().background(control_press),
                focused: Style::new().border(Border::new(2.0, accent, 6.0)),
                disabled: Style::new().opacity(0.5),
            },
        );
        t.set_kind(
            KindTag::TextInput,
            StateStyles {
                normal: Style::new()
                    .background(field_bg)
                    .padding(Edges::symmetric(10.0, 6.0))
                    .border(Border::new(1.0, field_border, 6.0))
                    .width(Size::Px(220.0)),
                hovered: Style::new().border(Border::new(1.0, Color::hex(0x5e6a82), 6.0)),
                pressed: Style::default(),
                focused: Style::new().border(Border::new(2.0, accent, 6.0)),
                disabled: Style::new().opacity(0.5),
            },
        );
        t.set_kind(KindTag::Scroll, StateStyles::normal(Style::new().gap(4.0)));

        t.set_class("panel", StateStyles::normal(Style::new().background(surface).padding(16.0).border(Border::new(1.0, line, 8.0))));
        t.set_class("title", StateStyles::normal(Style::new().font_size(28.0).bold(true)));
        t.set_class("muted", StateStyles::normal(Style::new().text_color(muted)));
        t.set_class("danger", StateStyles::normal(Style::new().text_color(danger)));

        // Tool window classes: modern slate-charcoal surface with subtle dividers.
        t.set_class(
            "wire-panel",
            StateStyles::normal(Style::new().background(surface).border(Border::new(1.0, line, 0.0)).gap(0.0).padding(1.0)),
        );
        // A one-pixel rule across a column (header, tab bar and row separators).
        t.set_class("separator", StateStyles::normal(Style::new().height(Size::Px(1.0)).width(Size::Fill).background(line)));
        // The same, vertical (between tabs).
        t.set_class("separator-v", StateStyles::normal(Style::new().width(Size::Px(1.0)).background(line)));
        t.set_class(
            "wire-header",
            StateStyles::normal(Style::new().background(surface_header).padding(Edges::symmetric(12.0, 9.0)).text_align(TextAlign::Center)),
        );
        t.set_class("wire-row", StateStyles::normal(Style::new().padding(Edges::symmetric(10.0, 6.0)).gap(8.0)));
        // Tab buttons: clean, flat, the active one filled and bold. A tab bar has no tab widget:
        // it is a row of buttons with `tab` (and `tab-active` on the current one).
        let flat = Border::new(0.0, Color::TRANSPARENT, 0.0);
        let tab_flat = Border::new(0.0, Color::TRANSPARENT, 4.0);
        t.set_class(
            "tab",
            StateStyles {
                normal: Style::new().background(surface_header).border(tab_flat).padding(Edges::symmetric(16.0, 7.0)),
                hovered: Style::new().background(control),
                pressed: Style::new().background(Color::hex(0x232833)),
                focused: Style::new().border(tab_flat),
                disabled: Style::default(),
            },
        );
        t.set_class(
            "tab-active",
            StateStyles {
                normal: Style::new().background(Color::hex(0x3b6fd8)).text_color(Color::WHITE).bold(true),
                hovered: Style::new().background(Color::hex(0x467be6)),
                pressed: Style::new().background(Color::hex(0x315eb8)),
                focused: Style::default(),
                disabled: Style::default(),
            },
        );
        // Selectable text in a row: no box, no focus ring, so it reads as text.
        t.set_class(
            "wire-text",
            StateStyles {
                normal: Style::new().background(Color::TRANSPARENT).border(flat).padding(Edges::symmetric(2.0, 2.0)),
                hovered: Style::new().border(flat),
                pressed: Style::default(),
                focused: Style::new().border(flat).background(Color::hex(0x2d3340)),
                disabled: Style::default(),
            },
        );
        // A small bordered field next to a setting label.
        t.set_class(
            "wire-field",
            StateStyles {
                normal: Style::new()
                    .border(Border::new(1.0, field_border, 4.0))
                    .background(field_bg)
                    .padding(Edges::symmetric(8.0, 4.0))
                    .width(Size::Px(72.0)),
                hovered: Style::new().border(Border::new(1.0, Color::hex(0x697690), 4.0)),
                pressed: Style::default(),
                focused: Style::new().border(Border::new(2.0, accent, 4.0)),
                disabled: Style::default(),
            },
        );
        // A field whose text was rejected (add it after `wire-field`): red border and text.
        t.set_class(
            "wire-error",
            StateStyles {
                normal: Style::new().border(Border::new(1.0, danger, 4.0)).text_color(danger),
                hovered: Style::new().border(Border::new(1.0, danger, 4.0)),
                pressed: Style::default(),
                focused: Style::new().border(Border::new(2.0, danger, 4.0)),
                disabled: Style::default(),
            },
        );
        // Resizable pane splitters (editor).
        t.set_class(
            "splitter",
            StateStyles {
                normal: Style::new().background(Color::hex(0x343b49)),
                hovered: Style::new().background(accent),
                pressed: Style::default(),
                focused: Style::default(),
                disabled: Style::default(),
            },
        );
        t.set_class(
            "splitter-active",
            StateStyles {
                normal: Style::new().background(accent),
                hovered: Style::new().background(accent),
                pressed: Style::new().background(accent),
                focused: Style::default(),
                disabled: Style::default(),
            },
        );
        t
    }
}
