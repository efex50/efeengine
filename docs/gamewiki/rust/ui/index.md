# User interface

Screen UI is a retained tree (`UiTree`) from `efeengine-ui`; labels and bars that follow things in
the world are components from `efeengine-world-ui`.

| You want to | Read |
|---|---|
| Build menus and HUDs, style nodes, use layers | [tree.md](tree.md) |
| React to clicks, keep text up to date, write view functions | [signals.md](signals.md) |
| Change colours, classes, hover states, fonts | [theme.md](theme.md) |
| Name tags, health bars, damage numbers over entities | [world-ui.md](world-ui.md) |
| Use your own UI, iced directly, another toolkit, or DOM without `efeengine-ui` | [own-ui.md](own-ui.md) |

## Setup and backends

`engine.add_plugin(UiPlugin::new())`. The same tree is drawn by different backends:

| Situation | Backend of `UiPlugin::new()` |
|---|---|
| web | DOM elements over the canvas |
| native window, wgpu, feature `iced` (default) | iced |
| native window, SDL mode, or no `iced` | fallback, only with feature `fallback` |
| native window, neither usable | nothing is drawn (a warning) |
| headless engine | headless: records changes, takes injected signals |

| Constructor | Use |
|---|---|
| `UiPlugin::new()` | the table above |
| `UiPlugin::fallback()` | fallback backend in wgpu and SDL mode (native with feature, else as `new`) |
| `UiPlugin::headless()` | always headless, for tests |
| `.theme(theme)` | replace the default dark theme |

In SDL mode iced cannot run: enable the `fallback` feature if SDL must have UI.

```toml
efeengine-ui = { path = "../efeengine/crates/ui", features = ["fallback"] }
```

## Input capture

The UI sees raw input first. While it uses the pointer or keyboard (pointer over a widget, a text
field focused, a visible modal layer), the engine's capture flags are set. Read game controls
through `cx.game_input()`, which filters captured input; `cx.input` sees everything.
See [input](../core/input.md).

## Testing

`UiTest` is a headless engine with the UI. Keys name the widgets.

```rust
use efeengine_ui::{Layer, UiSignalKind, UiTest, UiTree};

fn main() {
    let mut ui = UiTest::new(|engine| {
        let tree = engine.resources_mut().get_mut::<UiTree>().expect("tree");
        let root = tree.layer("menu", Layer::centered(0));
        tree.button(root, "Play").key("play");
    });
    assert_eq!(ui.text("play"), "Play");
    ui.click("play");
    ui.step(1);
    ui.signal("play", UiSignalKind::Focus(true));
    ui.step(1);
}
```

Also `set_value`, `set_text`, `set_checked`, `submit`, `value(key)`.

To skip `efeengine-ui` and the editor entirely (bare engine, `RenderOverlay`, iced directly, or
own DOM UI), see [own-ui.md](own-ui.md).

Full signatures: [plugin](../../reference/rust/ui/plugin.md),
[testing](../../reference/rust/ui/testing.md). Longer docs: [UI API](../../../ui/API.md).
