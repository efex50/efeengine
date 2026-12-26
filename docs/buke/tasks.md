# Tasks: waiting and doing things over time

A task is a function that can pause. Tasks take turns; two never run at the same moment, so there are no locks.

```buke run
from std import time

func blink(name: str, times: int):
    for i in 0..times:
        print(f"{name} {i}")
        await time.sleep(0.01)

func main() -> int:
    spawn_task(blink, "lamp", 2)
    await time.sleep(0.05)
    print("done")
    return 0
```

```text
lamp 0
lamp 1
done
```

In the engine write `from engine import time` instead.

- You can wait for exactly two things: `await time.sleep(seconds)` and `await next_frame()`.
- `await` gives no value. To hand over a result, write to a variable or an object.
- `spawn_task(f, args...)` starts `f` in the next frame and returns `null`. There is no handle: to stop a task, let it test a variable.

## Where it is allowed

| Place | `await` | `spawn_task` |
|---|---|---|
| a task, and functions it calls | yes | yes |
| `main` of a standalone program | yes | yes |
| engine `init`, `frame`, `@script` `ready` and `update` | **no** | yes |
| `@provide`, constructors, functions given to `map`, `filter`, `sort` | no | no |
| developer console | no | no |

So in `frame` start a task instead of waiting:

```buke script
from engine import time, input

var busy := false

func dash():
    busy = true
    print("dash!")
    await time.sleep(0.8)
    busy = false

func frame(dt: float):
    if input.key_pressed("Space") and not busy:
        busy = true
        spawn_task(dash)
```

```buke error: `await` is not allowed
from std import time

class Door:
    func init():
        await time.sleep(1.0)
```

At most 64 tasks per module, and 32 of them continue per frame. After waiting, the world may have changed: test entities again with `world.alive(e)`.
