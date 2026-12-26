# aeri-analysis fixtures

Two seconds of sines, a different frequency and level on each channel, so that a channel read in the wrong place or left out changes the result. Generated with FFmpeg 9.1.

```bash
gen() { ffmpeg -f lavfi -i "$1" -map_metadata -1 -fflags +bitexact -flags:a +bitexact "${@:2}"; }
stereo="aevalsrc=0.25*sin(2*PI*997*t)|0.1*sin(2*PI*440*t):s=44100:d=2"
gen "$stereo" -sample_fmt s16 -c:a flac stereo.flac
gen "$stereo" -c:a libmp3lame -b:a 128k stereo.mp3
gen "aevalsrc=0.25*sin(2*PI*997*t):s=44100:d=2" -sample_fmt s16 -c:a flac mono.flac
gen "aevalsrc=0.2*sin(2*PI*997*t)|0.1*sin(2*PI*440*t)|0.15*sin(2*PI*1500*t)|0.5*sin(2*PI*60*t)|0.1*sin(2*PI*700*t)|0.05*sin(2*PI*300*t):c=5.1:s=44100:d=2" \
  -sample_fmt s16 -c:a flac surround.flac
gen "aevalsrc=0.25*sin(2*PI*997*t)|0.25*sin(2*PI*997*t):s=44100:d=0.3" -sample_fmt s16 -c:a flac short.flac
gen "anullsrc=r=44100:cl=stereo" -t 1 -sample_fmt s16 -c:a flac silence.flac
gen "aevalsrc=0.12*sin(2*PI*997*t)|0.05*sin(2*PI*440*t):s=96000:d=2" -sample_fmt s16 -c:a flac quiet96.flac
```

`surround.flac` has its loudest channel on the LFE, which loudness leaves out and the peak does not.

## Reference values

Integrated loudness, in LUFS, and sample peak, in dBFS:

```bash
ffmpeg -i <file> -af "ebur128=metadata=1:dualmono=true,ametadata=mode=print:key=lavfi.r128.I:file=-" -f null -
ffmpeg -i <file> -af "astats=metadata=1:reset=0,ametadata=mode=print:key=lavfi.astats.Overall.Peak_level:file=-" -f null -
```

Each prints a line per frame; the last is the file's. `dualmono=true` hears a mono file from both speakers, as aeri does.

| File | Loudness | Peak |
| --- | --- | --- |
| `stereo.flac` | -14.500 | -12.040935 |
| `stereo.mp3` | -14.940 | -12.426239 |
| `mono.flac` | -12.041 | -12.040935 |
| `surround.flac` | -13.250 | -6.020335 |
| `quiet96.flac` | -20.850 | -18.416463 |

`stereo.flac` and `quiet96.flac` joined, as an album of the two, measure -16.621:

```bash
ffmpeg -i stereo.flac -i quiet96.flac -filter_complex "[0]aresample=96000[a];[a][1]concat=n=2:v=0:a=1,ebur128=metadata=1,ametadata=mode=print:key=lavfi.r128.I:file=-" -f null -
```
