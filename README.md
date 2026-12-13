# lumen-media-gstreamer

The **GStreamer** MVP of `lumen-media`, the media engine for Lumen's video editor: a separate
Windows program that opens media, seeks to exact frames, plays with sound in a preview window and,
later, plays and exports timelines. The app talks to it over stdin/stdout (`protocol.md`).

It is one of two MVPs built side by side (the other is `lumen-media-ffmpeg`); `COMPARISON.md`
decides which one becomes the engine. The plan is `PLAN.md`.

## Status

Phase 0 MVP built: `probe`, `project.set` (one clip), the preview in a child window, play/pause
with sound, exact and keyframe seeks (newest wins), frame steps, rate (with `scaletempo`), volume,
`stats`, and the `state` / `position` / `error` events, on `playbin` + `d3d12videosink` +
`wasapi2sink`, with `Discoverer` for `probe`.

## Build

Needs the SDK below (`PKG_CONFIG_PATH` and GStreamer's `bin` on `PATH`). Then:

```powershell
cargo build --release
cargo test
```

## Try it

`lumen-media-cli` starts the engine beside it, opens a window for the preview and sends what you type:

```powershell
./target/release/lumen-media-cli.exe
open D:\lumen-media-test\h264-1080p30-gop2.mp4
```

Keys in the window: **Space** play/pause, **←/→** one frame, **Shift+←/→** 1 s exact,
**J/L** 5 s keyframe (hold to scrub), **Home/End**, **↑/↓** volume, **M** mute, **1–4** rate
0.5/1/2/4, **Esc** close. The title shows the position. In the console, any protocol command works:
`probe {"path": "D:\\a.mp4"}`, `seek {"time": 12000000, "mode": "exact"}`, `stats`.

Benchmarks (`COMPARISON.md`):

```powershell
./target/release/lumen-media-cli.exe bench seek D:\lumen-media-test\h264-1080p30-gop2.mp4 50
./target/release/lumen-media-cli.exe bench play D:\lumen-media-test\hevc-2160p60-10bit.mp4 30
```

## Setting up GStreamer

1. Install the latest GStreamer **1.28.x, MSVC x86_64** from <https://gstreamer.freedesktop.org/download/>,
   with the development files (headers, `.lib`, `.pc`) and the "Complete" set of plugins.
2. Put `<GStreamer>\1.0\msvc_x86_64\bin` on `PATH` and set `PKG_CONFIG_PATH` to
   `<GStreamer>\1.0\msvc_x86_64\lib\pkgconfig`. `gstreamer-rs` finds the libraries through
   `pkg-config`; if the installer has no `pkg-config.exe`, install one (`pkgconfiglite`).
3. `engine/Cargo.toml` uses `gstreamer`, `gstreamer-video` and `gstreamer-pbutils` 0.25 (they build
   against 1.28.9); later `gstreamer-editing-services`.

## Release bundle

```powershell
./scripts/bundle-runtime.ps1          # builds, then writes dist/
./scripts/smoke-test.ps1 -Engine dist\lumen-media-gstreamer-0.1.0\lumen-media.exe -Media D:\lumen-media-test
```

Copies `lumen-media.exe`, an allow-list of plugins (into `lib\gstreamer-1.0`, where the engine
loads them from) and only the DLLs they import, plus the VC++ runtime. It fails if a plugin's
licence is not LGPL/MIT/BSD/MPL, if a GPL library (x264, x265, a52, dca, dvdread…) would ship, or
if GStreamer's FFmpeg was configured with `--enable-gpl`. It then writes the licence texts and
`LICENSES.md`, and zips the folder with a `.sha256` and `dist/manifest.json` (the shape `PLAN.md` gives for the app's download). The smoke test runs the
engine with `PATH` cut down to `System32` against every reference file, which shows the folder needs
nothing from the SDK.

## Test media

```powershell
./scripts/make-test-media.ps1 -Ffmpeg <path to ffmpeg.exe> -Out D:\lumen-media-test
```

Writes the reference files `COMPARISON.md` measures with (never commit them).

## Licence

Apache-2.0 (`LICENSE`). Shipped third-party libraries keep their own (LGPL) licences; see `PLAN.md` §3.
