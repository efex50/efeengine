# std: standalone programs

`std.*` exists only for programs run with `efescript run file.buke`. Scripts in the engine cannot
import it (`unknown namespace`), and standalone programs cannot import `engine`.
Program layout, exit codes and options: [standalone](../../buke/standalone.md).

```buke run
from std import math, time

func main() -> int:
    var start := time.now_ms()
    print(math.floor(math.sqrt(17.0)), math.lerp(0.0, 10.0, 0.25))
    print(math.pow(2.0, 10.0), math.clamp(7.0, 0.0, 5.0))
    print(time.now_ms() >= start)
    return 0
```

```text
4.0 2.5
1024.0 5.0
true
```

## Modules

| Import | Functions |
|---|---|
| `import std` | `std.println(s)`, `std.print(s)` (no newline), `std.read_line(buffer)`, `std.exit(code)`, `std.play_sound(path)`, `std.print_i64(v)`, `std.print_f64(v)`, `std.print_char(c)` |
| `from std import math` | `sqrt sin cos tan asin acos atan atan2 floor ceil round trunc pow exp log log10 clamp lerp pi() tau()` |
| `from std import time` | `now_ms()` (monotonic), `unix_ms()`; `await time.sleep(seconds)` |
| `from std import fs` | `read_file(path, buffer)`, `write_file(path, data)` |

```buke compile
import std
from std import fs

func main() -> int:
    var line := bytes(128)
    var n := std.read_line(line)            # -1 at end of input; needs --allow-stdin
    if n >= 0:
        var text := bytes(n)                # no slices: copy the part that was read
        for i in 0..n:
            text[i] = line[i]
        fs.write_file("last.txt", text)     # 0 ok, -1 I/O error, -2 not allowed
    if std.play_sound("beep.ogg") != 0:     # waits until the sound ends
        std.println("no sound")
    return 0
```

Traps:

- `fs` works only with `--fs-root DIR`; without it every call returns -2.
- `read_file` returns the bytes copied, at most the buffer size, not the file size.
- `math` functions return `float`, `floor` and `round` too: use `int(...)` for a whole number.
- `std.print` takes a `str`; the built-in `print(a, b)` takes anything.

Full signatures: [std](../reference/buke/std/std.md), [math](../reference/buke/std/std.math.md),
[time](../reference/buke/std/std.time.md), [fs](../reference/buke/std/std.fs.md). Neighbour: [index](index.md).
