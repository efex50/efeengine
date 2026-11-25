# Video test fixtures

Generated with `ffmpeg` (SVT-AV1 + libopus / libvorbis / libvpx-vp9):

```sh
# 2 s, 160x90 @ 30 fps, AV1 + Opus (48 kHz)
ffmpeg -y -f lavfi -i testsrc2=size=160x90:rate=30:duration=2 \
  -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2 \
  -c:v libsvtav1 -crf 35 -preset 8 -pix_fmt yuv420p -g 30 \
  -c:a libopus -b:a 64k av1_opus.webm

# 2 s, 160x90 @ 30 fps, AV1 + Vorbis (44.1 kHz)
ffmpeg -y -f lavfi -i testsrc2=size=160x90:rate=30:duration=2 \
  -f lavfi -i sine=frequency=440:sample_rate=44100:duration=2 \
  -c:v libsvtav1 -crf 35 -preset 8 -pix_fmt yuv420p -g 30 \
  -c:a libvorbis -q:a 3 av1_vorbis.webm

# 2 s, 160x90 @ 30 fps, 10-bit 4:2:0 AV1 (yuv420p10le), same testsrc2 source, no sound (36 KB)
ffmpeg -y -f lavfi -i testsrc2=size=160x90:rate=30:duration=2 \
  -c:v libsvtav1 -crf 35 -preset 8 -pix_fmt yuv420p10le -g 30 -an av1_10bit.webm

# 1 s, 160x90 @ 30 fps, solid red AV1 without sound
ffmpeg -y -f lavfi -i color=c=red:size=160x90:rate=30:duration=1 \
  -c:v libsvtav1 -crf 30 -preset 8 -pix_fmt yuv420p -g 30 -an av1_red.webm

# 1 s, 160x90 @ 30 fps, VP9 without sound (rejection test)
ffmpeg -y -f lavfi -i testsrc2=size=160x90:rate=30:duration=1 \
  -c:v libvpx-vp9 -crf 40 -b:v 0 -pix_fmt yuv420p -an vp9_reject.webm
```
