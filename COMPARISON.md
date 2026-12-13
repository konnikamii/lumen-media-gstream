# GStreamer vs FFmpeg: the MVP comparison

The same file in `lumen-media-gstreamer` and `lumen-media-ffmpeg`. Fill in both columns on the same
PC with the same reference files (`scripts/make-test-media.ps1`), then decide.

## MVP scope (identical in both)

- Protocol 1 over stdin/stdout (`protocol.md`): `hello`, `ping`, `shutdown`.
- `probe` a file: duration, container, streams.
- `preview.attach` / `preview.rect` / `preview.detach`: video in a child window of a given HWND.
- `play` / `pause` with sound; `state` and `position` events.
- `seek` with `mode: exact | keyframe`, newest-wins while one runs; `step` ±n frames; `rate`; `volume`.
- `lumen-media-cli`: a window to attach to, keys for play/seek/step, and `bench seek <file>` printing
  the median and p95 of 50 exact and 50 keyframe seeks to random times.

Not in the MVP: timelines, effects, export, jobs. Those are judged by the "rest of the plan" rows.

## Measurements

Reference PC: 8-core CPU, NVIDIA RTX 2070 SUPER (no AV1 hardware decoding), Windows 10, 60 Hz display.
FFmpeg 9.1 LGPL shared (BtbN) + `ffmpeg-next` 9.1.0; GStreamer 1.28.9 MSVC + `gstreamer-rs` 0.25.
Release builds, measured with `lumen-media-cli bench seek <file> 50` and `bench play <file> 30` on
the files from `scripts/make-test-media.ps1` (2026-12-13). Medians / p95; "wrong frame" checks the
frame time each engine reports.

| What | Target | GStreamer | FFmpeg |
|---|---|---|---|
| Cold start to `hello` | < 300 ms | 165 ms | 150 ms (D3D11 and audio start in the background) |
| `probe` (1080p H.264) | < 150 ms | 17–33 ms; the first one in a process ~500 ms | 11 ms |
| Open: probe + `project.set` to first frame on screen | (report) | 270–430 ms (ProRes 860 ms) | 300–370 ms |
| Exact seek, 1080p H.264, 2 s GOP: median / p95 | ≤ 60 / 150 ms | 48 / 76 ms, 0/50 wrong | 44 / 75 ms, 0/50 wrong |
| Exact seek, 1080p H.264, 2 s GOP with B-frames | (report) | 57 / 87 ms | 47 / 79 ms |
| Exact seek, 1080p H.264, 10 s GOP: median / p95 | (report) | 163 / 350 ms | 154 / 339 ms |
| Keyframe seek (what dragging sends) | ≤ 30 ms | 9–12 ms (4K HEVC 29 ms) | 2–5 ms (4K HEVC 11 ms) |
| Exact seek, ProRes (all-intra) | ≤ 20 ms | 15 / 20 ms | 17 / 39 ms (software decode) |
| Exact seek, 4K60 HEVC 10-bit | (report) | 338 / 611 ms | 297 / 566 ms |
| Frame step +1 / −1 (1080p H.264) | (report) | 1–2 / 13 ms | 1–2 / 9 ms |
| Frame step +1 / −1 (4K HEVC) | (report) | 2 / 406 ms | 2 / 375 ms (−1 needs the frame cache, both) |
| 4K60 HEVC 10-bit playback, dropped frames per minute | 0 | 0 | 2 (1 frame in 30 s) |
| Colours match a reference player (BT.709, untagged HD, untagged SD, 10-bit) | all | yes, after filling in unknown range/matrix ourselves (see notes) | yes |
| A/V offset after 5 min of playback | < 1 frame | not measured (stopped after the decision) | on screen (DXGI's display time vs the audio clock): mean +1 ms, typically −7 to +15 ms on 1080p30, 4K60, VFR and ProRes; at most 4 of 1,200 frames more than a frame off in 20 s runs. 5 min of 1080p30: 0 of 9,000 frames dropped, but the on-screen offset needs the window visible and it was covered, so that run is still to repeat |
| Every reference file opens (broken one: a readable error) | all | yes; the cut-off error is ours (qtdemux just ends) | yes |
| Idle CPU while paused | ~0% | 0.00% | 0.00% |
| CPU while playing (4K HEVC / 1080p H.264), of one core | (report) | 11% / 6% | 6% / 3% |
| Memory while playing 4K | (report) | 169 MB | 232 MB |
| Release zip / unpacked size with only what the MVP needs | (report) | zip 17.2 MB / 44.3 MB unpacked: exe, 23 plugins, 36 DLLs + VC++ runtime (3 DLLs, MSVC build) | zip 50.9 MB / 119.1 MB unpacked: exe + 5 FFmpeg DLLs (avcodec is 90 MB; a custom LGPL build with only our decoders would be smaller); static CRT, no runtime DLLs |
| Lines of Rust for the MVP (`engine/`) | (report) | 700 in `backend.rs` (+515 shared) | 2,045 in `backend/` (+515 shared): decode 604, render 750, control 449, audio 148, probe 94 |
| Setup to build from a clean PC (steps, time) | (report) | 1 installer + 2 env vars; first build ~1 min | zip + LLVM installer + 3 env vars; first build ~1 min (bindgen) |
| Licence check: nothing GPL shipped | must | yes: `scripts/bundle-runtime.ps1` ships only an allow-list of plugins, fails unless each one's own licence field is LGPL/MIT/BSD/MPL (tested: adding `x264` fails), refuses GPL libraries by name, and checks GStreamer's FFmpeg for `--enable-gpl` | yes: `scripts/bundle-runtime.ps1` fails if a shipped DLL contains `--enable-gpl` / `--enable-nonfree` (tested on a GPL `ffmpeg.exe`) |

Notes from building them:

- **Bundles:** both pass `scripts/smoke-test.ps1` (all 13 reference files: open, seek, play, rate 2,
  pause, step) when run from the release folder with `PATH` cut down to `System32`, so neither needs
  an SDK on the user's PC. The GStreamer engine loads plugins only from its own
  `lib\gstreamer-1.0` and keeps its plugin registry in `%LOCALAPPDATA%\lumen-media`.

- **Colour (GStreamer):** for this H.264 file the decoder reports the colour range as unknown, and
  the D3D12 converter treats unknown as full range, so the picture was washed out (237 instead of
  253). The engine now fills in an unknown range (limited) and matrix (BT.709 for HD, BT.601 for SD)
  on the sink's caps, the same rule the FFmpeg engine uses. Both now match the source pattern to
  within 1–3 levels on every file. The untagged HD file is BT.601 data without a tag, so both show
  it with BT.709 colours, as a player would.
- **Frame time (GStreamer):** after an accurate seek the decoder clips the shown frame's start to the
  seek target; the engine reports end − one frame instead.
- **Steps:** both decode forward for +1 (GStreamer's step event; FFmpeg takes it from its queue or
  decodes on). −1 re-seeks from the keyframe in both.
- **Rate:** GStreamer keeps the sound with `scaletempo`; FFmpeg is silent at rates other than 1
  (time-stretch would be ours to add).
- **Not yet measured:** A/V offset, and listening tests.

## The rest of the plan (estimate after building the MVP)

| What | GStreamer | FFmpeg |
|---|---|---|
| Timeline playback across clips (gap-free, in sync) | GES gives it | ours: several decoders, a timeline clock, crossfades in audio |
| Effects and transitions, live | GES effects (d3d12 compositor) | our shaders (the renderer exists; add passes) |
| Export with hardware encoders | encoding profiles | libavcodec + mux, our render loop |
| Thumbnails, waveforms, proxies | pipelines with appsink | straightforward with the decode code we have |
| Debugging when something goes wrong | pipeline graphs and `GST_DEBUG`; two surprises in this MVP (range, frame time) came from inside it | our code; FFmpeg's own errors are plain |

## Decision

Pick the one that meets the seek, playback and colour targets. If both do, pick the one whose MVP
was less code and less trouble, weighted by the "rest of the plan" table. Write the choice and why
here, rename that repository to `lumen-media`, and archive the other.

- Chosen: **FFmpeg** (2026-12-13). Phases 1–6 continue in `lumen-media-ffmpeg`.
- Why: both meet the seek, playback and colour targets. FFmpeg is faster where scrubbing feels it
  (keyframe seeks 2–5 ms vs 9–12 ms, 4K 11 vs 29 ms; probe 11 ms vs 17–33 ms, ~500 ms the first
  time), uses half the CPU while playing, and every behaviour is our own code, where GStreamer's two
  surprises (colour range, frame time) came from inside its pipeline. Its licence check is one
  string search instead of an allow-list of plugins.
- What it costs: three times the backend code (2,045 lines vs 700), and the timeline, effects and
  export are ours to write rather than GES's; a bigger download (51 MB zip vs 17 MB) until a trimmed
  LGPL FFmpeg build.
- `lumen-media-gstreamer` is kept, not archived, to compare again later (e.g. against GES once the
  timeline exists). Rename `lumen-media-ffmpeg` when that comparison is no longer wanted.
