# `ui.signal` is delivered to every module, not only to the widget's owner

Found 2026-12-28 while writing `docs/gamewiki`. Confirmed by running: a mod received the click on a game script's button.

## Observed

Every module that reads `UiSignal` gets the signals of all modules' widgets: clicks, slider values, text lengths, focus. The handle
in the payload is only valid for the owner, but a mod still learns what the player does in the UI of others.
A module that does not compare `widget` with its own handle also reacts to foreign clicks.

The documentation says the opposite ("of the module's own widgets"): the `ui` namespace doc, the `UiSignal` struct doc and the
`signal` event doc in `crates/ui/src/scripting.rs`.

## Cause

`crates/ui/src/scripting.rs`: `deliver` builds plain `ScriptEvent`s although it knows the module of each handle, and the system
`ui_script_signals` sends them untargeted with `cx.send_batch_now`.

`Ctx::send_script_event_to` targets one module (audio uses it for `audio.finished`), but it delivers in the **next** frame, and
`ui.signal` is documented as readable in the same frame. A targeted send for the same frame is probably needed in core.

## Acceptance criteria

- Only the module that owns (or, for a game script, found) the widget reads its signal, still in the same frame.
- A test with two modules: the click on A's button is seen by A and not by B.
- `docs/gamewiki/buke/events.md` and `buke/ui.md` no longer say that every module gets the signals.
