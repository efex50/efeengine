# Storage, platform, multiplayer

| You want to | Read |
|---|---|
| save slots, saved scenes and prefabs, player-imported mods | [storage.md](storage.md) |
| read files, open sockets, use clocks, threads or random numbers | [platform.md](platform.md) |
| make a game played over the network | [multiplayer.md](multiplayer.md) |

Facts all three need:

- The same game code runs natively and in the browser. Do not use `std::fs`, `std::net`, `std::thread` or `std::time::Instant`: go through `efeengine_platform`, or the storage crate.
- Slow operations return a `Request<T>`. Poll it with `try_take()` once per frame; never block the main thread.
- Crates: `efeengine-storage`, `efeengine-platform`, `efeengine-multiplayer`.
