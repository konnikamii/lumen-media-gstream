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
`{ "event": "hello", "data": { "engine": "1.2.0", "protocol": 1, "backend": "gstreamer" | "ffmpeg", "backendVersion": "…", "encoders": [...], "decoders": [...], "logFile": "C:\\…\\lumen-media.log" | null, "features": ["preview.shared"] } }`
The app refuses a `protocol` it doesn't know. Bump `protocol` only for breaking changes; add fields
freely (readers ignore unknown fields). `features` lists optional abilities beyond the table below
(missing = none): `preview.shared` (see "Preview drawn into the page"), and `frame`,
`thumbnails`, `waveform`, `proxy` for the media jobs built (see "Media jobs").

### Commands (first version)
| Command | Args | Result / notes |
|---|---|---|
| `ping` | | `{}`; for checking the engine still answers |
| `probe` | `path` | `duration`, `container` (`mp4`, `mov`, `matroska`, `webm`, …), `streams`: [{`index`, `kind` (video/audio/subtitle), `codec` (FFmpeg's short name: `h264`, `hevc`, `aac`, `pcm`, …), `language`, `title`; video: `width`, `height`, `fps` {num, den}, `rotation` (counter-clockwise degrees); audio: `sampleRate`, `channels`}]. Later: keyframe interval estimate |
| `project.set` | project JSON | applies the diff; reply when the timeline is ready to play (its first frame is on screen) |
| `preview.attach` / `preview.rect` / `preview.detach` | `parentHwnd`, `rect` {x, y, width, height}, `scale` (physical pixels; PLAN.md §4) | `preview.detach` stops either kind of preview |
| `preview.attachShared` / `preview.size` | see "Preview drawn into the page" | only with the `preview.shared` feature, else `unsupported` |
| `play` / `pause` | | `state` events |
| `seek` | `time`, `mode`: `exact` (default) \| `keyframe` | reply `{time}` (the start of the frame on screen) after it is on screen. One seek runs at a time and only the newest waiting one is kept: a replaced one is answered `{superseded: true}` (PLAN.md §6) |
| `step` | `frames` (±n) | an exact seek n frames from the frame on screen; waiting steps add up. Reply like `seek` |
| `rate` | `rate` | playback speed (0.25–4), with sound at every rate, pitch kept (time-stretched), and the audio still the clock. It applies while playing with no gap (FFmpeg: within 20 ms). When decoding can't keep up (4K60 at 3–4×, say), the picture skips frames and the sound keeps going. Reply `{time}` (the frame on screen) |
| `volume` | `volume` (0–1), `mute` | preview only |
| `stats` | | `{rendered, dropped}` frames since start (for benchmarks). FFmpeg also gives `avSync` {`samples`, `mean`, `min`, `max`, `beyondFrame`, `displayLatency`} since the last `play`: for each frame whose display time the GPU reported, the audio clock at that moment minus the frame's time (µs; positive = the picture is late; `beyondFrame` counts frames more than one frame duration off). `displayLatency` is the measured time from presenting a frame to seeing it; frames are presented that much early. FFmpeg also gives `audio` {`queued` (µs), `clock` (the time being heard now, or null when no sound is playing)} and `cache` {`frames`, `megabytes`, `hits`, `from`, `to`}: the frame cache (below) |
| `frame` | `time`, `width`, `format`, `path`? | one frame as a JPEG/PNG (base64), of the timeline or a file (see "Media jobs") |
| `thumbnails` | `path`, `count` or `interval`, `width`, `format`, `exact` | job; `thumbnail` events (time + image) |
| `waveform` | `path`, `audioTrack`, `peaksPerSecond` | job; peaks as base64 bytes, one byte per window, -90..0 dB → 0..255 |
| `proxy` | `path`, `height`, `out` | job; all-intra proxy (MJPEG in MKV or MOV); clips then use it for preview (`proxy` on the clip), the original for export |
| `export` | `out`, `container`, `video` {codec, bitrate/quality, hw}, `audio` {codec, bitrate}, `range` | job; `progress` events; `done` with size and time |
| `cancel` | `job` | `{}`; the job ends with `done {job, cancelled: true}`. `not_found` if it isn't running |
| `shutdown` | | exits cleanly |

### Events
`hello`, `state` (playing/paused/buffering/ended), `position` (time, at most every 50 ms while
playing, and after each seek), `progress` (job, percent, stage, speed), `done` (job, result), `error`
(job or session, kind, message), `log` (only warnings the app should show).

### In the MVP

Built: `hello`, `ping`, `shutdown`, `probe`, `project.set`, `preview.*`, `play`, `pause`, `seek`,
`step`, `rate`, `volume`, `stats` and the `state` / `position` / `error` events (FFmpeg also
`preview.attachShared`, `preview.size`, `frame`, `thumbnails`, `waveform`, `proxy`, `cancel` and
the `progress` / `done` / `thumbnail` events). Every other command in the table is recognised and
answers `unsupported`.

Frame cache, FFmpeg: the engine keeps recent pictures on the GPU (192 MB of them: about 64 frames
of 1080p, 7 of 10-bit 4K), those nearest the playhead first: each frame shown, and the frames an
exact seek decodes on its way to its target. A `seek` or `step` while paused to a frame it has is
answered at once (about 1 ms), without decoding, so stepping back after playing or after a seek is
as quick as stepping forward; the decoder follows in the background, so `play` starts from there.
`project.set` empties it.

`project.set`, GStreamer: plays one clip, the first with a `source`, its source whole.

`project.set`, FFmpeg: plays the timeline. What shows at each time is the clip on the topmost video
track there, with its sound; where no video track has a clip, black and silence. Every audio track
is mixed under that (a clip without sound lets them through). A project with no clip on a video
track plays its first audio track in the video tracks' place. Each clip honours its `start`, `in`,
`duration` (missing = to the source's end), `speed` (0.25–4: the picture retimed, the sound
time-stretched with its pitch kept), `audioTrack`, `volume` and `mute`. Cuts are gap-free (the next
clip is opened and decoded ahead). Times on the wire are timeline times; seeks and steps stay
inside the timeline (a step forward moves by the frame on screen, a step back to the frame before
it), and playback ends at the end of the last clip. Not yet: effects, transitions and titles.

Sending `project.set` again with a project that shares a source file with the one playing is an
edit: playback carries on where it is, playing or paused, at the same `rate`. If the segment on
screen is unchanged (the same clip, unchanged, over the same stretch of timeline) and the audio
tracks are unchanged, nothing stops and the reply comes at once; otherwise the engine seeks to the
same time in the new timeline. A project with none of the same sources is a new one: it starts
over, paused at 0. A
project that doesn't add up (overlapping clips on a track, negative times, `speed` outside
0.25–4, a missing file) is refused with `bad_request` / `not_found`, a missing `audioTrack` with
`not_found`; a clip whose file can't be opened, or whose `in` is past the file's end, plays as
a gap, with an `error` event. It replies
`{time, duration}` (the first frame on screen, and the timeline's length, µs) once that frame is
shown. `seek`, `step`, `play` before it answer
`bad_request`.

## Media jobs

FFmpeg engine only (hello's `features` lists the ones built). Times are file times for a `path`
(µs from the file's start, as a clip's `in`), timeline times otherwise.

`thumbnails`, `waveform` and `proxy` are **jobs**: the reply comes at once, `{job}` (a number), and
the work runs on a thread of its own below playback's priority (playback doesn't drop frames while
they run). Two run at once; more wait (with `progress {stage: "waiting"}`). While running a job sends
`progress {job, percent, stage, speed}` (at most 4 a second; `speed` is media seconds per second,
or null), then ends with exactly one of `done {job, result}`, `done {job, cancelled: true}` (after
`cancel`), or `error {job, kind, message}` (a file that can't be read: `io`; no such stream:
`not_found`). Arguments that don't add up are refused in the reply (`bad_request`, `not_found`).

- **`thumbnails`** `{path, count | interval, width = 160, format = "jpeg" | "png", exact = false}`:
  pictures for a filmstrip. `count` (1–10000) spreads them evenly, each at the start of its share
  (`i × duration / count`); `interval` (µs, 40000 or more) puts one every `interval` from 0. Each comes
  as an event `thumbnail {job, index, time, frameTime, width, height, image}` (base64), in any order.
  By default each is the keyframe at or before its time (`frameTime` says which; quick: a filmstrip
  of a 1 h 1080p video takes well under a second); `exact` decodes the exact frame (slow on long
  GOPs). Pictures keep the display aspect and are turned upright (`width` is the picture's).
  Result: `{count}`.
- **`waveform`** `{path, audioTrack = 0, peaksPerSecond = 50}` (0.1–1000): the track's loudness,
  Lumen's format: one byte per window of `1 / peaksPerSecond` s, the window's loudest sample of
  any channel, -90..0 dB mapped to 0..255 (0 is -90 dB or quieter). Only that track is read (1 h of
  AAC in about 3 s). Result: `{peaksPerSecond, duration (µs), audioTrack, count, levels (base64)}`.
- **`proxy`** `{path, out, height = 540}` (16–4320, no larger than the source): a copy for the
  preview: MJPEG (every frame a keyframe, so a seek decodes one small frame), BT.601 full range as
  JPEG has it, the source's timestamps and rotation, and **every audio stream copied unchanged**
  (so `audioTrack` means the same). `out` must be absolute, local, `.mkv` or `.mov`, in a folder
  that exists; it is written as `<name>.part.<ext>` and renamed when finished (a cancelled or failed
  proxy leaves nothing). About 14× real time for 1080p, 2× for 4K HEVC. Result:
  `{out, width, height, frames, bytes, audioTracks}`.

A clip in `project.set` may name its proxy: `"proxy": "C:\…\a.proxy.mkv"`. The preview plays the
proxy instead of `source` when it exists and opens (else `source`, so a project can name a proxy
still being made); `frame` and export use `source`. Changing `proxy` is an edit like any other.

**`frame`** `{time, width = 1280, format = "jpeg" | "png", path?}` is a request, not a job (it is
answered from a thread of its own): the exact frame at `time` of the file `path`, or without `path`
of the timeline (the clip on screen there, from its `source`; black, at the canvas's aspect, where
nothing is). Reply `{time, frameTime, width, height, format, image}` (base64); `frameTime` is the
frame's start (a timeline time without `path`).

## Preview drawn into the page

Instead of a child window on top of the app (which HTML can't draw over), the engine can write
finished frames into memory the app shares with its page, and the page draws them in a `<canvas>`.
Engines that can do this list `"preview.shared"` in hello's `features`.

### `preview.attachShared`

The app creates the memory (WebView2 `CreateSharedBuffer`), writes the header below, and duplicates
the file-mapping handle into the engine process. Args:
`{mapping, bytes, version, headerBytes, slots, slotBytes, maxWidth, maxHeight, lead?}`.

- `mapping`: the handle value, valid in the engine. **The engine owns it from then on, including
  when it refuses** (it closes it), so the app never closes its duplicate.
- `version` must be `1`, else `unsupported`. Sizes that don't add up (fewer than 2 slots, a slot
  smaller than `maxWidth × maxHeight × 4`, `bytes` too small, a header that doesn't match the args)
  give `bad_request`; a handle that can't be mapped gives `io`.
- `lead` (optional, µs, 0–500000): how long the page takes from a new frame in memory to it being
  on screen. Default: two display refreshes.
- It replaces whatever preview was attached (a child window is hidden), and the frame on screen is
  written at once, even while paused.

### `preview.size`

`{width, height}`: the box the page draws into, in physical pixels (1–16384). The engine writes the
picture fitted inside it keeping its display aspect, with **no bars**, so the page centres it. Small
sources are scaled up; nothing is written larger than `maxWidth × maxHeight`. Before the first
`preview.size` the picture is written at its display size (capped to max). The current frame is
rewritten at the new size.

`preview.detach` stops writing and releases the memory. `seek`, `step` and `project.set` reply after
their frame has been published.

### Memory layout (version 1)

Little-endian u32 words. The app writes the header; the engine writes the rest.

| Offset | Field |
|---|---|
| 0 | magic `0x464D534C` ("LSMF") |
| 4 | version (1) |
| 8 | slots (3) |
| 12 | slotBytes |
| 16 | headerBytes (256) |
| 20 / 24 | maxWidth / maxHeight |
| 32 | newest serial (0 = nothing yet; written last) |
| 36 | newest slot |
| 64 + 32·s | slot s: serial, width, height, stride (bytes), format (1 = BGRA8), reserved, pts low, pts high (i64 µs) |
| headerBytes + s·slotBytes | slot s pixels, top row first |

Publishing a frame: take slot `(newest slot + 1) % slots` and serial `newest + 1` (skipping 0);
write the pixels, then the slot's meta with its serial last; release fence; store the newest slot,
then the newest serial (release). The page draws when the newest serial changes; with 3 slots the
engine would have to publish two more frames while the page copies one before it overwrites it.

### Stats and sync

While attached, `stats` gives `shared` {`written` (frames published), `skippedWrites` (frames not
published because the reader still held a slot; always 0 today, the readback is synchronous),
`copyMs` and `writeMs` {`p50`, `p95`} (GPU readback and the copy into memory), `width`, `height`};
otherwise `shared` is null.

There is no report of when the page actually shows a frame, so `avSync` in this mode is an estimate:
each frame is published `lead` + the measured publish time ahead of the audio, and its "seen" time is
taken as publish time + `lead`.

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
          "audioTrack": 0,       // index among the source's audio streams (0 = first audio stream, not the stream index), null = none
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

- `canvas` width/height are the **display** size: after rotation and sample aspect ratio (a portrait
  phone video is 1080×1920). The MVP engines ignore `canvas` and `audioTrack` (they play the
  source's first audio stream); this is what they will mean.
- Video tracks are layers: a later video track covers the ones before it.
- The app always sends the **whole** project on `project.set`; the engine diffs it against its current
  timeline and applies only the changes (so dragging a clip edge doesn't rebuild everything). Keep
  ids stable; an unknown id is a new item, a missing id is removed.
- Each backend maps effects to its own implementation (GStreamer: GES effects; FFmpeg: our
  shaders). Unknown effect types → an error event for that effect, the rest still plays.
