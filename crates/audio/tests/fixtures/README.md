# Audio test fixtures

All files are tiny (under 20 KB) and were made with `ffmpeg version 8.1.3` (libopus and libvorbis
encoders) on 2026-11-24. Re-run the commands from this directory to regenerate them.

| File | Content |
|---|---|
| `sine440_stereo.opus` | Ogg Opus, 48 kHz stereo, 1.0 s, 440 Hz sine of amplitude 0.5 on both channels (48000 frames after pre-skip/end trimming) |
| `sine440_mono_44k.ogg` | Ogg Vorbis, 44.1 kHz mono, 1.0 s, 440 Hz sine of amplitude 0.5 (44100 frames) |
| `sweep_stereo.ogg` | Ogg Vorbis, 48 kHz stereo, 2.0 s, a different chirp on each channel (non-periodic, for seek tests; 96000 frames) |
| `sweep_stereo.opus` | The same chirps as Ogg Opus (96000 frames) |

```sh
# ffmpeg's `sine` source has amplitude 1/8, so `volume=4` gives a peak of 0.5.
ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" \
  -filter_complex "[0:a]volume=4,pan=stereo|c0=c0|c1=c0" -c:a libopus -b:a 32k sine440_stereo.opus

ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=1" \
  -af volume=4 -ac 1 -c:a libvorbis -q:a 2 sine440_mono_44k.ogg

ffmpeg -f lavfi -i "aevalsrc=0.5*sin(2*PI*(200*t+400*t*t))|0.5*sin(2*PI*(300*t+250*t*t)):s=48000:d=2" \
  -c:a libvorbis -q:a 2 sweep_stereo.ogg

ffmpeg -f lavfi -i "aevalsrc=0.5*sin(2*PI*(200*t+400*t*t))|0.5*sin(2*PI*(300*t+250*t*t)):s=48000:d=2" \
  -c:a libopus -b:a 32k sweep_stereo.opus
```

ffmpeg writes an Opus pre-skip of 312 frames, so the Opus files have 48312 / 96312 granule positions
and decode to exactly 48000 / 96000 frames.
