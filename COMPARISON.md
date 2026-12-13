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

Reference PC: _(CPU, GPU, driver)_

| What | Target | GStreamer | FFmpeg |
|---|---|---|---|
| Cold start to `hello` | < 300 ms | | |
| `probe` (1080p H.264) | < 150 ms | | |
| Exact seek, 1080p H.264, 2 s GOP: median / p95 | ≤ 60 / 150 ms | | |
| Exact seek, 1080p H.264, 10 s GOP: median / p95 | (report) | | |
| Keyframe seek while dragging | ≤ 30 ms | | |
| Exact seek, ProRes (all-intra) | ≤ 20 ms | | |
| 4K60 HEVC 10-bit playback, dropped frames per minute | 0 | | |
| Colours match a reference player (BT.709, untagged HD, untagged SD, 10-bit) | all | | |
| A/V offset after 5 min of playback | < 1 frame | | |
| Every reference file opens (broken one: a readable error) | all | | |
| Idle CPU while paused | ~0% | | |
| Memory while playing 4K | (report) | | |
| Release zip / unpacked size with only what the MVP needs | (report) | | |
| Lines of Rust for the MVP (`engine/`) | (report) | | |
| Setup to build from a clean PC (steps, time) | (report) | | |
| Licence check: nothing GPL shipped | must | | |

## The rest of the plan (estimate after building the MVP)

| What | GStreamer | FFmpeg |
|---|---|---|
| Timeline playback across clips (gap-free, in sync) | GES gives it | ours |
| Effects and transitions, live | GES effects | our shaders |
| Export with hardware encoders | encoding profiles | libavcodec + mux |
| Thumbnails, waveforms, proxies | | |
| Debugging when something goes wrong | | |

## Decision

Pick the one that meets the seek, playback and colour targets. If both do, pick the one whose MVP
was less code and less trouble, weighted by the "rest of the plan" table. Write the choice and why
here, rename that repository to `lumen-media`, and archive the other.

- Chosen: _
- Why: _
