# Themes and classes

A `Theme` gives default styles per node kind and named classes; inline style calls override them.
The default is `Theme::dark()`.

```rust
use efeengine_core::prelude::*;
use efeengine_ui::{Border, Color, KindTag, Layer, StateStyles, Style, Theme, UiPlugin, UiTree, WidgetState};

fn main() {
    let mut theme = Theme::dark();
    theme.set_class(
        "gold",
        StateStyles {
            normal: Style::new().text_color(Color::hex(0xffd23f)).bold(true),
            hovered: Style::new().border(Border::new(2.0, Color::WHITE, 6.0)),
            ..Default::default()
        },
    );

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(UiPlugin::headless().theme(theme)).expect("ui");
    let tree = engine.resources_mut().get_mut::<UiTree>().expect("tree");
    let root = tree.layer("menu", Layer::centered(0));
    let button = tree.button(root, "Buy").class("gold").id();

    let style = tree.resolve(button, WidgetState::default()).expect("alive");
    assert_eq!(style.text_color, Some(Color::hex(0xffd23f)));
    let buttons = tree.theme().resolve(KindTag::Button, [], &Style::new(), WidgetState::default());
    assert!(buttons.background.is_some());
}
```

## Theme

| Part | Set with | Applies to |
|---|---|---|
| `base` | field | every node |
| `kinds` | `set_kind(KindTag, StateStyles)` | a node kind (`Button`, `Text`, `Slider`, ...) |
| `classes` | `set_class(name, StateStyles)` | nodes with that class |

`StateStyles` has `normal`, `hovered`, `pressed`, `focused`, `disabled`.

- Order, later wins: base, kind, classes in the node's order, inline style; then the active states
  on top of all that (so a state style beats an inline style). `disabled` wins over everything.
- `set_kind` and `set_class` replace the whole entry. To tweak a built-in one, clone it first:
  `theme.class("panel").cloned()`.
- A class that does not exist is not an error.
- Change at run time with `tree.set_theme(theme)`.

## Built-in classes of the dark theme

`panel` (boxed background), `title` (28 px bold), `muted`, `danger`, `tab`, `tab-active`
(tab buttons in a row), `separator`, `separator-v`.
`Theme::empty()` has no styles at all.

## Colours and fonts

- `Color { r, g, b, a }` in 0..1, sRGB as written. `Color::rgb`, `rgba`, `hex(0xRRGGBB)`,
  `with_alpha`.
- `tree.load_font(name, bytes)` returns a `FontId` for `.font(id)` or `Style::font`.
  `font_by_name` finds it again. Ship fonts with `include_bytes!`.

```rust,no_run
use efeengine_ui::{Layer, UiTree};

fn title(tree: &mut UiTree, ttf: Vec<u8>) {
    let pixel = tree.load_font("Pixel", ttf);
    let root = tree.layer("title", Layer::centered(0));
    tree.text(root, "GAME OVER").font(pixel).font_size(48.0);
}

fn main() {}
```

Full signatures: [theme](../../reference/rust/ui-core/theme.md),
[style](../../reference/rust/ui-core/style.md). Also: [tree.md](tree.md).
