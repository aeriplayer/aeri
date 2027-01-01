# Audio for the conversion tests

A 440 Hz sine with no tags, made with FFmpeg 9.1. Every fixture of `aeri-library` is a tenth of a second of stereo at 44.1 kHz; these two are not, so that a copy can differ from its original in length or in shape.

| File | What it holds |
| --- | --- |
| `one-second.flac` | A second of stereo at 44.1 kHz |
| `mono-48k.mp3` | A tenth of a second in one channel at 48 kHz |

```bash
ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=1" -ac 2 \
  -map_metadata -1 -fflags +bitexact -flags:a +bitexact -c:a flac one-second.flac

ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.1" -ac 1 \
  -map_metadata -1 -fflags +bitexact -flags:a +bitexact -c:a libmp3lame -b:a 64k mono-48k.mp3
```
