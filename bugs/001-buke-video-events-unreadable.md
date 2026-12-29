# Büke cannot read `video.finished` or `video.skipped`

Found 2026-12-28 while writing `docs/gamewiki`. Confirmed by compiling.

## Observed

`events.read(VideoFinished)` and `events.count(VideoFinished)` do not compile in a `.buke` script when `VideoPlugin` is installed:
"`VideoFinished` is the payload of several events (`video.finished` and `video.skipped`)".
A Büke script therefore cannot know that a video or cutscene has ended.

## Cause

Büke names an event by its payload struct, so each event needs its own. Both video events use `VideoFinished`.

- `crates/video/src/scripting.rs`, `register_all`: `finished` and `skipped` both have `.payload(FINISHED_STRUCT)`
- `crates/buke/src/structs.rs`, `event_for_struct`: refuses a struct with several events

## Acceptance criteria

- `skipped` has a payload struct of its own (for example `VideoSkipped { player: i64 }`), and the doc comments match.
- A test compiles and runs a Büke script that reads both events.
- `docs/gamewiki/buke/events.md` and `buke/video.md` no longer say that they cannot be read; the Büke reference is regenerated.
- Consider refusing, or warning about, a second event with the same payload struct at registration, so that a game does not run into this too.
