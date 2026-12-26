# Functions and closures

```buke run
func damage(base: float, armor: float = 0.0, crit: bool = false) -> float:
    """Damage after armor."""
    var net := max(base - armor, 1.0)
    if crit:
        net *= 2.0
    return net

print(damage(10.0), damage(10.0, crit = true), damage(10.0, 3.0))
```

```text
10.0 20.0 7.0
```

Parameters without a type are `Any`. There is no `*args`.

## Functions as values

```buke run
func make_counter(start: int) -> Callable:
    var n := start
    func step(by: int = 1) -> int:
        n += by
        return n
    return step

var c := make_counter(10)
print(c(), c(5))

var double := fn(x: int) -> int: x * 2
print(double(4))

var jobs: List[Callable] = []
for i in 0..3:
    jobs.push(fn() -> int: i)
print(jobs[0](), jobs[2]())
```

```text
11 16
8
0 2
```

- A closure shares the variable, it does not copy it. Each turn of a loop has its own variable, so `jobs[0]` really gives `0`.
- Through a `Callable` you can only pass positional arguments: `c(by = 5)` is an error.
- `print`, `len` and the engine functions are not values. Wrap them: `fn(x): print(x)`.
- `obj.method` without a call is a value too, and it remembers `obj` ([[classes]]).
- A `fn` with several lines goes into a variable first ([[pitfalls]]).
