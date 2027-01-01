# `efe-nav-bake`

Offline native CLI tool for `.efnav` v1.0 navigation assets (section 13.8 of
`docs/reports/2026-12-31-navigation.md`).

Depends only on `efeengine-core` (`default-features = false`), `efeengine-navigation`,
`efeengine-platform`, `ron`, and `serde`. No renderer or server dependencies.

## Layout

```text
src/
├── lib.rs        # Versioned `.navsrc` RON schema, `bake_source`, `hash_source`, `inspect_asset`, `validate_asset`, `check_source_against_asset`
├── platformer.rs # `Platform2D` `.navsrc` schema types and conversion into `PlatformInput`
└── main.rs  # CLI entry point: `bake`, `inspect`, `validate`, `check`
tests/
├── cli.rs      # Library and binary tests including stale-hash and hostile-file checks
├── docs.rs     # The 3D source format section of `docs/NAVIGATION.md`: its example, fields, defaults and error messages
└── sample3d.rs # The committed 3D sample: `.efnav` equals a fresh CLI bake, path over its stairs

The committed sample assets live in `examples/navigation/assets/navigation/` (`topdown-room`, 2D;
`ground3d-two-floors`, 3D). The 3D source format is documented in `docs/NAVIGATION.md`.
```
