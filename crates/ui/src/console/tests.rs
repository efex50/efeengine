use efeengine_core::efa::asm::MemSource;
use efeengine_core::input::{ElementState, InputEvent, InputEventKind, Key, Modifiers, NamedKey, WindowId};
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;

use crate::UiViews;
use crate::debug_menu::DebugMenuPlugin;
use crate::debug_types::{DebugState, DebugTab};
use crate::testing::UiTest;

use super::commands::{MAX_ENTITIES, NS};
use super::history::MAX_INPUT_HISTORY;
use super::{ConsoleState, console_update};

const CONSOLE_INPUT: &str = "debug_menu/input";

fn console_menu() -> UiTest {
    crate::debug_menu::serial();
    let mut t = UiTest::new(|e| {
        e.add_plugin(DebugMenuPlugin).expect("debug menu");
    });
    t.resource_mut::<UiViews>().set_enabled("debug_menu", true);
    t.step(2);
    t.click("debug_menu/tab_console");
    t.step(2);
    t
}

fn console_run(t: &mut UiTest, line: &str) {
    t.set_text(CONSOLE_INPUT, line);
    t.step(1);
    t.submit(CONSOLE_INPUT);
    t.step(3);
}

fn press_key(t: &mut UiTest, code: KeyCode, named: NamedKey) {
    t.engine.inject(InputEvent::with_time(
        InputEventKind::key(code, Key::Named(named), ElementState::Pressed, false, Modifiers::NONE),
        0,
        WindowId::MAIN,
    ));
    t.step(1);
    t.engine.inject(InputEvent::with_time(
        InputEventKind::key(code, Key::Named(named), ElementState::Released, false, Modifiers::NONE),
        0,
        WindowId::MAIN,
    ));
    t.step(1);
}

fn focus_console(t: &mut UiTest) {
    t.focus(CONSOLE_INPUT, true);
    t.step(1);
    assert!(t.resource::<ConsoleState>().focused);
}

// ---- Migrated core console tests ---------------------------------------------------------------

#[test]
fn the_console_evaluates_a_line_and_shows_the_result() {
    let mut t = console_menu();
    console_run(&mut t, "1 + 2");
    let last = t.resource::<ConsoleState>().history.back().expect("an entry").clone();
    assert_eq!(last.input, "1 + 2");
    assert_eq!(last.output.trim(), "3");
    assert!(!last.is_error);
    assert!(t.resource::<ConsoleState>().input.is_empty(), "the input is cleared");
    assert_eq!(t.text("debug_menu/console_scroll/h0/out").trim(), "3");
    assert_eq!(t.text("debug_menu/console_scroll/h0/in"), ">>> 1 + 2");
    // The session survives between lines.
    console_run(&mut t, "var x = 40");
    console_run(&mut t, "x + 2");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "42");
}

#[test]
fn reset_forgets_the_session_and_says_so() {
    let mut t = console_menu();
    console_run(&mut t, "var x = 40");
    console_run(&mut t, "x + 2");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "42");
    console_run(&mut t, ":reset");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert_eq!(e.output.trim(), "session reset");
    assert!(!e.is_error, "{e:?}");
    // the variable is gone, a new one can take its name
    console_run(&mut t, "x");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(e.is_error, "{e:?}");
    console_run(&mut t, "var x = 1");
    console_run(&mut t, "x + 1");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "2");
}

#[test]
fn a_console_syntax_error_shows_the_caret_and_the_session_lives() {
    let mut t = console_menu();
    console_run(&mut t, "1 +* 2");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(e.is_error, "{e:?}");
    assert!(e.output.contains('^'), "caret in {:?}", e.output);
    console_run(&mut t, "1 + 1");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "2");
    assert_eq!(t.resource::<ConsoleState>().history.len(), 2);
}

// ---- Input history -----------------------------------------------------------------------------

#[test]
fn up_down_walks_history_keeps_draft_and_dedups() {
    let mut t = console_menu();
    console_run(&mut t, "1 + 1");
    console_run(&mut t, "2 + 2");
    console_run(&mut t, "2 + 2"); // consecutive duplicate stored once
    assert_eq!(t.resource::<ConsoleState>().input_history.len(), 2);

    focus_console(&mut t);
    t.set_text(CONSOLE_INPUT, "draft");
    t.step(1);

    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.text(CONSOLE_INPUT), "2 + 2");
    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.text(CONSOLE_INPUT), "1 + 1");
    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.text(CONSOLE_INPUT), "1 + 1", "stays at oldest entry");
    press_key(&mut t, KeyCode::Down, NamedKey::ArrowDown);
    assert_eq!(t.text(CONSOLE_INPUT), "2 + 2");
    press_key(&mut t, KeyCode::Down, NamedKey::ArrowDown);
    assert_eq!(t.text(CONSOLE_INPUT), "draft", "draft restored past newest");
}

#[test]
fn input_history_ignores_keys_when_unfocused_other_tab_or_hidden() {
    let mut t = console_menu();
    console_run(&mut t, "10");

    // Unfocused on Console tab.
    t.set_text(CONSOLE_INPUT, "keep");
    t.step(1);
    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.resource::<ConsoleState>().input, "keep");

    // Focused, then switch to Logs tab.
    focus_console(&mut t);
    t.click("debug_menu/tab_logs");
    t.step(2);
    assert!(!t.resource::<ConsoleState>().focused);
    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.resource::<ConsoleState>().input, "keep");

    // Back to Console, focused, then hide window.
    t.click("debug_menu/tab_console");
    t.step(2);
    focus_console(&mut t);
    t.resource_mut::<UiViews>().set_enabled("debug_menu", false);
    t.step(1);
    press_key(&mut t, KeyCode::Up, NamedKey::ArrowUp);
    assert_eq!(t.resource::<ConsoleState>().input, "keep");
}

#[test]
fn reset_and_clear_keep_input_history_and_it_is_bounded() {
    let mut t = console_menu();
    for i in 0..MAX_INPUT_HISTORY + 10 {
        t.resource_mut::<ConsoleState>().input_history.push(&format!("item_{i}"));
    }
    assert_eq!(t.resource::<ConsoleState>().input_history.len(), MAX_INPUT_HISTORY);

    console_run(&mut t, ":reset");
    assert_eq!(t.resource::<ConsoleState>().input_history.len(), MAX_INPUT_HISTORY);
    assert_eq!(t.resource::<ConsoleState>().input_history.entries().last(), Some(":reset"));

    console_run(&mut t, ":clear");
    assert!(t.resource::<ConsoleState>().history.is_empty(), ":clear empties output log");
    assert_eq!(t.resource::<ConsoleState>().input_history.entries().last(), Some(":clear"));
}

// ---- Multi-line input --------------------------------------------------------------------------

#[test]
fn multiline_block_shows_pending_prompt_autoindents_and_evaluates() {
    let mut t = console_menu();
    console_run(&mut t, "var total = 0");
    console_run(&mut t, "for i in 0..4:");
    assert_eq!(t.text("debug_menu/prompt"), "...");
    assert_eq!(t.text("debug_menu/console_scroll/pending/p0"), ">>> for i in 0..4:");
    assert_eq!(t.resource::<ConsoleState>().input, "    ", "auto-indented by 4 spaces");

    console_run(&mut t, "    total += i");
    assert_eq!(t.text("debug_menu/prompt"), "...");
    assert_eq!(t.text("debug_menu/console_scroll/pending/p1"), "...     total += i");
    assert_eq!(t.resource::<ConsoleState>().input, "    ");

    // Empty/auto-indent line finishes the block.
    console_run(&mut t, "    ");
    assert_eq!(t.text("debug_menu/prompt"), ">>>");
    assert!(t.resource::<ConsoleState>().pending.is_empty());
    console_run(&mut t, "total");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "6");
}

#[test]
fn multiline_if_else_and_single_line_suite_and_escape_cancel() {
    let mut t = console_menu();
    // Single-line suite runs at once.
    console_run(&mut t, "for q in [1, 2]: print(q)");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!e.is_error, "{e:?}");
    assert_eq!(e.output.trim(), "1\n2");

    // if / else continues and evaluates.
    console_run(&mut t, "var r = 0");
    console_run(&mut t, "if false:");
    console_run(&mut t, "    r = 1");
    console_run(&mut t, "else:");
    assert_eq!(t.text("debug_menu/prompt"), "...");
    console_run(&mut t, "    r = 9");
    console_run(&mut t, "");
    console_run(&mut t, "r");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "9");

    // Escape cancels a pending block and does NOT close the menu (even if Focus(false) arrives
    // on the same frame).
    focus_console(&mut t);
    console_run(&mut t, "if true:");
    assert!(!t.resource::<ConsoleState>().pending.is_empty());
    t.focus(CONSOLE_INPUT, false);
    press_key(&mut t, KeyCode::Escape, NamedKey::Escape);
    assert!(t.resource::<ConsoleState>().pending.is_empty());
    assert!(t.resource::<ConsoleState>().input.is_empty());
    assert!(t.resource::<UiViews>().is_enabled("debug_menu"), "menu stays open");
    assert_eq!(t.resource::<DebugState>().tab, DebugTab::Console);
}

#[test]
fn pasted_multiline_text_and_unterminated_plain_string() {
    let mut t = console_menu();
    console_run(&mut t, "func dbl(n: int) -> int:\n    return n * 2\ndbl(21)");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!e.is_error, "{e:?}");
    assert_eq!(e.output.trim(), "42");

    // Unterminated plain string completes immediately and shows the error.
    console_run(&mut t, "\"oops");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(e.is_error, "{e:?}");
    assert!(t.resource::<ConsoleState>().pending.is_empty());
}

#[test]
fn triple_quoted_string_and_open_bracket_continue_across_lines() {
    let mut t = console_menu();
    console_run(&mut t, "var msg = \"\"\"hello");
    assert_eq!(t.text("debug_menu/prompt"), "...");
    assert_eq!(t.resource::<ConsoleState>().input, "", "no auto-indent inside triple quotes");
    console_run(&mut t, "");
    assert_eq!(t.text("debug_menu/prompt"), "...", "blank line stays inside triple-quoted string");
    console_run(&mut t, "world\"\"\"");
    assert_eq!(t.text("debug_menu/prompt"), ">>>");
    console_run(&mut t, "msg");
    assert!(t.resource::<ConsoleState>().history.back().unwrap().output.contains("hello\\n\\nworld"));

    console_run(&mut t, "var nums = [");
    assert_eq!(t.text("debug_menu/prompt"), "...");
    console_run(&mut t, "    1, 2");
    console_run(&mut t, "]");
    console_run(&mut t, "nums.len()");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "2");
}

// ---- Built-in commands and ':' commands --------------------------------------------------------

#[test]
fn builtin_commands_work_from_first_input_and_after_reset() {
    let mut t = console_menu();
    let e1 = t.engine.world_mut().spawn((Transform::from_position(Vec2::new(1.0, 2.0)),));
    let e2 = t.engine.world_mut().spawn(());
    t.step(1);

    // help() from first input with no import.
    console_run(&mut t, "help()");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!e.is_error, "{e:?}");
    for name in ["help", "entities", "count", "components", "inspect", "tp", "kill", "mods", ":clear", ":history", ":reset"] {
        assert!(e.output.contains(name), "missing {name} in {:?}", e.output);
    }

    console_run(&mut t, "help(\"engine.world.spawn\")");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!e.is_error, "{e:?}");
    assert!(e.output.contains("engine.world.spawn() -> entity"), "{e:?}");

    console_run(&mut t, "help(\"no_such_symbol\")");
    assert!(t.resource::<ConsoleState>().history.back().unwrap().is_error);

    console_run(&mut t, "count()");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "2");

    console_run(&mut t, "var xs = entities()");
    console_run(&mut t, "xs.len()");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "2");

    // components & inspect on e1 (with Transform).
    let b1 = efeengine_core::ecs::entity_to_bits(e1);
    let b2 = efeengine_core::ecs::entity_to_bits(e2);
    console_run(&mut t, &format!("components(xs[{}])", usize::from(b1 > b2)));
    let comps = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!comps.is_error, "{comps:?}");
    assert!(comps.output.contains("Transform"), "{comps:?}");

    let i1 = usize::from(b1 > b2);
    let i2 = 1 - i1;
    console_run(&mut t, &format!("inspect(xs[{i1}])"));
    let ins = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!ins.is_error, "{ins:?}");
    assert!(ins.output.contains("Transform:"), "{ins:?}");
    assert!(ins.output.contains("position = [1, 2]"), "{ins:?}");

    // tp moves Transform (accepts ints and floats).
    console_run(&mut t, &format!("tp(xs[{i1}], 10.5, -3)"));
    let tp_out = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!tp_out.is_error, "{tp_out:?}");
    assert_eq!(t.engine.world().get::<&Transform>(e1).unwrap().position, Vec2::new(10.5, -3.0));

    // tp on entity without Transform gives a clear error.
    console_run(&mut t, &format!("tp(xs[{i2}], 1, 2)"));
    let tp_err = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(tp_err.is_error, "{tp_err:?}");
    assert!(tp_err.output.contains("no Transform"), "{tp_err:?}");

    // Non-finite coordinates are rejected cleanly.
    console_run(&mut t, &format!("tp(xs[{i1}], float(\"inf\"), 0.0)"));
    let nf_err = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(nf_err.is_error && nf_err.output.contains("finite"), "{nf_err:?}");

    // mods lists module names and state.
    console_run(&mut t, "mods()");
    let mods_out = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!mods_out.is_error, "{mods_out:?}");
    assert!(mods_out.output.contains("$repl") && mods_out.output.contains("loaded"), "{mods_out:?}");

    // kill despawns entity.
    console_run(&mut t, &format!("kill(xs[{i2}])"));
    assert!(!t.resource::<ConsoleState>().history.back().unwrap().is_error);
    console_run(&mut t, "count()");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "1");

    // Stale entity gives a clear error for kill/inspect/components/tp.
    for call in ["inspect", "components", "kill"] {
        console_run(&mut t, &format!("{call}(xs[{i2}])"));
        let err = t.resource::<ConsoleState>().history.back().unwrap().clone();
        assert!(err.is_error, "{call}: {err:?}");
    }

    // Shadowing `help` works, and `:reset` restores it.
    console_run(&mut t, "var help = 1");
    console_run(&mut t, "help");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "1");
    console_run(&mut t, ":reset");
    console_run(&mut t, "help()");
    let after = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!after.is_error, "{after:?}");
    assert!(after.output.contains("entities()"), "{after:?}");
}

#[test]
fn colon_commands_help_history_clear_and_unknown() {
    let mut t = console_menu();
    console_run(&mut t, "var keep = 7");
    console_run(&mut t, ":help");
    let h = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!h.is_error && h.output.contains(":clear") && h.output.contains(":history"), "{h:?}");

    console_run(&mut t, ":history");
    let hist = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!hist.is_error && hist.output.contains("1: var keep = 7"), "{hist:?}");

    console_run(&mut t, ":clear");
    assert!(t.resource::<ConsoleState>().history.is_empty());
    // Session survives `:clear`.
    console_run(&mut t, "keep");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), "7");

    console_run(&mut t, ":bogus");
    let bad = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(bad.is_error && bad.output.contains(":bogus"), "{bad:?}");
}

#[test]
fn entities_output_is_bounded() {
    let mut t = console_menu();
    for _ in 0..MAX_ENTITIES + 20 {
        t.engine.world_mut().spawn(());
    }
    t.step(1);
    console_run(&mut t, "count()");
    assert_eq!(t.resource::<ConsoleState>().history.back().unwrap().output.trim(), (MAX_ENTITIES + 20).to_string());
    console_run(&mut t, "entities().len()");
    let e = t.resource::<ConsoleState>().history.back().unwrap().clone();
    assert!(!e.is_error, "{e:?}");
    assert!(e.output.contains("truncated"), "{e:?}");
    assert!(e.output.trim().ends_with(&MAX_ENTITIES.to_string()), "{e:?}");
}

#[test]
fn a_mod_without_console_grant_is_refused() {
    let mut t = console_menu();
    assert!(t.engine.api_index().namespace(NS).is_some());

    t.engine.set_mod_policy(|_: &ModRequest<'_>| Ok(Grant { namespaces: vec!["engine.log".into()], ..Grant::default() }));
    let src = "import console.count\nexport fn init() {\n    reg n\n    call console.count() -> n\n    ret\n}\n";
    let manifest = "[mod]\nid = \"sneaky\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [\"engine.log\", \"console\"]\n";
    let files = MemSource::new().with("mod.toml", manifest).with("src/main.efa", src);
    let err = t.engine.load_input(LoadInput::Folder { label: "sneaky", files: &files, assets: &[] }).expect_err("must be refused");
    let msg = err.to_string();
    assert!(msg.contains("console"), "expected grant refusal mentioning `console`, got: {msg}");
}

#[test]
fn console_update_exists_without_panic_when_no_state() {
    let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
    e.add_system(Stage::Update, console_update);
    e.run_frames(1, 1.0 / 60.0);
}
