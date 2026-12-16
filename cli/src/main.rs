//! lumen-media-cli: the test client. Starts the engine, prints what it writes, sends what you type,
//! opens a window for the preview and runs benchmarks. Identical in both repositories.
//!
//! ```text
//! lumen-media-cli [--engine <lumen-media.exe>]                       interactive
//! lumen-media-cli [--engine <exe>] bench seek <file> [count]         seek latency
//! lumen-media-cli [--engine <exe>] bench play <file> [seconds]       dropped frames, CPU, memory
//! ```
//!
//! `--shared` draws the preview through shared memory, as Lumen's page does (protocol.md, "Preview
//! drawn into the page"), at the window's size; `--shared-size WxH` fixes the size (benchmarks).
//! Engines without the `preview.shared` feature fall back to their window.
//!
//! Interactive commands: `open <file>` (probe, window, project.set), `window`, `bench seek|play …`,
//! `quit`, or any protocol command with optional JSON arguments: `probe {"path": "D:\\a.mp4"}`.
//! Keys in the window: Space play/pause, ←/→ one frame, Shift+←/→ 1 s exact, J/L 5 s keyframe
//! (hold to scrub), Home/End, ↑/↓ volume, M mute, 1–4 rate 0.5/1/2/4, Esc close.

mod bench;
mod client;
mod shared;
mod window;

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use serde_json::{Value, json};

use client::Client;
use window::{UiEvent, Window};

/// What the client knows about the engine's playback, from its events.
#[derive(Default)]
pub struct Playback {
    pub position: AtomicI64,
    pub duration: AtomicI64,
    /// Frame duration in µs, from the probe.
    pub frame: AtomicI64,
    pub playing: AtomicBool,
    pub ended: AtomicBool,
    pub volume: Mutex<(f64, bool)>,
    pub quiet: AtomicBool,
}

pub struct App {
    pub client: Client,
    pub playback: Arc<Playback>,
    pub window: OnceLock<Window>,
    window_closed: AtomicBool,
    /// `--shared`: the memory the preview is drawn into, and a fixed size (`--shared-size`).
    shared: Option<Arc<shared::SharedView>>,
    shared_size: Option<(u32, u32)>,
    shared_active: AtomicBool,
}

/// Takes `--name value` out of `args`.
fn take_option(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Some(value)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let engine = match take_option(&mut args, "--engine") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .map(|exe| exe.with_file_name("lumen-media.exe"))
            .unwrap_or_else(|_| PathBuf::from("lumen-media.exe")),
    };
    let shared_size = take_option(&mut args, "--shared-size").map(|size| {
        size.split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .unwrap_or_else(|| {
                eprintln!("--shared-size takes WxH, e.g. 1920x1080.");
                std::process::exit(2);
            })
    });
    let want_shared = shared_size.is_some() || args.iter().any(|a| a == "--shared");
    args.retain(|a| a != "--shared");

    let playback = Arc::new(Playback {
        volume: Mutex::new((1.0, false)),
        ..Default::default()
    });
    let events = playback.clone();
    let client = match Client::start(&engine, move |event| on_event(&events, event)) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let shared = if want_shared {
        let (w, h): (u32, u32) = shared_size.unwrap_or((3840, 2160));
        match shared::SharedView::create((w.max(3840), h.max(2160))) {
            Ok(view) => Some(Arc::new(view)),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let app = Arc::new(App {
        client,
        playback,
        window: OnceLock::new(),
        window_closed: AtomicBool::new(false),
        shared,
        shared_size,
        shared_active: AtomicBool::new(false),
    });

    if args.first().map(String::as_str) == Some("bench") {
        let result = bench::run(&app, &args[1..]);
        app.client.shutdown();
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    println!(
        "{} engine {} (protocol {}, {} {}), started in {} ms. Type `help`.",
        app.client.backend(),
        app.client.hello["engine"].as_str().unwrap_or("?"),
        app.client.hello["protocol"],
        app.client.backend(),
        app.client.hello["backendVersion"].as_str().unwrap_or("?"),
        app.client.cold_start.as_millis()
    );
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match cmd {
            "quit" | "exit" | "shutdown" => break,
            "help" => println!(
                "open <file> | window | bench seek <file> [count] | bench play <file> [seconds] | quit\n\
                 or a protocol command with JSON arguments, e.g. probe {{\"path\": \"D:\\\\a.mp4\"}}"
            ),
            "open" => match open(&app, Path::new(rest.trim_matches('"'))) {
                Ok(summary) => println!("{summary}"),
                Err(error) => eprintln!("{error}"),
            },
            "window" => {
                if let Err(error) = ensure_window(&app) {
                    eprintln!("{error}");
                }
            }
            "bench" => {
                let args: Vec<String> = rest.split_whitespace().map(String::from).collect();
                if let Err(error) = bench::run(&app, &args) {
                    eprintln!("{error}");
                }
            }
            _ => {
                let args: Value = if rest.is_empty() {
                    Value::Null
                } else {
                    match serde_json::from_str(rest) {
                        Ok(args) => args,
                        Err(error) => {
                            eprintln!("Arguments are not JSON: {error}");
                            continue;
                        }
                    }
                };
                app.client.send_printed(cmd, args);
            }
        }
    }
    app.client.shutdown();
}

fn on_event(playback: &Playback, event: &Value) {
    let data = &event["data"];
    match event["event"].as_str() {
        Some("position") => {
            if let Some(time) = data["time"].as_i64() {
                playback.position.store(time, Ordering::Relaxed);
            }
            return;
        }
        Some("state") => {
            let state = data["state"].as_str().unwrap_or("");
            playback
                .playing
                .store(state == "playing", Ordering::Relaxed);
            playback.ended.store(state == "ended", Ordering::Relaxed);
        }
        _ => {}
    }
    if !playback.quiet.load(Ordering::Relaxed) {
        println!("< {event}");
    }
}

/// Opens the preview window and attaches the engine's preview to it.
pub fn ensure_window(app: &Arc<App>) -> Result<Window, String> {
    if let Some(window) = app.window.get() {
        return Ok(*window);
    }
    let (events, ui) = mpsc::channel();
    let window = Window::open(
        &format!("lumen-media-cli: {}", app.client.backend()),
        events,
    )?;
    let _ = app.window.set(window);
    attach_preview(app, &window)?;
    let ui_app = app.clone();
    std::thread::spawn(move || {
        for event in ui {
            handle_ui(&ui_app, event);
        }
    });
    let title_app = app.clone();
    std::thread::spawn(move || {
        while !title_app.window_closed.load(Ordering::Relaxed) {
            let p = &title_app.playback;
            let state = if p.playing.load(Ordering::Relaxed) {
                "playing"
            } else if p.ended.load(Ordering::Relaxed) {
                "ended"
            } else {
                "paused"
            };
            window.set_title(&format!(
                "lumen-media-cli: {}  {} / {}  {state}",
                title_app.client.backend(),
                clock(p.position.load(Ordering::Relaxed)),
                clock(p.duration.load(Ordering::Relaxed)),
            ));
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    Ok(window)
}

/// Attaches the engine's preview to `window`: through shared memory with `--shared` (if the engine
/// offers it), else as a child window.
fn attach_preview(app: &App, window: &Window) -> Result<(), String> {
    let (width, height) = window.client_size();
    if let Some(memory) = &app.shared {
        let offered = app.client.hello["features"]
            .as_array()
            .is_some_and(|features| features.iter().any(|f| f == "preview.shared"));
        if offered {
            let process = app.client.process_handle().ok_or("no process handle")?;
            let args = memory.attach_args(windows::Win32::Foundation::HANDLE(process))?;
            app.client.call("preview.attachShared", args)?;
            let (w, h) = app
                .shared_size
                .unwrap_or((width.max(1) as u32, height.max(1) as u32));
            app.client
                .call("preview.size", json!({ "width": w, "height": h }))?;
            app.shared_active.store(true, Ordering::Relaxed);
            shared::paint(memory.clone(), window.hwnd());
            return Ok(());
        }
        eprintln!(
            "This engine can't draw into shared memory (no `preview.shared`): using its window."
        );
    }
    app.client.call(
        "preview.attach",
        json!({ "parentHwnd": window.hwnd(), "rect": { "x": 0, "y": 0, "width": width, "height": height }, "scale": 1.0 }),
    )?;
    Ok(())
}

pub fn clock(us: i64) -> String {
    let ms = us.max(0) / 1000;
    format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn handle_ui(app: &App, event: UiEvent) {
    let client = &app.client;
    let p = &app.playback;
    let position = p.position.load(Ordering::Relaxed);
    let duration = p.duration.load(Ordering::Relaxed);
    let seek = |time: i64, mode: &str| {
        let time = time.clamp(0, (duration - 1).max(0));
        p.position.store(time, Ordering::Relaxed);
        client.send_quiet("seek", json!({ "time": time, "mode": mode }));
    };
    match event {
        UiEvent::Resized { width, height } => {
            if !app.shared_active.load(Ordering::Relaxed) {
                client.send_quiet(
                    "preview.rect",
                    json!({ "rect": { "x": 0, "y": 0, "width": width, "height": height } }),
                );
            } else if app.shared_size.is_none() && width > 0 && height > 0 {
                client.send_quiet("preview.size", json!({ "width": width, "height": height }));
            }
        }
        UiEvent::Closed => {
            app.window_closed.store(true, Ordering::Relaxed);
            client.send_quiet("preview.detach", Value::Null);
        }
        UiEvent::Key { vk, shift, ctrl: _ } => match vk {
            0x20 => {
                let cmd = if p.playing.load(Ordering::Relaxed) {
                    "pause"
                } else {
                    "play"
                };
                client.send_quiet(cmd, Value::Null);
            }
            0x25 if shift => seek(position - 1_000_000, "exact"),
            0x27 if shift => seek(position + 1_000_000, "exact"),
            0x25 => client.send_quiet("step", json!({ "frames": -1 })),
            0x27 => client.send_quiet("step", json!({ "frames": 1 })),
            0x4A => seek(position - 5_000_000, "keyframe"),
            0x4C => seek(position + 5_000_000, "keyframe"),
            0x24 => seek(0, "exact"),
            0x23 => seek(duration - 1_000_000, "exact"),
            0x26 | 0x28 | 0x4D => {
                let Ok(mut volume) = p.volume.lock() else {
                    return;
                };
                match vk {
                    0x26 => volume.0 = (volume.0 + 0.1).min(1.0),
                    0x28 => volume.0 = (volume.0 - 0.1).max(0.0),
                    _ => volume.1 = !volume.1,
                }
                client.send_quiet("volume", json!({ "volume": volume.0, "mute": volume.1 }));
            }
            0x31..=0x34 => {
                let rate = [0.5, 1.0, 2.0, 4.0][(vk - 0x31) as usize];
                client.send_quiet("rate", json!({ "rate": rate }));
            }
            0x1B => {
                if let Some(window) = app.window.get() {
                    window.close();
                }
            }
            _ => {}
        },
    }
}

/// Probes the file, opens the window and loads a one-clip project. Returns a summary line.
pub fn open(app: &Arc<App>, path: &Path) -> Result<String, String> {
    let path =
        std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let path = path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let probe = app.client.call("probe", json!({ "path": path }))?;
    let duration = probe["duration"].as_i64().unwrap_or(0);
    let video = probe["streams"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["kind"] == "video"))
        .cloned()
        .unwrap_or(Value::Null);
    let fps = (
        video["fps"]["num"].as_i64().unwrap_or(30),
        video["fps"]["den"].as_i64().unwrap_or(1).max(1),
    );
    let p = &app.playback;
    p.duration.store(duration, Ordering::Relaxed);
    p.frame
        .store(1_000_000 * fps.1 / fps.0.max(1), Ordering::Relaxed);
    p.position.store(0, Ordering::Relaxed);
    ensure_window(app)?;
    let project = json!({
        "schema": 1,
        "canvas": {
            "width": video["width"].as_i64().unwrap_or(1920),
            "height": video["height"].as_i64().unwrap_or(1080),
            "fps": { "num": fps.0, "den": fps.1 },
            "sampleRate": 48000
        },
        "tracks": [{
            "id": "v1", "kind": "video",
            "clips": [{ "id": "c1", "source": path, "start": 0, "in": 0, "duration": duration, "speed": 1.0, "audioTrack": 0 }]
        }]
    });
    app.client.call("project.set", project)?;
    Ok(format!(
        "{}: {} {}, {}x{} {}/{} fps, {}",
        path,
        probe["container"].as_str().unwrap_or("?"),
        video["codec"].as_str().unwrap_or("no video"),
        video["width"],
        video["height"],
        fps.0,
        fps.1,
        clock(duration)
    ))
}
