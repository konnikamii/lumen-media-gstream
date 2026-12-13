# lumen-media protocol

Version **1**. Both MVPs (`lumen-media-gstreamer`, `lumen-media-ffmpeg`) speak exactly this, so the
same client and benchmarks run against either. Keep this file in step with the code, and identical
in both repositories.

## Starting the engine

`lumen-media.exe [--parent-pid <pid>] [--log-dir <folder>]`

- `--parent-pid`: the app's process id. The engine exits when that process ends, even if stdin
  stays open (it also exits when stdin closes, and on `shutdown`).
- `--log-dir`: where `lumen-media.log` goes (default `%LOCALAPPDATA%\lumen-media\logs`). It rotates
  at 5 MB to `lumen-media.1.log`. Failed requests, `error` events, and the backend's own warnings
  are logged. Nothing but protocol lines ever goes to stdout.

A bad argument gives one `error` event (`bad_request`) instead of `hello`, then exit code 2.

## Transport

One JSON object per line, UTF-8, `\n`-terminated, both directions.

- **Request** (app → engine): `{ "id": 7, "cmd": "seek", "args": { ... } }`
- **Reply**: `{ "id": 7, "ok": true, "result": { ... } }` or
  `{ "id": 7, "ok": false, "error": { "kind": "…", "message": "…" } }`
  (`kind`: `bad_request`, `not_found`, `unsupported`, `busy`, `io`, `internal`).
- **Event** (engine → app, unsolicited): `{ "event": "position", "data": { ... } }`

### Handshake
First line from the engine after start:
`{ "event": "hello", "data": { "engine": "1.2.0", "protocol": 1, "backend": "gstreamer" | "ffmpeg", "backendVersion": "…", "encoders": [...], "decoders": [...], "logFile": "C:\\…\\lumen-media.log" | null } }`
The app refuses a `protocol` it doesn't know. Bump `protocol` only for breaking changes; add fields
freely (readers ignore unknown fields).

### Commands (first version)
| Command | Args | Result / notes |
|---|---|---|
| `ping` | | `{}`; for checking the engine still answers |
| `probe` | `path` | `duration`, `container` (`mp4`, `mov`, `matroska`, `webm`, …), `streams`: [{`index`, `kind` (video/audio/subtitle), `codec` (FFmpeg's short name: `h264`, `hevc`, `aac`, `pcm`, …), `language`, `title`; video: `width`, `height`, `fps` {num, den}, `rotation` (counter-clockwise degrees); audio: `sampleRate`, `channels`}]. Later: keyframe interval estimate |
| `project.set` | project JSON | applies the diff; reply when the timeline is ready to play (its first frame is on screen) |
| `preview.attach` / `preview.rect` / `preview.detach` | `parentHwnd`, `rect` {x, y, width, height}, `scale` (physical pixels; PLAN.md §4) | |
| `play` / `pause` | | `state` events |
| `seek` | `time`, `mode`: `exact` (default) \| `keyframe` | reply `{time}` (the start of the frame on screen) after it is on screen. One seek runs at a time and only the newest waiting one is kept: a replaced one is answered `{superseded: true}` (PLAN.md §6) |
| `step` | `frames` (±n) | an exact seek n frames from the frame on screen; waiting steps add up. Reply like `seek` |
| `rate` | `rate` | playback speed (0.25–4) |
| `volume` | `volume` (0–1), `mute` | preview only |
| `stats` | | `{rendered, dropped}` frames since start (for benchmarks). FFmpeg also gives `avSync` {`samples`, `mean`, `min`, `max`, `beyondFrame`, `displayLatency`} since the last `play`: for each frame whose display time the GPU reported, the audio clock at that moment minus the frame's time (µs; positive = the picture is late; `beyondFrame` counts frames more than one frame duration off). `displayLatency` is the measured time from presenting a frame to seeing it; frames are presented that much early. FFmpeg also gives `audio` {`queued` (µs), `clock` (the time being heard now, or null when no sound is playing)} |
| `frame` | `time`, `width` | one frame as PNG/JPEG bytes (base64) for export of stills / thumbnails |
| `thumbnails` | `path`, `count` or `interval`, `width` | job; `thumbnail` events (time + image) |
| `waveform` | `path`, `audioTrack`, `peaksPerSecond` | job; peaks as base64 bytes, one byte per window, -90..0 dB → 0..255 |
| `proxy` | `path`, `height`, `out` | job; all-intra proxy (e.g. MJPEG/ProRes-proxy-like in MKV); clips then use it for preview, the original for export |
| `export` | `out`, `container`, `video` {codec, bitrate/quality, hw}, `audio` {codec, bitrate}, `range` | job; `progress` events; `done` with size and time |
| `cancel` | `job` | |
| `shutdown` | | exits cleanly |

### Events
`hello`, `state` (playing/paused/buffering/ended), `position` (time, at most every 50 ms while
playing, and after each seek), `progress` (job, percent, stage, speed), `done` (job, result), `error`
(job or session, kind, message), `log` (only warnings the app should show).

### In the MVP

Built: `hello`, `ping`, `shutdown`, `probe`, `project.set`, `preview.*`, `play`, `pause`, `seek`,
`step`, `rate`, `volume`, `stats` and the `state` / `position` / `error` events. Every other command
in the table is recognised and answers `unsupported`.

`project.set` in the MVP plays one source: the first clip with a `source`, whole (its `in`,
`duration`, `speed` and effects are ignored). It replies `{time, duration}` (the first frame on
screen and the source's length, µs) once that frame is shown. `seek`, `step`, `play` before it
answer `bad_request`.

## Project model

JSON, versioned (`"schema": 1`). Times are **microseconds** (integers) everywhere in the protocol.

```jsonc
{
  "schema": 1,
  "canvas": { "width": 1920, "height": 1080, "fps": { "num": 30, "den": 1 }, "sampleRate": 48000 },
  "tracks": [
    {
      "id": "v1", "kind": "video",
      "clips": [
        {
          "id": "c1",
          "source": "D:\\Videos\\a.mp4",
          "start": 0,            // where it sits on the timeline
          "in": 2000000,         // where it starts in the source
          "duration": 8000000,   // length on the timeline
          "speed": 1.0,
          "audioTrack": 0,       // which audio stream of the source, null = none
          "volume": 1.0, "mute": false,
          "effects": [
            { "id": "e1", "type": "color", "params": { "brightness": 0.1, "contrast": 1.0, "saturation": 1.1 } },
            { "id": "e2", "type": "transform", "params": { "x": 0, "y": 0, "scale": 1.0, "rotate": 0, "opacity": 1.0, "crop": [0,0,0,0] } }
          ]
        }
      ],
      "transitions": [ { "id": "t1", "type": "dissolve", "between": ["c1", "c2"], "duration": 500000 } ]
    },
    { "id": "a1", "kind": "audio", "clips": [ /* audio-only clips, same fields */ ] },
    { "id": "s1", "kind": "title", "clips": [ { "id": "x1", "start": 0, "duration": 3000000, "text": "Hello", "style": { } } ] }
  ]
}
```

- The app always sends the **whole** project on `project.set`; the engine diffs it against its current
  timeline and applies only the changes (so dragging a clip edge doesn't rebuild everything). Keep
  ids stable; an unknown id is a new item, a missing id is removed.
- Each backend maps effects to its own implementation (GStreamer: GES effects; FFmpeg: our
  shaders). Unknown effect types → an error event for that effect, the rest still plays.
