# Built-ins

Everything that exists without an import. If a name is not here, it does not exist. Engine functions: [[engine-api]]. `std`: [[standalone]].

## Functions

| Call | Result |
|---|---|
| `print(a, b, ...)` | writes a line; values are separated by a space |
| `len(x)` | of a `str` (characters), `bytes`, `List` or `Dict` |
| `str(x)`, `repr(x)` | text; `repr` puts quotes around strings |
| `int(x)`, `float(x)` | converts; `int(3.9)` is `3`; text that is no number stops the program |
| `bytes(n)`, `bytes(text)` | `n` zero bytes, or the text as UTF-8; `str(b)` goes back |
| `abs(x)`, `min(a, b)`, `max(a, b)` | |
| `map(f, items)`, `filter(f, items)` | new `List`; **the function comes first** |
| `sorted(items, key)` | new sorted `List`; `key` is optional |
| `type_of(x)` | a number, not a name; prefer `x is T` |
| `Vec2(x, y)`, `Vec3(x, y, z)`, `Vec4(x, y, z, w)` | |
| `spawn_task(f, args...)` | see [[tasks]] |

Roots and powers need no import: `(x * x + y * y) ** 0.5`. For `sin` and friends use `engine.math` ([[engine-api]]) or `std.math` ([[standalone]]).

## Methods

| Type | Methods |
|---|---|
| `List` | `push(x)` `pop()` `pop(i)` `remove(x)` `copy()` `sort()` `sort(key)` `len()` `is_empty()` |
| `Dict` | `get(k, default)` `has(k)` `remove(k)` `keys()` `len()` `is_empty()` |
| `str` | `len()` `is_empty()` |
| `bytes` | `len()` `is_empty()` |

There is no `values()`, `items()`, `insert()`, `clear()`, `join()`, `split()` or `find()`. Use loops.

```buke run
var items := [3, 1, 2]
items.push(5)
items.sort()
print(items, items[0], items[-1], 5 in items)
print(map(fn(x): x * 10, items))
print(sorted(items, fn(x): -x))

var bag: Dict[str, int] = {"gold": 1}
bag["gold"] += 1
print(bag.get("silver", 0), bag.has("gold"), bag)

var joined := ""
for x in items:
    if joined != "":
        joined += ","
    joined += str(x)
print(joined)
```

```text
[1, 2, 3, 5] 1 5 true
[10, 20, 30, 50]
[5, 3, 2, 1]
0 true {'gold': 2}
1,2,3,5
```

Text: `text[0]`, `text[-1]`, `"b" in text`, `"-" * 3` and `+` work.

## Limits

One string or `bytes`: 1 MiB. One `List` or `Dict`: 65,536 elements. All objects of a module together: 16 MiB. Going over a limit stops the call.
