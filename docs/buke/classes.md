# Classes

```buke run
class Creature:
    var name: str
    var hp: float = 100.0
    var tags := []

    func init(name: str, hp: float = 100.0):
        self.name = name
        self.hp = hp

    func hit(amount: float):
        self.hp = max(self.hp - amount, 0.0)

class Boss(Creature):
    var phase: int = 1

    func init(name: str):
        super.init(name, 200.0)

    func hit(amount: float):
        super.hit(amount * 0.5)
        if self.hp < 160.0:
            self.phase = 2

var b := Boss("Golem")
b.hit(100.0)
print(b.name, b.hp, b.phase, b is Creature)

var attack := b.hit
attack(10.0)
print(b.hp)
```

```text
Golem 150.0 2 true
145.0
```

- Every field is declared with `var` in the class body. `obj.new_field = 1` is an error.
- `self` is never in the parameter list, but always written in the body: `self.hp`.
- If the parent has an `init`, then `super.init(...)` must be the first line of yours.
- A default like `[]` is made anew for each object, unlike in Python.
- One parent at most. Methods of the child replace those of the parent.
- Objects are references: after `var q := p` both are the same object, and `==` asks exactly that.
- A field whose type is a class starts as `null` unless you set it.
- No static methods, properties, operator methods or private fields.

Classes with `@script`, `@component` or `@event` follow extra rules: [[game-scripts]], [[mods]].
