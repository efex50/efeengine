# Standalone programs

`efescript run program.buke` runs a file without the engine. Order: top-level code, then `init()`, then `main()`. All of them are optional. What `main` returns is the exit code.

```buke run
from std import math, time

func main() -> int:
    var start := time.now_ms()
    print(math.sqrt(16.0), math.clamp(5.0, 0.0, 1.0))
    print(time.now_ms() >= start)
    return 0
```

```text
4.0 1.0
true
```

Engine imports, `frame`, `@script`, `@component`, `@event` and `@provide` are not allowed here.

| Module | Functions |
|---|---|
| `std` | `exit(code)`, `print(text)`, `println(text)`, `read_line(buffer)` |
| `std.time` | `now_ms()`, `unix_ms()`; `await time.sleep(s)` in [[tasks]] |
| `std.math` | `sqrt sin cos tan asin acos atan atan2 floor ceil round trunc pow exp log log10 clamp lerp`, `pi()`, `tau()` |
| `std.fs` | `read_file(path, buffer)`, `write_file(path, data)` |

Import them with `from std import math`; `std.math.sqrt(x)` without that does not work.

## Files

Only with `--fs-root DIR`, and only below that folder. Data is `bytes`, not text:

```buke compile
from std import fs

func read_text(path: str) -> str:
    var buffer := bytes(4096)
    var n := fs.read_file(path, buffer)
    if n < 0:               # -1 error, -2 not allowed
        return ""
    var text := bytes(n)    # there are no slices: copy the part that was read
    for i in 0..n:
        text[i] = buffer[i]
    return str(text)

func main() -> int:
    if fs.write_file("note.txt", bytes("hello")) != 0:
        print("cannot write")
        return 1
    print(read_text("note.txt"))
    return 0
```

## Exit codes and options

`main`'s value or `std.exit(code)`; 2 the program does not compile; 3 it stopped with an error or ran out of budget.

| Option | Default |
|---|---|
| `--budget N` | 10,000,000 steps |
| `--heap-bytes N` | 16 MiB |
| `--fs-root DIR` | no files |
| `--allow-stdin` | `read_line` finds nothing |
