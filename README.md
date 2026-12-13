# lumen-media-gstreamer

The **GStreamer** MVP of `lumen-media`, the media engine for Lumen's video editor: a separate
Windows program that opens media, seeks to exact frames, plays with sound in a preview window and,
later, plays and exports timelines. The app talks to it over stdin/stdout (`protocol.md`).

It is one of two MVPs built side by side (the other is `lumen-media-ffmpeg`); `COMPARISON.md`
decides which one becomes the engine. The plan is `PLAN.md`.

## Status

Skeleton: the protocol (handshake, `ping`, `shutdown`; other commands answer `unsupported`) and the
test client. No GStreamer code yet.

## Build

```powershell
cargo build
cargo test
cargo run -p lumen-media-cli          # starts target/debug/lumen-media.exe; type: ping
```

In the CLI, type a command and optional JSON arguments: `probe {"path": "D:\\Videos\\a.mp4"}`.

## Setting up GStreamer (before the first backend code)

1. Install GStreamer **1.26, MSVC x86_64**, both the *runtime* and the *development* installers
   from <https://gstreamer.freedesktop.org/download/> ("Complete" install).
2. Put `<GStreamer>\1.0\msvc_x86_64\bin` on `PATH` and set `PKG_CONFIG_PATH` to
   `<GStreamer>\1.0\msvc_x86_64\lib\pkgconfig`. `gstreamer-rs` finds the libraries through
   `pkg-config`; if the installer has no `pkg-config.exe`, install one (`pkgconfiglite`).
3. Add the crates to `engine/Cargo.toml` (`gstreamer`, `gstreamer-video`, `gstreamer-pbutils`,
   later `gstreamer-editing-services`; check <https://gitlab.freedesktop.org/gstreamer/gstreamer-rs>
   for the version that matches 1.26).

## Test media

```powershell
./scripts/make-test-media.ps1 -Ffmpeg <path to ffmpeg.exe> -Out D:\lumen-media-test
```

Writes the reference files `COMPARISON.md` measures with (never commit them).

## Licence

Apache-2.0 (`LICENSE`). Shipped third-party libraries keep their own (LGPL) licences; see `PLAN.md` §3.
