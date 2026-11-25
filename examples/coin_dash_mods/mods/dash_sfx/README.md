# dash_sfx

Plays a coin sound whenever the score goes up. Grant: `audio`, `game`, `engine.events`, `engine.log` (the game policy
gives `audio` to this mod only). No dependencies.

The package folder holds the source (`src/main.efa`), `mod.toml` and `assets/`; this README is not packed (only
`assets/` is).

## Assets

- `assets/coin.ogg`: a 0.35 s mono Ogg Vorbis coin blip at 48 kHz, 4.4 KB (two tones: 988 Hz for 70 ms, then 1319 Hz
  with an exponential decay). Made with ffmpeg 7.1.5 on 2026-11-25:

```
ffmpeg -f lavfi -i "aevalsrc=0.4*sin(2*PI*988*t)*lt(t\,0.07)+0.4*sin(2*PI*1319*t)*gte(t\,0.07)*exp(-(t-0.07)*12):s=48000:d=0.35" -ac 1 -c:a libvorbis -q:a 3 coin.ogg
```
