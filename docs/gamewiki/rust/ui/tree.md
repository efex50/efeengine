# UiTree: nodes and style

`UiTree` is a resource holding every UI node. Create nodes once, then change them; the backend
follows the changes each frame.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_ui::{Align, Edges, Layer, Size, UiPlugin, UiTree};

fn main() {
    let mut engine = Engine::new("hud").expect("engine");
    engine.add_plugin(UiPlugin::new()).expect("ui");

    let tree = engine.resources_mut().get_mut::<UiTree>().expect("added by the plugin");
    let hud = tree.layer("hud", Layer::top_left(0).offset(12.0, 12.0));
    let panel = tree.column(hud).class("panel").gap(8.0).align(Align::Start).id();
    tree.text(panel, "Score: 0").key("score").font_size(24.0);
    let row = tree.row(panel).gap(4.0).id();
    tree.button(row, "Pause").key("pause").padding(Edges::symmetric(12.0, 6.0));
    tree.slider(row, 0.0..=1.0, 0.5).key("volume").width(Size::Px(160.0));

    engine.add_system(Stage::Update, |cx| {
        let secs = cx.time.elapsed() as u32;
        let Some(tree) = cx.resources.get_mut::<UiTree>() else { return };
        if let Some(score) = tree.find("score") {
            tree.set_text(score, format!("Score: {secs}"));
        }
    });
    engine.game_loop();
}
```

## Layers

Every node lives under a layer. `tree.layer(name, Layer)` creates it, or updates the `Layer` data
of the existing one (children stay); the name is also its key.

| `Layer` | Meaning |
|---|---|
| `Layer::fill(z)`, `centered(z)`, `top_left(z)`, `top_right(z)`, `bottom_left(z)`, `bottom_right(z)` | where the root sits; `anchored(z, Anchor::Top)` for the others |
| `.offset(x, y)` | logical pixels from the anchor |
| `.modal()` | blocks all input to layers with lower `z` and captures the game's |
| `.window(id)` | secondary window |

Higher `z` is on top. Show or hide a screen with `set_visible(layer, bool)`.

## Creating

All take the parent and return a `NodeRef` builder; end with `.id()` to keep the `WidgetId`.

`container`, `row`, `column`, `scroll`, `text(parent, s)`, `button(parent, label)`,
`checkbox(parent, label, checked)`, `slider(parent, a..=b, value)`, `text_input(parent, value)`,
`image(parent, ImageId, ImageFit)`, `gpu_view(parent, painter_name)`,
`create(parent, NodeKind)`.

Builder calls: `.key(k)`, `.class(name)`, `.visible(b)`, `.enabled(b)`, `.placeholder(s)`,
`.max_len(n)`, `.password(b)`, `.read_only(b)`, `.step(s)`, `.follow_end(b)`, `.hover_signals()`,
and every style field.

Images take an `ImageId`, made from a `TextureHandle` with `TextureExt`:

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_ui::{ImageFit, TextureExt, UiTree, WidgetId};

fn icon(tree: &mut UiTree, parent: WidgetId, texture: TextureHandle) {
    tree.image(parent, texture.image_id(), ImageFit::Contain).width(32.0).height(32.0);
}

fn main() {}
```

## Changing

| Call | Does |
|---|---|
| `find(key)`, `key_of(id)`, `set_key` | keys are unique in the whole tree |
| `set_text`, `set_value`, `set_visible`, `set_enabled`, `set_image` | return `false` for a dead id |
| `add_class`, `remove_class`, `set_class` | classes, see [theme.md](theme.md) |
| `style_mut(id)` | edit the inline `Style` |
| `text_of`, `value`, `is_shown`, `children` | read |
| `remove(id)` | removes the subtree; the id stays invalid |
| `move_to(id, parent, index)` | reorder |
| `scroll_to_key(key)`, `blur()` | scroll into view; drop keyboard focus |

## Style

Fields: `direction justify align gap padding width height min_width max_width min_height
max_height background nine_slice border text_color font_size font bold text_align opacity`.
`width`/`height` take `Size::Auto`, `Size::Px(v)` (or an `f32`), `Size::Fill`, `Size::Portion(n)`.
`nine_slice` takes `NineSliceStyle` (`image`, `insets` `[left, top, right, bottom]` in texture
pixels, `scale` logical px per texture pixel, `repeat`, `center`, `pixelated`); it replaces
`background` (falling back to `background` when the texture is missing or removed), paints under
`border`, never changes layout, and makes a panel take clicks.
Units are logical pixels. There is no absolute positioning: use layers and offsets.

## Owners

Nodes carry an `Owner` (`Game`, `Plugin`, `Mod`). A plugin creates its nodes inside
`tree.with_owner(Owner::plugin("name"), |t| ...)` and can drop all with `remove_owner`.

## Traps

- `NodeRef::key` panics if the key is taken; `create` panics on a dead parent. `try_create` and
  `set_key` return errors.
- Do not rebuild the tree every frame. For that style use a view ([signals.md](signals.md)).
- Add `UiPlugin` before touching `UiTree`.

Want to skip `UiTree` and `efeengine-ui`? See [own-ui.md](own-ui.md).

Full signatures: [tree](../../reference/rust/ui-core/tree.md),
[node](../../reference/rust/ui-core/node.md), [style](../../reference/rust/ui-core/style.md).
