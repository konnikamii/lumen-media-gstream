//! `bench seek <file> [count]` and `bench play <file> [seconds]`: the numbers `COMPARISON.md` asks
//! for, measured the same way against either engine.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetProcessTimes;

use crate::App;

pub fn run(app: &Arc<App>, args: &[String]) -> Result<(), String> {
    let usage = "bench seek <file> [count] | bench play <file> [seconds]";
    let (Some(kind), Some(file)) = (args.first(), args.get(1)) else {
        return Err(usage.into());
    };
    let number = args.get(2).and_then(|n| n.parse::<u32>().ok());
    app.playback.quiet.store(true, Ordering::Relaxed);
    let result = match kind.as_str() {
        "seek" => seek(app, file, number.unwrap_or(50)),
        "play" => play(app, file, number.unwrap_or(60)),
        _ => Err(usage.into()),
    };
    app.playback.quiet.store(false, Ordering::Relaxed);
    result
}

/// The same pseudo-random times for every run and backend.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p * (sorted.len() - 1) as f64).round() as usize;
    sorted[rank.min(sorted.len() - 1)]
}

fn summary(name: &str, mut ms: Vec<f64>) -> String {
    ms.sort_by(f64::total_cmp);
    format!(
        "{name}: median {:.1} ms, p95 {:.1} ms, max {:.1} ms (n={})",
        percentile(&ms, 0.5),
        percentile(&ms, 0.95),
        ms.last().copied().unwrap_or(f64::NAN),
        ms.len()
    )
}

fn timed(app: &App, cmd: &str, args: Value) -> Result<(Value, f64), String> {
    let started = Instant::now();
    let result = app.client.call(cmd, args)?;
    Ok((result, started.elapsed().as_secs_f64() * 1000.0))
}

fn header(app: &Arc<App>, file: &str) -> Result<(), String> {
    println!(
        "== {} {} on {file}",
        app.client.backend(),
        app.client.hello["backendVersion"].as_str().unwrap_or("?")
    );
    println!(
        "cold start to hello: {} ms",
        app.client.cold_start.as_millis()
    );
    let path = std::fs::canonicalize(file).map_err(|error| format!("{file}: {error}"))?;
    let path = path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let mut probes = Vec::new();
    for _ in 0..5 {
        probes.push(timed(app, "probe", json!({ "path": path }))?.1);
    }
    println!("{}", summary("probe", probes));
    let started = Instant::now();
    let opened = crate::open(app, std::path::Path::new(&path))?;
    println!(
        "open (probe + window + project.set): {} ms",
        started.elapsed().as_millis()
    );
    println!("{opened}");
    Ok(())
}

fn seek(app: &Arc<App>, file: &str, count: u32) -> Result<(), String> {
    header(app, file)?;
    let duration = app.playback.duration.load(Ordering::Relaxed);
    let frame = app.playback.frame.load(Ordering::Relaxed).max(1);
    let span = (duration - 1_000_000).max(1) as f64;
    for mode in ["exact", "keyframe"] {
        let mut random = Lcg(42);
        let mut times = Vec::new();
        let mut wrong = 0;
        for _ in 0..count {
            let target = (random.next() * span) as i64;
            let (result, ms) = timed(app, "seek", json!({ "time": target, "mode": mode }))?;
            times.push(ms);
            if mode == "exact" {
                // The frame on screen must be the one showing at `target`.
                let shown = result["time"].as_i64().unwrap_or(i64::MIN);
                if shown > target || target - shown >= frame + frame / 10 {
                    wrong += 1;
                    if wrong <= 3 {
                        println!("  wrong frame: asked {target} µs, shown {shown} µs");
                    }
                }
            }
        }
        println!("{}", summary(&format!("{mode} seek"), times));
        if mode == "exact" {
            println!("exact seek wrong frame: {wrong}/{count}");
        }
    }
    // Frame steps from the middle: forward then back.
    timed(
        app,
        "seek",
        json!({ "time": duration / 2, "mode": "exact" }),
    )?;
    let mut forward = Vec::new();
    let mut back = Vec::new();
    let mut last = None;
    let mut steps_wrong = 0;
    for i in 0..20 {
        let (result, ms) = timed(
            app,
            "step",
            json!({ "frames": if i < 10 { 1 } else { -1 } }),
        )?;
        if i < 10 {
            forward.push(ms)
        } else {
            back.push(ms)
        }
        let shown = result["time"].as_i64();
        if let (Some(previous), Some(shown)) = (last, shown) {
            let expected = if i < 10 {
                previous + frame
            } else {
                previous - frame
            };
            let d: i64 = shown - expected;
            if d.abs() > frame / 4 {
                steps_wrong += 1;
            }
        }
        last = shown;
    }
    println!("{}", summary("step +1", forward));
    println!("{}", summary("step -1", back));
    println!("steps off by a frame or more: {steps_wrong}/19");
    Ok(())
}

fn cpu_time(handle: HANDLE) -> Duration {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        let _ = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
}

fn memory(handle: HANDLE) -> (u64, u64) {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        let _ = GetProcessMemoryInfo(
            handle,
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        );
    }
    (
        counters.WorkingSetSize as u64 / (1 << 20),
        counters.PeakWorkingSetSize as u64 / (1 << 20),
    )
}

fn play(app: &Arc<App>, file: &str, seconds: u32) -> Result<(), String> {
    header(app, file)?;
    let handle = HANDLE(app.client.process_handle().ok_or("no process handle")?);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let before = app.client.call("stats", Value::Null)?;
    let started = Instant::now();
    let cpu_started = cpu_time(handle);
    app.client.call("play", Value::Null)?;
    let deadline = started + Duration::from_secs(u64::from(seconds));
    let mut peak_ws = 0;
    while Instant::now() < deadline && !app.playback.ended.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        peak_ws = peak_ws.max(memory(handle).0);
    }
    let played = started.elapsed();
    let cpu_played = cpu_time(handle) - cpu_started;
    let stats = app.client.call("stats", Value::Null)?;
    app.client.call("pause", Value::Null)?;
    let position = app.playback.position.load(Ordering::Relaxed);
    let rendered =
        stats["rendered"].as_u64().unwrap_or(0) - before["rendered"].as_u64().unwrap_or(0);
    let dropped = stats["dropped"].as_u64().unwrap_or(0) - before["dropped"].as_u64().unwrap_or(0);
    let minutes = played.as_secs_f64() / 60.0;
    println!(
        "played {:.1} s (position {}): rendered {rendered}, dropped {dropped} ({:.1} per minute)",
        played.as_secs_f64(),
        crate::clock(position),
        dropped as f64 / minutes
    );
    // On-screen A/V sync, measured by the engine (FFmpeg only): audio clock minus frame time when
    // each frame appeared, in µs; positive means the picture is late.
    // Only frames that reached the screen are measured: keep the window visible.
    let sync = &stats["avSync"];
    if sync["samples"].as_u64() == Some(0) {
        println!("A/V sync on screen: no frame measured (was the window covered or minimised?)");
    }
    if let (Some(samples), Some(mean)) = (sync["samples"].as_u64(), sync["mean"].as_i64()) {
        let ms = |key: &str| sync[key].as_i64().unwrap_or(0) as f64 / 1000.0;
        println!(
            "A/V sync on screen: mean {:+.1} ms, min {:+.1} ms, max {:+.1} ms; {} of {samples} frames \
             off by more than a frame (display latency {:.1} ms; + = picture late)",
            mean as f64 / 1000.0,
            ms("min"),
            ms("max"),
            sync["beyondFrame"].as_u64().unwrap_or(0),
            ms("displayLatency")
        );
    }
    // The shared output's own numbers (since it was attached), when the preview is drawn there.
    let shared = &stats["shared"];
    if let Some(written) = shared["written"].as_u64() {
        let ms = |key: &str, q: &str| shared[key][q].as_f64().unwrap_or(0.0);
        println!(
            "shared preview {}x{}: {written} frames written, {} skipped; copy back {:.2} ms (p95 {:.2}), \
             write {:.2} ms (p95 {:.2})",
            shared["width"],
            shared["height"],
            shared["skippedWrites"],
            ms("copyMs", "p50"),
            ms("copyMs", "p95"),
            ms("writeMs", "p50"),
            ms("writeMs", "p95")
        );
    }
    println!(
        "while playing: CPU {:.1}% of one core ({:.1}% of all {cores} cores), memory {} MB",
        cpu_played.as_secs_f64() / played.as_secs_f64() * 100.0,
        cpu_played.as_secs_f64() / played.as_secs_f64() / cores * 100.0,
        peak_ws
    );
    std::thread::sleep(Duration::from_millis(500));
    let idle_from = cpu_time(handle);
    std::thread::sleep(Duration::from_secs(5));
    let idle = cpu_time(handle) - idle_from;
    println!(
        "while paused: CPU {:.2}% of one core, memory {} MB (peak {} MB)",
        idle.as_secs_f64() / 5.0 * 100.0,
        memory(handle).0,
        memory(handle).1
    );
    Ok(())
}
