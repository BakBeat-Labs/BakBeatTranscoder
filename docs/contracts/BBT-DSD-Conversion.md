# DSD conversion for BakBeat Sync

Use the existing user-authorized `bbt transcode` workflow with a local DSF or DFF input. BBT identifies DSF and DSDIFF by signature, including renamed files. Directory inputs include `.dsf` and `.dff`. Windows requires the decoder-enabled Deckard `BakBeat` bundle pinned by BBT. The macOS recipe enables the same decoders through its default component set.

| Codec | Container | Default PCM rate | Default stored depth |
| --- | --- | --- | --- |
| `flac` | `flac` | 88,200 Hz | 24 bits |
| `alac` | `m4a`, `mp4`, `mov` or `ipod` | 88,200 Hz | 24 bits |
| `wav` or `pcm_s16le` | `wav` | 88,200 Hz | 16 bits |
| `pcm_s24le`, `pcm_s32le` or `pcm_f32le` | `wav` | 88,200 Hz | Set by the PCM codec |
| `mp3` | `mp3` | 44,100 Hz | Set by the encoder |
| `aac` | `m4a`, `mp4`, `mov`, `ipod`, `aac` or `adts` | 44,100 Hz | Set by the encoder |

Supply the destination's `--sample-rate`, `--bit-depth`, `--bitrate`, `--audio-profile` and `--channels` where the profile specifies them. To request 24-bit WAV, select `--codec pcm_s24le --container wav`. Use `--codec aac --container m4a` for AAC with tags and cover art. For example, a Sync profile targeting 48 kHz stereo FLAC can use:

```powershell
bbt --json transcode track.dsf --codec flac --sample-rate 48000 --bit-depth 24 --channels 2 --output converted
```

BBT keeps known speaker layouts when the destination can represent them. A profile can explicitly request a mono or stereo downmix. MP3 accepts up to two channels. Unknown multichannel layouts and unsupported remixes fail during planning. BBT verifies the declared speaker layout on multichannel output before publishing the file. The DST decoder supports up to six channels and a subset of DST bitstream modes.

Deckard applies its DSD low-pass FIR as it converts packed DSD to float PCM. BBT then resamples in float with SWR `filter_size=128`, with cutoff limited to 95% of the target Nyquist frequency and capped at 24 kHz. Gain remains at unity for preserved layouts, and downmix coefficients are normalized to limit summed gain. Integer outputs use triangular dither at the target depth. The filter also runs when the requested PCM rate equals the decoder's intermediate rate. BBT rejects decoder errors or output duration outside the tolerance for the target codec before the staged artifact is published. For ADTS output, verification counts actual AAC packets to account for encoder delay and padding.

DSDIFF conversion passes the same resolved tags and cover that BBT reports during inspection to the destination muxer. The MP4 family also carries recognized DSDIFF ID3 chapters. DSF continues to pass recognized global and audio-stream tags with global tags taking precedence. With artwork preservation enabled, BBT copies recognized attached images into compatible FLAC, MP3 and MP4-family destinations. WAV and ADTS use audio-only mapping. See [DSD inspection](BBT-DSD-Inspection.md) for how input tags and images become visible to BBT.
