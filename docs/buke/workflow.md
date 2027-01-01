# Workflow: check, run, debug

`efescript` below means `cargo run -q -p efescript --` in the engine repository.

## Check

| What you wrote | How to check it |
|---|---|
| standalone program | `efescript run file.buke` |
| mod | `efescript pack my_mod --api game.efapi -o my_mod.efmod` |
| game script | run the game; compile errors go to its log |

`pack` compiles the mod, writes the package and next to it its API as `.efapi`. Without `-o` the name is `<id>-<version>.efmod` in the current folder. It does not check that `game` in `mod.toml` is the game of the `--api` file: a wrong name is refused only when the game loads the mod.

`game.efapi` lists everything a game offers. Make it with `cargo xtask api-export <example>`, and read it with `efescript api game.efapi`. If your mod depends on another one, add that mod's `.efmod` or `.efapi` with another `--api`.

Errors look like this. Fix the first one first; later ones are often caused by it.

```text
num.buke:
error: mismatched types: expected `int`, found `str`
 --> 5:5
  |
5 | c = "x"
  |     ^^^
```

An error while running shows the chain of calls:

```text
error: trap: host trap: buke: division by zero
  at main (div0.buke:3:12)
      3 |     return 1 // a
```

There is no `try`, so a trap ends that call. Test before the risky step.

## Debug

`print` goes to the engine log, or to the terminal. For more, `efescript debug file.buke` reads commands from standard input, so you can pipe them:

```text
printf 'break 12\ncontinue\nlocals\nbt\ncontinue\n' | efescript debug file.buke
```

Commands: `break LINE`, `continue`, `step`, `next`, `finish`, `locals`, `print NAME`, `bt`, `tasks`, `task N`, `list`, `help`, `quit`. It works for standalone programs, not inside the engine.

## In the running game

The Console tab of the debug menu runs Büke line by line. `await`, `@script` and mod decorators do not work there.

`efescript lsp --api game.efapi` is the language server for editors: completion, hover, definitions and errors.

Back to [[SKILL]].
