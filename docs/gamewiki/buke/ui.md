# ui: HUD and menus

`import ui`. Needs `UiPlugin`. Widgets are retained: create them once, then change them.

```buke script
import ui
from engine import events
from ui import UiSignal

var label := 0
var button := 0
var clicks := 0

func init():
    var hud := ui.layer("hud", 10, 2, false)          # name, z, anchor 2 = top left, modal
    var box := ui.column(hud)
    ui.set_padding(box, 8.0)
    ui.set_gap(box, 4.0)
    label = ui.text(box, "Clicks: 0")
    button = ui.button(box, "Click me")
    ui.set_background(button, 0x3366ccff)             # 0xRRGGBBAA

func frame(dt: float):
    for s in events.read(UiSignal):
        if s.widget == button and s.kind == 1:
            clicks += 1
            ui.set_text(label, f"Clicks: {clicks}")
```

Every UI tree starts with `ui.layer`. Anchor: 0 fill, 1 center, 2 top-left, 3 top, 4 top-right,
5 left, 6 right, 7 bottom-left, 8 bottom, 9 bottom-right. A higher `z` is on top. Calling `layer`
with the same name returns the same layer.

## Create (handle, or minus a status)

`column(parent)`, `row(parent)`, `text(parent, s)`, `button(parent, s)`,
`checkbox(parent, s, checked)`, `slider(parent, min, max, value)`, `text_input(parent, s)`,
`image(parent, texture_id, fit)` (fit: 0 contain, 1 cover, 2 fill, 3 none).
Text, image, slider, checkbox and text input cannot be parents.

## Change (status)

| Call | |
|---|---|
| `set_text(w, s)` | label, button, checkbox, text input |
| `set_visible(w, on)`, `set_enabled(w, on)`, `remove(w)` | `remove` takes the children too |
| `set_value(w, x)`, `set_checked(w, on)` | slider, checkbox |
| `set_size(w, width, height)` | logical pixels, negative = automatic |
| `set_padding`, `set_gap`, `set_font_size` | pixels |
| `set_text_color(w, rgba)`, `set_background(w, rgba)` | |
| `set_nine_slice(w, tex, l, t, r, b, scale, flags)` | `l,t,r,b` texture px; `scale` logical px/tex px; flags: 1 repeat, 2 center, 4 pixelated |
| `set_class`, `add_class`, `remove_class` | names from the game's [theme](../rust/ui/theme.md) |
| `set_key(w, key)` | then `find(key)` returns it |
| `set_hover_signals(w, on)` | enables kinds 6 and 7 |

Read back: `value(w)` (float), `checked(w)` (bool), `get_text(w, buffer)` (length; copies into
`bytes`), `find(key)`, `node_count()`.

## Signals

`UiSignal.kind`: 1 click, 2 changed (`value`: checkbox 0/1, slider value, input text length),
3 Enter in a text input, 4 focus gained, 5 focus lost, 6 hover in, 7 hover out. They are readable
in the same frame. Only the module that owns the widget (or a game script that found it with
`ui.find`) receives them; compare `s.widget` when you have several widgets.

## Rules

- Status: 0 ok, 1 bad handle, 2 wrong widget kind, 3 node limit, 4 denied, 5 bad argument.
- A handle works at once; the screen changes at the end of the frame.
- A mod changes only its own widgets, has at most 256 nodes, gets `z` clamped to `0..100` and no
  modal layer, unless the game says otherwise. The game can expose a node as a mount point:
  `ui.find(key)` then gives a mod a handle that only works as `parent`.
- A game script's `find` also reaches any keyed node of the game's UI.
- Widgets of an unloaded mod disappear. A mod needs `"ui"` in `permissions.namespaces`.

Full signatures: [ui](../reference/buke/engine/ui.md). Rust side: [UI](../rust/ui/index.md).
Neighbours: [events](events.md), [recipes](recipes.md).
