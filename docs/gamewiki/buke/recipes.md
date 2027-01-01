# Büke recipes

Short complete game scripts. APIs: [world](world.md), [events](events.md), [ui](ui.md), [audio](audio.md), [navigation](navigation.md).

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

## Enemy follows the player

Looks up `"arena"`, plans a path from the enemy to the player, moves along the returned waypoints,
and releases the request on arrival. See [navigation](navigation.md).

```buke script
from engine import world, Transform
import nav

var map_h := 0
var req := 0
var cursor := 0
var count := 0
var enemy: Entity
var player: Entity
var arrived := false

func init():
    player = world.spawn()
    world.insert(player, Transform(position = Vec2(9.0, 2.0), scale = Vec2(1.0, 1.0)))
    enemy = world.spawn()
    world.insert(enemy, Transform(position = Vec2(1.0, 2.0), scale = Vec2(1.0, 1.0)))

func frame(dt: float):
    if arrived:
        return
    if map_h <= 0:
        map_h = nav.map("arena")
        if map_h > 0:
            var p := world.get(player, Transform)
            var e := world.get(enemy, Transform)
            if p != null and e != null:
                req = nav.path2(map_h, e.position, p.position, 0, false)
        return
    if req <= 0:
        return
    var st := nav.status(req)
    if st == 0:
        return
    if st != 1 and st != 2:
        nav.release(req)
        req = 0
        return
    if count == 0:
        count = nav.count(req)
    var et := world.get(enemy, Transform)
    var pt := nav.point2(req, cursor)
    if et == null or pt.status != 0:
        return
    var delta := pt.position - et.position
    var dist := delta.length()
    var step := 6.0 * dt
    if dist <= step:
        et.position = pt.position
        cursor += 1
    else:
        et.position = et.position + delta / dist * step
    world.set(enemy, et)
    if cursor >= count:
        nav.release(req)
        req = 0
        arrived = true
        print("ENEMY_ARRIVED")
```

## Door closes the way

Toggles link `10` on `"door_map"` (requires a filter `"all"` that allows links, because filter
`0` on game maps uses `walkable_only()`).

```buke script
import nav

var map_h := 0
var flt := 0
var req := 0
var step := 0

func frame(dt: float):
    if step == 0:
        map_h = nav.map("door_map")
        flt = nav.filter("all")
        if map_h > 0 and flt > 0:
            nav.set_link_enabled(map_h, 10, false)
            step = 1
        return
    if step == 1:
        step = 2
        return
    if step == 2:
        req = nav.path2(map_h, Vec2(1.0, 2.0), Vec2(9.0, 2.0), flt, false)
        step = 3
        return
    if step == 3:
        var st := nav.status(req)
        if st == 0:
            return
        print(f"DOOR_CLOSED status={st}")
        nav.release(req)
        nav.set_link_enabled(map_h, 10, true)
        step = 4
        return
    if step == 4:
        step = 5
        return
    if step == 5:
        req = nav.path2(map_h, Vec2(1.0, 2.0), Vec2(9.0, 2.0), flt, false)
        step = 6
        return
    if step == 6:
        var st := nav.status(req)
        if st == 0:
            return
        print(f"DOOR_OPEN status={st}")
        nav.release(req)
        step = 7
```

## Platformer enemy that jumps and climbs

Listens to `NavActionStartedEvent`, `NavActionFinishedEvent` and `NavArrivedEvent` (needs
`NavigationPlugin::new().with_agents().with_scripts()`).

```buke script
from engine import events, NavActionStartedEvent, NavActionFinishedEvent, NavArrivedEvent
import nav

var anim := "idle"

func frame(dt: float):
    for ev in events.read(NavActionStartedEvent):
        if ev.kind == 1:
            anim = "jump"
        elif ev.kind == 4:
            anim = "climb"
        else:
            anim = "action"
        print(f"ANIM_START={anim}")
        var steer := nav.agent_steering2(ev.entity)
        if steer.status == 0 and steer.has_action == 1 and ev.kind == 5:
            nav.finish_action(ev.entity, ev.serial)
    for ev in events.read(NavActionFinishedEvent):
        anim = "walk"
        print("ANIM_FINISH=walk")
    for ev in events.read(NavArrivedEvent):
        anim = "idle"
        print("ANIM_IDLE")
```
