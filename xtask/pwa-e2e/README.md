# PWA end-to-end tests

Real browsers against an example's web build, served without COOP/COEP headers from a copy that the
tests change the way a new deployment would.

```sh
cd xtask/pwa-e2e && npm ci        # the embed group also needs dist/input_test (--build makes it)
npx playwright-core install chromium firefox          # once
node run.mjs --build                                   # ruin_blade, xtask build
node run.mjs ruin_blade --build --frontend xtask,web.py
node run.mjs coin_dash --only core --browser chromium  # an existing dist/coin_dash
node --test boot.test.mjs                              # templates/web/boot.js, no browser
```

Headless Firefox has no WebGL on some Linux hosts. `--headed` opens Firefox in a window, on a private
X server started by `scripts/with_xvfb.sh` (not `xvfb-run -a`, which can attach to a running display).
`--headed` applies to Firefox only: Chromium stays headless, since in a window its driver delivers
touches to the cross-site frame at a wrong position and the embed swipe check fails.

```sh
scripts/with_xvfb.sh node run.mjs ruin_blade --build --headed --only embed
```

Screenshots are written to `out/`. CI runs the Chromium half: `.github/workflows/pwa.yml`.

| Scenario (`--only`) | File | Checks |
|---|---|---|
| `core` | `core.mjs` | manifest, icons, installability (Chromium), precache, offline reload, delta update with two tabs, an update applied by a plain reload, isolation error; for an example with a `.efproj`, its branding (the expected values are in `run.mjs`) |
| `saves` | `saves.mjs` | ruin_blade's sound setting over a reload, offline and an update |
| `upgrade` | `upgrade.mjs` | from the previous worker and page (`previous/`, `templates/web` at commit 3505cbc) to the current ones: no mixed versions, old cache removed, setting kept; cleanups running side by side bring no deleted cache back |
| `corrupt` | `corrupt.mjs` | a corrupted or cut off wasm during an update leaves the old version running and no partial cache, also none of an interrupted install; the update installs once the server is repaired |
| `fallback` | `fallback.mjs` | a build file missing, rewritten or no manifest: the fallback worker isolates and `sw.js` takes over on a later visit; healthy build, broken update, `data-coi-fallback="off"`, both workers failing, embedded in a page that is not isolated |

| `embed` | `embed.mjs` | the game framed by another site (`127.0.0.1` around `localhost`): the matrix of headers, `allow`, sandbox, blocked storage and workers; scrolling, focus, keys, resize; prompts and new tab; the host API; standalone offline and update with both wasm packages |

`saves`, `upgrade`, `corrupt`, `fallback` and `embed` only run for `ruin_blade` (the sound setting, its files), once per
browser (the worker and page are the same from every frontend).

When the service worker or `main.js` changes in a way that players' browsers will have to upgrade
from, copy the released files into `previous/`.
