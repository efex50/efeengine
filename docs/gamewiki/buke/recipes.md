# Büke recipes

Short complete game scripts. APIs: [world](world.md), [events](events.md), [ui](ui.md), [audio](audio.md).

## Move with the keys

```buke script
from engine import world, input, Transform, Velocity, Sprite

var player: Entity

func init():
    player = world.spawn()
    world.insert(player, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(player, Velocity())
    world.insert(player, Sprite(color = Vec4(0.3, 0.8, 1.0, 1.0), size = Vec2(16.0, 16.0)))

func frame(dt: float):
    var dir := Vec2(0.0, 0.0)
    if input.key_down("D"):
        dir.x += 1.0
    if input.key_down("A"):
        dir.x -= 1.0
    if input.key_down("W"):
        dir.y += 1.0
    if input.key_down("S"):
        dir.y -= 1.0
    if dir.length() > 0.0:
        dir = dir.normalized()
    world.set(player, Velocity(linear = dir * 120.0))
```

## Camera follows an entity

```buke script
from engine import world, Transform, Camera

var target: Entity
var camera: Entity

func init():
    target = world.spawn()
    world.insert(target, Transform(position = Vec2(200.0, 0.0), scale = Vec2(1.0, 1.0)))
    camera = world.spawn()                       # remove if the game already has a camera
    world.insert(camera, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(camera, Camera(zoom = 2.0, active = 1, near = -1000.0, far = 1000.0))

func frame(dt: float):
    var goal := world.get(target, Transform)
    var cam := world.get(camera, Transform)
    if goal == null or cam == null:
        return
    cam.position = cam.position + (goal.position - cam.position) * min(8.0 * dt, 1.0)
    world.set(camera, cam)
```

## Timer and spawn wave

Stay well under the spawn pool: a few entities per frame ([world](world.md)).

```buke script
from engine import world, random, Transform, Sprite

var until_wave := 1.0
var queued := 0

func spawn_enemy():
    var e := world.spawn()
    var at := Vec2(random.f32() * 400.0 - 200.0, random.f32() * 300.0 - 150.0)
    world.insert(e, Transform(position = at, scale = Vec2(1.0, 1.0)))
    world.insert(e, Sprite(color = Vec4(1.0, 0.3, 0.3, 1.0), size = Vec2(12.0, 12.0)))

func frame(dt: float):
    until_wave -= dt
    if until_wave <= 0.0:
        until_wave += 5.0
        queued += 100
    for i in 0..min(queued, 20):
        spawn_enemy()
        queued -= 1
```

## Collision by distance

```buke script
from engine import world, Transform, Sprite

var player: Entity

func init():
    player = world.spawn()
    world.insert(player, Transform(scale = Vec2(1.0, 1.0)))
    var coin := world.spawn()
    world.insert(coin, Transform(position = Vec2(5.0, 0.0), scale = Vec2(1.0, 1.0)))
    world.insert(coin, Sprite(layer = 1, color = Vec4(1.0, 0.8, 0.0, 1.0), size = Vec2(8.0, 8.0)))

func frame(dt: float):
    var p := world.get(player, Transform)
    if p == null:
        return
    for e in world.query(Sprite):
        var t := world.get(e, Transform)
        if t != null and (t.position - p.position).length() < 12.0:
            world.despawn(e)
```

## Health

A component of your own needs a mod ([mods](mods.md)).

```buke mod
from engine import world, Transform

@component
class Health:
    value: i32

func init():
    var e := world.spawn()
    world.insert(e, Health(value = 3))

func frame(dt: float):
    for e in world.query(Health):
        var h := world.get(e, Health)
        if h == null:
            continue
        h.value -= 1                  # replace with your damage rule
        world.set(e, h)
        if h.value <= 0:
            world.despawn(e)
            print("dead")
```

## Score label and a sound

```buke script
import ui
import audio
from engine import input

var score := 0
var label := 0

func init():
    label = ui.text(ui.layer("hud", 10, 2, false), "Score: 0")
    ui.set_font_size(label, 24.0)

func frame(dt: float):
    if input.key_pressed("Space"):
        score += 10
        ui.set_text(label, f"Score: {score}")
        audio.play("coin.ogg", 0.8, "sfx")
```

## Tween

```buke script
from engine import world, Transform, Sprite

var box: Entity
var age := 0.0

func init():
    box = world.spawn()
    world.insert(box, Transform(scale = Vec2(1.0, 1.0)))
    world.insert(box, Sprite(color = Vec4(1.0, 1.0, 1.0, 1.0), size = Vec2(16.0, 16.0)))

func frame(dt: float):
    age = min(age + dt / 1.5, 1.0)                  # 0 to 1 in 1.5 s
    var k := age * age * (3.0 - 2.0 * age)          # smoothstep
    world.set(box, Transform(position = Vec2(-100.0 + 200.0 * k, 0.0), scale = Vec2(1.0, 1.0)))
```

## State machine

```buke script
from engine import input

const TITLE := 0
const PLAY := 1
const OVER := 2

var state := TITLE
var left := 0.0

func enter(next: int):
    state = next
    if next == PLAY:
        left = 10.0
    print("state", next)

func frame(dt: float):
    match state:
        0:
            if input.key_pressed("Enter"):
                enter(PLAY)
        1:
            left -= dt
            if left <= 0.0:
                enter(OVER)
        _:
            if input.key_pressed("R"):
                enter(TITLE)
```

## Coroutine with await

```buke script
from engine import time, input

var running := false

func countdown(from_number: int):
    running = true
    var n := from_number
    while n > 0:
        print(n)
        await time.sleep(1.0)
        n -= 1
    print("go")
    running = false

func frame(dt: float):
    if input.key_pressed("Space") and not running:
        running = true                 # the task starts next frame
        spawn_task(countdown, 3)
```
