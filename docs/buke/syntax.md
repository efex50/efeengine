# Syntax

Variables, types and control flow. Coming from Python? Read [[pitfalls]] first.

## Variables

```buke run
const SPEED := 160.0        # never changes
var hp := 100               # type taken from the value: int
var name: str = "Efe"       # type written out
var anything: Any = 1       # can change its type
anything = "now text"
print(SPEED, hp, name, anything)
```

```text
160.0 100 Efe now text
```

## Types

| Type | Notes |
|---|---|
| `int` | 64 bit; going past the end is an error, it does not wrap |
| `float` | 64 bit; an `int` is accepted where a `float` is expected |
| `bool`, `str`, `bytes` | text cannot be changed in place |
| `List`, `List[int]` | `[1, 2]` |
| `Dict`, `Dict[str, int]` | `{"a": 1}`, keeps insertion order; an `Entity` can be a key, lists and dicts cannot |
| `Vec2`, `Vec3`, `Vec4` | values, copied on assignment; fields `x y z w` |
| `Entity` | see [[engine-api]] |
| `Callable` | a function, see [[functions]] |
| your classes | references, see [[classes]] |
| `Any` | unknown, checked while running |

There is no type for "a value or `null`" (no `int?`). A function that may return `null` has no return type, and its caller tests `x == null`. Component and event fields use the exact types `i32`, `f32`, ... ([[mods]]); they read as `int` and `float`.

`Vec2` has arithmetic (`v * 2.0`, `2.0 * v`, `a + b`), `length()`, `normalized()` and `dot(b)`. `Vec3` and `Vec4` only have their fields: compute per component.

## Operators

`+ - * / // % **`, `& | ^ ~ << >>`, `== != < <= > >=`, `and or not`, `in`, `is`, `is not`, and `+= -= *= /= //= %= &= |= ^= <<= >>=`. `/` always gives a `float`, also for two `int`s. `//` and `%` round down, like Python.

Bit operators work on `int` only (64-bit signed two's complement; not `float` or `bool` — use `and`/`or`/`not` for booleans or `int(...)`). Like Python and GDScript, they bind tighter than comparisons (`a & b == c` parses as `(a & b) == c`) and looser than `+ -`. From lowest to highest: `|`, `^`, `&`, `<< >>`, `+ -`, `* / // %`, unary `- + ~`, `**`. `>>` is arithmetic (keeps the sign bit: `-8 >> 1` is `-4`). Shift counts outside `0..63` stop the program (or fail to compile in a constant expression). For a logical right shift of `x` by `n` in `1..63`, write `(x >> n) & ~(-1 << (64 - n))`.

```buke run
var flags := 0b0010
flags |= 1 << 3
print(flags & 8 == 8, ~0, -8 >> 1)
```

```text
true -1 -4
```

Empty and zero values are false: `0`, `0.0`, `""`, `[]`, `{}`, `null`.

## Control flow

```buke run
for i in 0..3:
    if i == 1:
        continue
    print(i)

var n := 2
while n > 0:
    n -= 1

for key, value in {"a": 1, "b": 2}:
    print(f"{key}={value}")

for letter in "hi":
    print(letter)

match n:
    0:
        print("zero")
    1, 2:
        print("small")
    _:
        print("other")
```

```text
0
2
a=1
b=2
h
i
zero
```

`for x in list` gives the elements, `for k in dict` the keys. `for a, b in` works for a `Dict` only.

## Type tests

Inside `if x is T:` the variable has that type:

```buke run
func describe(x: Any) -> str:
    if x is int:
        return f"number {x + 1}"
    if x is List:
        return f"list of {len(x)}"
    return "something else"

print(describe(1), describe([1, 2]), describe(null))
```

```text
number 2 list of 2 something else
```

This works for plain local variables, not for `self.x` or top-level variables: copy those to a local first.

## Text

```buke run
var score := 7
print(f"{score:03d} {3.14159:.2f} {255:x} {'left':<6}|")
print(f"{'quoted'!r} {{braces}}")
print("""two
lines""")
```

```text
007 3.14 ff left  |
'quoted' {braces}
two
lines
```

Comments start with `#`. A `"""text"""` as the first line of a function or class is its documentation.
