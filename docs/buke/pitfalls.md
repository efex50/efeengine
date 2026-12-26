# Pitfalls

What goes wrong when you write Büke as if it were Python. Start: [[SKILL]].

| Python habit | Büke |
|---|---|
| `x = 1` to create a variable | `var x := 1` (then `x = 2` to change it) |
| `def f():` | `func f():` |
| `lambda x: x + 1` | `fn(x): x + 1` |
| `True`, `False`, `None` | `true`, `false`, `null` |
| `range(3)` | `0..3` (the end is not included; there is no `..=`) |
| `a if c else b` | an `if` statement |
| `items.append(x)` | `items.push(x)` |
| `__init__` | `init` |
| `def m(self, x)` | `func m(x)`; `self` is there without declaring it |
| `super().m()` | `super.m()` |
| `isinstance(x, T)` | `x is T` |
| `x is None` | `x == null` |
| `s[1:3]`, `s.split()`, `s.upper()` | do not exist, see [[builtins]] |
| `[x * 2 for x in items]` | `map(fn(x): x * 2, items)` |
| `for i, v in enumerate(items)` | `for i in 0..len(items)` |
| `a < b < c` | `a < b and b < c` |
| `"n=" + 5` | `f"n={5}"` |
| `try` / `except` | does not exist; check first, an error stops the call |
| `global x` | not needed, a function can assign a top-level `var` |
| `import my_other_file` | does not exist, one script or mod is one file |

Also missing: `&`, `|`, `<<`, `;`, `++`, `with`, `yield`, tuples, sets and list slices.

## Mistakes the compiler finds

`:=` fixes the type. Use it by default; `var x = ...` or `var x: Any = ...` makes a variable that can change its type.

```buke error: mismatched types
var c := 5
c = "x"
```

An `int` does not take a `float`:

```buke error: mismatched types
var i: int = 1.5
```

Indent with spaces, never with tabs.

A `fn` with several lines cannot stand inside brackets. Bind it to a variable first:

```buke run
var twice := fn(x: int) -> int:
    var y := x * 2
    return y
print(map(twice, [1, 2]))
```

```text
[2, 4]
```

## Mistakes that show up only when it runs

- `d["missing"]` stops the program. Use `d.get("missing", 0)` or `d.has("missing")`.
- `items[len(items)]`, `items.pop()` on an empty list and `items.remove(x)` without such an `x` stop the program.
- `int("x")` stops the program. There is no way to test a text first.
- `7 / 2` is `3.5`, always a `float`. Use `//` for whole numbers.
- `world.get` gives `null` when the entity has no such component. Test it, always: [[engine-api]].
- Vectors and components are **values**: `var t := world.get(e, Transform)` is a copy. Nothing changes in the world until `world.set(e, t)`.
- An endless loop runs out of budget and is stopped. To wait, use [[tasks]].
