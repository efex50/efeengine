# Input, time, random, math, log

The per-frame helpers of `engine`.

```buke script
from engine import input, time, random, math, log

var wait := 0.0

func init():
    random.seed(42)

func frame(dt: float):
    wait -= dt
    if input.key_pressed("Space") and wait <= 0.0:
        wait = 0.5
        var angle := random.f32() * 6.28318
        var dir := Vec2(math.cos(angle), math.sin(angle))
        log.info(f"shot at {time.elapsed():.1f}s towards {dir.x:.2f}, {dir.y:.2f}")
```

## input

| Call | True or value when |
|---|---|
| `input.key_down(name)` | held |
| `input.key_pressed(name)` | went down this frame |
| `input.key_released(name)` | went up this frame |
| `input.mouse_down(button)` | 0 left, 1 middle, 2 right, 3 back, 4 forward |
| `input.mouse_x()`, `input.mouse_y()` | `float`, window pixels, y down |

Key names (case does not matter):

- `A`..`Z`, `0`..`9` (also `Key0`..`Key9`), `F1`..`F24`
- `Up Down Left Right Space Enter Escape Tab Backspace Delete Insert Home End PageUp PageDown`
- `LShift RShift LCtrl RCtrl LAlt RAlt LMeta RMeta CapsLock ScrollLock NumLock Pause PrintScreen`
- `Numpad0`..`Numpad9`, `NumpadAdd NumpadSubtract NumpadMultiply NumpadDivide NumpadEnter NumpadDecimal`
- `Minus Equal LeftBracket RightBracket Backslash Semicolon Apostrophe Comma Period Slash Grave`

A misspelt name is never down, without any error. Keys are physical US-layout positions.
Scripts see the keys even while a UI text field has focus. There is no gamepad access, no mouse
wheel and no window size, so turning the mouse position into world coordinates needs a function
from the game. There is no mouse "pressed" either: keep last frame's `mouse_down` yourself.

## time

| Call | |
|---|---|
| `time.delta()` | seconds since the previous frame (same as `dt`) |
| `time.fixed_delta()` | fixed step length |
| `time.elapsed()` | seconds since the engine started |
| `time.frame()` | frame number |
| `await time.sleep(s)` | only inside a task: [tasks](../../buke/tasks.md) |

## random

`random.f32()` is in `0.0 <= x < 1.0`, `random.range(n)` is a whole number in `0 .. n-1` (0 if
`n <= 0`), `random.seed(n)` restarts. Each module has its own stream and gets the **same numbers
in every run** unless it seeds with something that changes.

## math

Scalar `f32` math functions (arguments and results convert through `float`):

- Trigonometry (radians): `sin(x)`, `cos(x)`, `tan(x)`, `asin(x)`, `acos(x)`, `atan(x)`, `atan2(y, x)`
- Roots, powers, logs: `sqrt(x)`, `abs(x)`, `pow(a, b)`, `exp(x)`, `ln(x)`, `log(x)` (natural log, same as `ln`), `log10(x)`, `hypot(a, b)`
- Rounding and sign: `floor(x)`, `ceil(x)`, `round(x)` (halfway away from zero), `trunc(x)`, `fract(x)`, `rem_euclid(a, b)`, `sign(x)` (`0.0` for `+0.0`/`-0.0`)
- Bounds and interpolation: `min(a, b)`, `max(a, b)`, `clamp(x, lo, hi)` (returns `x` if `lo > hi` or either bound is NaN, `NaN` if `x` is NaN), `lerp(a, b, t)`, `inverse_lerp(a, b, value)` (`0.0` if `a == b`), `smoothstep(edge0, edge1, x)`
- Angles and constants: `to_degrees(x)`, `to_radians(x)`, `pi()`, `tau()`

`sqrt`, `abs`, `floor`, `ceil`, `trunc`, `fract`, `sign`, `min`, `max`, `clamp`, `lerp`, `pi` and `tau` compile to VM instructions with no host call.
`Vec2` has `length()`, `normalized()`, `dot(b)`.

## log

`log.info(text)`, `log.warn(text)`, `log.error(text)`; `print(...)` also goes to the engine log,
prefixed with the module name.

Full signatures: [input](../reference/buke/engine/engine.input.md), [time](../reference/buke/engine/engine.time.md),
[random](../reference/buke/engine/engine.random.md), [math](../reference/buke/engine/engine.math.md),
[log](../reference/buke/engine/engine.log.md). Neighbours: [world](world.md), [recipes](recipes.md).
