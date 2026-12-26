# coin_dash_buke

coin_dash written in Büke: a game script (`scripts/main.buke`) and two mods (`mods/dash_core`,
`mods/dash_coins`) that share a `@component`, an `@event` and `@provide` functions.

* Run: `cargo run -p coin_dash_buke` (`COIN_DASH_AUTOPLAY=1` lets the bot play).
* Edit the game script live: `EFE_SCRIPT_DIR=examples/coin_dash_buke/scripts cargo run -p coin_dash_buke`.
* Test (headless, mod folders and packed `.efmod` files): `cargo test -p coin_dash_buke`.
* `tests/wiki.rs` compiles and runs the examples of `buke/wiki`.
* Standalone cooperative tasks demo: `cargo run -p efescript -- run examples/coin_dash_buke/scripts/tasks_demo.buke`.
