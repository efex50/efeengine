//! The input script of a capture: `<seconds> <command> ...`, one per line or separated by `;`.
//!
//! ```text
//! 0.5 key Enter           # tap (held 0.1 s)
//! 1.0 key D 1.5           # hold for 1.5 s
//! 1.2 key ctrl+shift+S
//! 2.0 move 400 300        # pointer, physical pixels from the top-left
//! 2.0 click 400 300 right # left (default), right or middle
//! 2.5 drag 100 100 300 200 0.5
//! 2.8 look 120 -40 0.5   # relative motion, no button held (optional secs, default 0)
//! 3.0 wheel -2            # lines, + is up
//! 3.5 text hello world
//! 4.0 shot menu           # saves menu.png
//! ```

use crate::engine::input::{ElementState, InputEventKind, Key, KeyCode, Modifiers, MouseButton, NamedKey, WheelUnit};

/// Seconds a tapped key or clicked button stays down.
const TAP: f64 = 0.1;
/// The pointer arrives this long before a click, so hover state exists when the button goes down.
const HOVER: f64 = 0.05;
/// Pointer steps of a `drag`, per second.
const DRAG_RATE: f64 = 60.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Input(InputEventKind),
    /// Save a screenshot under this name (no extension).
    Shot(String),
}

/// Actions with their time in seconds, sorted by time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Script {
    pub actions: Vec<(f64, Action)>,
}

/// An action emitted by `parse_line` before the final sort and delta pass.
enum Parsed {
    Action(Action),
    /// Relative mouse motion whose delta is fixed (must not be recomputed from `pos`).
    Look {
        dx: f32,
        dy: f32,
    },
}

impl Script {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Vec::new();
        for raw in text.split(['\n', ';']) {
            let line = raw.split('#').next().unwrap_or("").trim();
            if !line.is_empty() {
                parse_line(line, &mut out).map_err(|e| format!("input script, {line:?}: {e}"))?;
            }
        }
        // Stable: simultaneous actions keep the order they were written in.
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Absolute deltas depend on the final order; `look` keeps its exact relative delta and
        // leaves `pos` at the last known pointer position (or `(0.0, 0.0)` before any `move`).
        let mut last: Option<(f32, f32)> = None;
        let actions = out
            .into_iter()
            .map(|(t, p)| match p {
                Parsed::Look { dx, dy } => {
                    let pos = last.unwrap_or((0.0, 0.0));
                    (t, Action::Input(InputEventKind::MouseMotion { pos, delta: (dx, dy) }))
                }
                Parsed::Action(Action::Input(InputEventKind::MouseMotion { pos, .. })) => {
                    let delta = last.map_or((0.0, 0.0), |l| (pos.0 - l.0, pos.1 - l.1));
                    last = Some(pos);
                    (t, Action::Input(InputEventKind::MouseMotion { pos, delta }))
                }
                Parsed::Action(a) => (t, a),
            })
            .collect();
        Ok(Self { actions })
    }
}

fn number(s: Option<&&str>, what: &str) -> Result<f64, String> {
    let s = s.ok_or_else(|| format!("missing {what}"))?;
    s.parse().ok().filter(|v: &f64| v.is_finite()).ok_or_else(|| format!("{what}: {s:?} is not a number"))
}

fn duration(s: Option<&&str>, default: f64) -> Result<f64, String> {
    let d = if s.is_some() { number(s, "duration")? } else { default };
    if d >= 0.0 { Ok(d) } else { Err("the duration is negative".into()) }
}

fn motion(x: f64, y: f64) -> Action {
    Action::Input(InputEventKind::MouseMotion { pos: (x as f32, y as f32), delta: (0.0, 0.0) })
}

fn button(button: MouseButton, state: ElementState, x: f64, y: f64) -> Action {
    Action::Input(InputEventKind::MouseButton { button, state, pos: (x as f32, y as f32) })
}

fn parse_line(line: &str, out: &mut Vec<(f64, Parsed)>) -> Result<(), String> {
    use ElementState::{Pressed, Released};
    let push = |out: &mut Vec<(f64, Parsed)>, t: f64, a: Action| out.push((t, Parsed::Action(a)));
    let words: Vec<&str> = line.split_whitespace().collect();
    let at = number(words.first(), "time")?;
    if at < 0.0 {
        return Err("the time is negative".into());
    }
    let cmd = *words.get(1).ok_or("missing command")?;
    let args = &words[2..];
    let max = match cmd {
        "key" | "move" => 2,
        "click" | "look" => 3,
        "drag" => 5,
        "wheel" | "shot" => 1,
        _ => usize::MAX,
    };
    if args.len() > max {
        return Err(format!("too many arguments for `{cmd}`"));
    }
    match cmd {
        "key" => {
            let hold = duration(args.get(1), TAP)?;
            let combo = args.first().ok_or("missing key name")?;
            let mut parts: Vec<&str> = combo.split('+').collect();
            let name = parts.pop().unwrap_or_default();
            let code = KeyCode::from_name(name)
                .ok_or_else(|| format!("unknown key {name:?} (names as in KeyCode: A, 1, Space, Enter, Left, LShift, F1)"))?;
            let mut mods = Modifiers::NONE;
            let mut held = Vec::new();
            for p in parts {
                let (c, m) = match p.to_ascii_lowercase().as_str() {
                    "ctrl" => (KeyCode::LCtrl, Modifiers::LCTRL),
                    "shift" => (KeyCode::LShift, Modifiers::LSHIFT),
                    "alt" => (KeyCode::LAlt, Modifiers::LALT),
                    "meta" => (KeyCode::LMeta, Modifiers::LMETA),
                    _ => return Err(format!("unknown modifier {p:?} (ctrl, shift, alt, meta)")),
                };
                mods |= m;
                held.push(c);
            }
            let key = |c: KeyCode, state, mods| Action::Input(InputEventKind::key(c, logical(c), state, false, mods));
            out.extend(held.iter().map(|&c| (at, Parsed::Action(key(c, Pressed, mods)))));
            push(out, at, key(code, Pressed, mods));
            push(out, at + hold, key(code, Released, mods));
            out.extend(held.iter().rev().map(|&c| (at + hold, Parsed::Action(key(c, Released, Modifiers::NONE)))));
        }
        "move" => push(out, at, motion(number(args.first(), "x")?, number(args.get(1), "y")?)),
        "click" => {
            let (x, y) = (number(args.first(), "x")?, number(args.get(1), "y")?);
            let b = match args.get(2).copied().unwrap_or("left") {
                "left" => MouseButton::Left,
                "right" => MouseButton::Right,
                "middle" => MouseButton::Middle,
                b => return Err(format!("unknown button {b:?} (left, right, middle)")),
            };
            push(out, (at - HOVER).max(0.0), motion(x, y));
            push(out, at, button(b, Pressed, x, y));
            push(out, at + TAP, button(b, Released, x, y));
        }
        "drag" => {
            let n = |i: usize, w| number(args.get(i), w);
            let (x1, y1, x2, y2) = (n(0, "x1")?, n(1, "y1")?, n(2, "x2")?, n(3, "y2")?);
            let secs = duration(args.get(4), 0.5)?;
            push(out, (at - HOVER).max(0.0), motion(x1, y1));
            push(out, at, button(MouseButton::Left, Pressed, x1, y1));
            let steps = (secs * DRAG_RATE).ceil().clamp(1.0, 10_000.0) as u32;
            for i in 1..=steps {
                let k = i as f64 / steps as f64;
                push(out, at + secs * k, motion(x1 + (x2 - x1) * k, y1 + (y2 - y1) * k));
            }
            push(out, at + secs, button(MouseButton::Left, Released, x2, y2));
        }
        "look" => {
            let (dx, dy) = (number(args.first(), "dx")?, number(args.get(1), "dy")?);
            let secs = duration(args.get(2), 0.0)?;
            if secs == 0.0 {
                out.push((at, Parsed::Look { dx: dx as f32, dy: dy as f32 }));
            } else {
                let steps = (secs * DRAG_RATE).ceil().clamp(1.0, 10_000.0) as u32;
                let (target_x, target_y) = (dx as f32, dy as f32);
                let (mut acc_x, mut acc_y) = (0.0f32, 0.0f32);
                for i in 1..=steps {
                    let k = i as f64 / steps as f64;
                    let (nx, ny) = if i == steps { (target_x, target_y) } else { ((dx * k) as f32, (dy * k) as f32) };
                    let (step_x, step_y) = (nx - acc_x, ny - acc_y);
                    acc_x += step_x;
                    acc_y += step_y;
                    out.push((at + secs * k, Parsed::Look { dx: step_x, dy: step_y }));
                }
            }
        }
        "wheel" => {
            let y = number(args.first(), "lines")? as f32;
            push(out, at, Action::Input(InputEventKind::MouseWheel { delta: (0.0, y), unit: WheelUnit::Line }));
        }
        "text" => {
            // The rest of the line, inner spaces included.
            let text = line.split_once("text").map_or("", |(_, r)| r.trim());
            if text.is_empty() {
                return Err("missing text".into());
            }
            push(out, at, Action::Input(InputEventKind::Text(text.to_owned())));
        }
        "shot" => {
            let name = *args.first().ok_or("missing name")?;
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                return Err("a screenshot name has only letters, digits, `_` and `-`".into());
            }
            push(out, at, Action::Shot(name.to_owned()));
        }
        _ => return Err(format!("unknown command {cmd:?} (key, move, click, drag, look, wheel, text, shot)")),
    }
    Ok(())
}

/// The logical key of a physical one on a US layout (UIs look at it for Enter, arrows, ...).
fn logical(c: KeyCode) -> Key {
    use KeyCode as K;
    use NamedKey as N;
    let named = match c {
        K::Enter | K::NumpadEnter => N::Enter,
        K::Tab => N::Tab,
        K::Space => N::Space,
        K::Escape => N::Escape,
        K::Backspace => N::Backspace,
        K::Delete => N::Delete,
        K::Insert => N::Insert,
        K::Home => N::Home,
        K::End => N::End,
        K::PageUp => N::PageUp,
        K::PageDown => N::PageDown,
        K::Up => N::ArrowUp,
        K::Down => N::ArrowDown,
        K::Left => N::ArrowLeft,
        K::Right => N::ArrowRight,
        K::LShift | K::RShift => N::Shift,
        K::LCtrl | K::RCtrl => N::Control,
        K::LAlt | K::RAlt => N::Alt,
        K::LMeta | K::RMeta => N::Meta,
        _ => {
            let name = c.name();
            if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse().ok()).and_then(N::function_key) {
                return Key::Named(n);
            }
            let ch = name.strip_prefix("Key").unwrap_or(name);
            let symbol = match c {
                K::Minus => "-",
                K::Equal => "=",
                K::Comma => ",",
                K::Period => ".",
                K::Slash => "/",
                K::Semicolon => ";",
                K::Apostrophe => "'",
                K::LeftBracket => "[",
                K::RightBracket => "]",
                K::Backslash => "\\",
                K::Grave => "`",
                _ if ch.len() == 1 => ch,
                _ => return Key::Unidentified,
            };
            return Key::character(symbol);
        }
    };
    Key::Named(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_holds_and_modifiers() {
        let s = Script::parse("1 key ctrl+S 0.5\n0.5 key Enter # menu").unwrap();
        let keys: Vec<_> = s
            .actions
            .iter()
            .map(|(t, a)| match a {
                Action::Input(InputEventKind::Key { physical, logical, state, mods, .. }) => {
                    (*t, *physical, logical.clone(), *state == ElementState::Pressed, mods.ctrl())
                }
                a => panic!("{a:?}"),
            })
            .collect();
        let ctrl = Key::Named(NamedKey::Control);
        assert_eq!(
            keys,
            [
                (0.5, KeyCode::Enter, Key::Named(NamedKey::Enter), true, false),
                (0.6, KeyCode::Enter, Key::Named(NamedKey::Enter), false, false),
                (1.0, KeyCode::LCtrl, ctrl.clone(), true, true),
                (1.0, KeyCode::S, Key::character("s"), true, true),
                (1.5, KeyCode::S, Key::character("s"), false, true),
                (1.5, KeyCode::LCtrl, ctrl, false, false),
            ]
        );
    }

    #[test]
    fn pointer_text_and_shots() {
        let s = Script::parse("0 move 10 10; 1 click 30 20; 2 text a  b; 3 shot menu; 4 drag 0 0 10 0 0.05").unwrap();
        assert!(matches!(&s.actions[1].1, Action::Input(InputEventKind::MouseMotion { pos: (30.0, 20.0), delta: (20.0, 10.0) })));
        assert!(s.actions[1].0 < 1.0, "the pointer arrives before the button");
        assert!(s.actions.contains(&(2.0, Action::Input(InputEventKind::Text("a  b".into())))));
        assert!(s.actions.contains(&(3.0, Action::Shot("menu".into()))));
        assert!(matches!(
            &s.actions.last().unwrap().1,
            Action::Input(InputEventKind::MouseButton { state: ElementState::Released, pos: (10.0, 0.0), .. })
        ));
    }

    #[test]
    fn errors_name_the_line() {
        for bad in [
            "key A",
            "1",
            "1 key Nope",
            "1 key hyper+A",
            "1 click 5",
            "1 click 1 2 side",
            "-1 key A",
            "1 key A -2",
            "1 shot ../x",
            "1 fly",
            "1 move 1 2 3",
            "1 look 10",
            "1 look 1 2 -1",
            "1 look 1 2 3 4",
            "1 text",
        ] {
            let e = Script::parse(bad).unwrap_err();
            assert!(e.contains(bad), "{e}");
        }
        let unknown = Script::parse("1 fly").unwrap_err();
        for cmd in ["key", "move", "click", "drag", "look", "wheel", "text", "shot"] {
            assert!(unknown.contains(cmd), "unknown command error missing {cmd}: {unknown}");
        }
        assert_eq!(Script::parse(" # nothing\n;"), Ok(Script::default()));
    }

    #[test]
    fn look_emits_exact_relative_motion_without_buttons() {
        // Instant look (no secs) before any move keeps pos at (0, 0) and exact delta.
        let s = Script::parse("0.5 look 120 -40").unwrap();
        assert_eq!(s.actions, vec![(0.5, Action::Input(InputEventKind::MouseMotion { pos: (0.0, 0.0), delta: (120.0, -40.0) }))]);

        // Smooth look spreads at 60 Hz with no button events and sums bit-exactly to (dx, dy).
        for (dx, dy, secs) in [(100.0, -73.0, 1.0), (1.0, 1.0, 0.7), (1000.0, -0.5, 2.0), (300.0, 150.0, 0.0)] {
            let text = if secs == 0.0 { format!("1.0 look {dx} {dy} 0") } else { format!("1.0 look {dx} {dy} {secs}") };
            let s = Script::parse(&text).unwrap();
            let want_steps = if secs == 0.0 { 1 } else { (secs * DRAG_RATE).ceil().clamp(1.0, 10_000.0) as usize };
            assert_eq!(s.actions.len(), want_steps, "{text}");
            let (mut sum_x, mut sum_y) = (0.0f32, 0.0f32);
            for (t, a) in &s.actions {
                assert!(*t >= 1.0 && *t <= 1.0 + secs + 1e-12, "{text}: time {t}");
                match a {
                    Action::Input(InputEventKind::MouseMotion { pos: (0.0, 0.0), delta: (x, y) }) => {
                        sum_x += x;
                        sum_y += y;
                    }
                    other => panic!("unexpected action {other:?}"),
                }
            }
            assert_eq!((sum_x, sum_y), (dx as f32, dy as f32), "{text}");
        }

        // Ordering with move: look keeps its delta and does not shift the baseline of a later move.
        let s = Script::parse("1.0 move 100 50; 0.5 look 20 10; 1.5 look 5 -5; 2.0 move 110 70").unwrap();
        assert_eq!(
            s.actions,
            vec![
                (0.5, Action::Input(InputEventKind::MouseMotion { pos: (0.0, 0.0), delta: (20.0, 10.0) })),
                (1.0, Action::Input(InputEventKind::MouseMotion { pos: (100.0, 50.0), delta: (0.0, 0.0) })),
                (1.5, Action::Input(InputEventKind::MouseMotion { pos: (100.0, 50.0), delta: (5.0, -5.0) })),
                (2.0, Action::Input(InputEventKind::MouseMotion { pos: (110.0, 70.0), delta: (10.0, 20.0) })),
            ]
        );
    }
}
