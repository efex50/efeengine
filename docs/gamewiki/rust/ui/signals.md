# Signals, bindings, views

Signals say what the user did, bindings keep a node equal to game state, views build a whole
screen from a function.

## Signals

```rust
use efeengine_core::prelude::*;
use efeengine_ui::{Layer, UiCtxExt, UiSignalKind, UiTest, UiTree};

struct Clicks(u32);

fn main() {
    let mut ui = UiTest::new(|engine| {
        engine.insert_resource(Clicks(0));
        let tree = engine.resources_mut().get_mut::<UiTree>().expect("tree");
        let root = tree.layer("menu", Layer::fill(0));
        tree.button(root, "Buy").key("buy");
        engine.add_system(Stage::Update, |cx| {
            let n = cx.ui_signals().filter(|s| matches!(s.key_kind(), ("buy", UiSignalKind::Click))).count();
            if let Some(clicks) = cx.resources.get_mut::<Clicks>() {
                clicks.0 += n as u32;
            }
        });
    });
    ui.click("buy");
    ui.step(1);
    assert_eq!(ui.resource::<Clicks>().0, 1);
}
```

`UiSignal { widget, key, owner, kind }`. They last one frame and are readable from
`order::INPUT + 10` of `PreUpdate` on (`cx.ui_signals()` needs `use efeengine_ui::UiCtxExt`).

| `UiSignalKind` | From |
|---|---|
| `Click` | button |
| `Changed(UiValue::Bool / F32 / Text)` | checkbox, slider, text input, on every edit |
| `Submit(text)` | Enter in a text input |
| `Focus(bool)` | keyboard focus |
| `Hover(bool)` | only nodes with `.hover_signals()` |
| `Scrolled { at_end }`, `Truncated(bool)`, `Pointer { .. }` | scroll, ellipsized input, GPU view |

The new value is already written into the tree. Hidden, disabled or modal-covered widgets send
nothing (except losing focus).

## Bindings

A binding is a read-only function evaluated in `PostUpdate`; the node changes when the result does.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_ui::{Bind, BindExt, Layer, UiPlugin, UiTree};

struct Score(u32);
struct Health(f32);

fn main() {
    let mut engine = Engine::new("bindings").expect("engine");
    engine.add_plugin(UiPlugin::new()).expect("ui");
    engine.insert_resource(Score(0));
    let player = engine.world_mut().spawn((Health(80.0),));

    let tree = engine.resources_mut().get_mut::<UiTree>().expect("tree");
    let hud = tree.layer("hud", Layer::top_left(0));
    tree.text(hud, Bind::res(|s: &Score| format!("Score: {}", s.0)));
    let hp = tree.slider(hud, 0.0..=100.0, 100.0).enabled(false).id();
    tree.bind_value(hp, Bind::query::<Health>(player, |h| h.0));
    engine.game_loop();
}
```

`bind_text`, `bind_value`, `bind_checked`, `bind_visible`, `bind_enabled`, `bind_class`,
`bind_image`. `text` and `button` also accept a `Bind<String>` directly. A missing resource or
component leaves the node as it is. A second binding of one property replaces the first.

## Views

A view function returns `El<Msg>`; the plugin diffs it into the tree and turns signals into your
`Msg` events in the same frame, before `Update`.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_ui::view::*;
use efeengine_ui::{Layer, UiPlugin, column};

struct Menu {
    volume: f32,
}

#[derive(Clone)]
enum Msg {
    Play,
    Volume(f32),
}

fn menu(s: &Menu) -> El<Msg> {
    column![
        text("Coin Dash").class("title"),
        button("Play").key("play").on_click(Msg::Play),
        slider(0.0..=1.0, s.volume).key("volume").on_change(Msg::Volume),
    ]
    .class("panel")
    .gap(8.0)
}

fn main() {
    let mut engine = Engine::new("view").expect("engine");
    engine.add_plugin(UiPlugin::new()).expect("ui");
    engine.add_plugin(UiView::new("menu", menu).layer(Layer::centered(10))).expect("view");
    engine.insert_resource(Menu { volume: 0.8 });
    engine.add_system(Stage::Update, |cx| {
        let msgs: Vec<Msg> = cx.events::<Msg>().iter().cloned().collect();
        for msg in msgs {
            match msg {
                Msg::Play => global_info("play"),
                Msg::Volume(v) => {
                    if let Some(m) = cx.resources.get_mut::<Menu>() {
                        m.volume = v;
                    }
                }
            }
        }
    });
    engine.game_loop();
}
```

- Add `UiPlugin` first. One view is one layer named like the view; its key is `menu/play`.
- Elements: `text button button_with checkbox slider text_input selectable_text image gpu_view
  container row column scroll slot`. Events: `on_click on_toggle on_change on_input on_submit
  on_focus on_scroll on_pointer`. `map` embeds a sub-view with another message type.
- You must update the state from the message, or the next run writes the old value back.
- Edits made to a view's nodes by hand are overwritten. `slot(key)` is a container the view never
  touches.
- Two equal full keys panic. Give list items keys.
- `UiView::when(changed::<Menu>())` skips unchanged frames. `UiView::with(name, |cx| ...)` reads
  several resources (`cx.res::<T>()`, `cx.world`).
- Show and hide with the `UiViews` resource: `set_enabled(name, bool)`, `toggle(name)`.

To handle input with your own UI instead of `UiSignal`, see [own-ui.md](own-ui.md).

Full signatures: [view](../../reference/rust/ui/view.md), [signal](../../reference/rust/ui-core/signal.md),
[bindings](../../reference/rust/ui/bindings.md).
