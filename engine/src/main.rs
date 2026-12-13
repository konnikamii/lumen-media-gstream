//! lumen-media: the media engine. Reads requests from stdin and writes replies and events to
//! stdout, one JSON line each (`protocol.md`). Nothing else ever goes to stdout; it exits when
//! stdin closes, on `shutdown`, or when the process given by `--parent-pid` ends. This file is
//! identical in both repositories; the backend is in `backend/`.
//!
//! Arguments (all optional): `--parent-pid <pid>`, `--log-dir <folder>`.

// No console window when the app starts it; stdin/stdout still work as pipes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod log;
mod backend;
mod preview;
mod protocol;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc;

use protocol::{Out, Request};

/// What the backend's loop receives: requests from stdin, and its own events from its threads.
pub enum Msg<E> {
    Request(Request),
    /// stdin closed or the parent process ended: the app quit or crashed.
    Closed,
    Backend(E),
}

struct Args {
    parent_pid: Option<u32>,
    log_dir: Option<PathBuf>,
}

fn args() -> Result<Args, String> {
    let mut args = Args {
        parent_pid: None,
        log_dir: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        let mut value = || iter.next().ok_or(format!("{arg} needs a value."));
        match arg.as_str() {
            "--parent-pid" => {
                let pid = value()?;
                args.parent_pid = Some(
                    pid.parse()
                        .map_err(|_| format!("Bad --parent-pid {pid}."))?,
                );
            }
            "--log-dir" => args.log_dir = Some(PathBuf::from(value()?)),
            other => return Err(format!("Unknown argument {other}.")),
        }
    }
    Ok(args)
}

/// Sends `Closed` when the process ends (or is already gone). A process handle, unlike the pid,
/// can't be reused by a new process.
fn watch_parent(pid: u32, tx: mpsc::Sender<Msg<backend::Event>>) {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    std::thread::spawn(move || {
        match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
            Ok(handle) => {
                let ended = unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0;
                unsafe {
                    let _ = CloseHandle(handle);
                }
                if !ended {
                    warn!("Can't watch the parent process {pid}.");
                    return;
                }
                info!("The parent process {pid} ended.");
            }
            Err(error) => info!("The parent process {pid} is gone ({error})."),
        }
        let _ = tx.send(Msg::Closed);
    });
}

fn main() {
    let args = args();
    let log_file = args
        .as_ref()
        .ok()
        .and_then(|a| a.log_dir.clone())
        .or_else(log::default_dir)
        .and_then(|dir| log::init(&dir));
    info!(
        "lumen-media {} ({}) started, pid {}",
        env!("CARGO_PKG_VERSION"),
        backend::NAME,
        std::process::id()
    );

    // One writer, so lines from different threads never interleave.
    let (lines_tx, lines) = mpsc::channel::<String>();
    let writer = std::thread::spawn(move || {
        let mut stdout = std::io::stdout().lock();
        for line in lines {
            // An empty line is `Out::finish`: everything before it is written.
            if line.is_empty() {
                break;
            }
            if writeln!(stdout, "{line}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let out = Out::new(lines_tx);
    let args = match args {
        Ok(args) => args,
        Err(message) => {
            error!("{message}");
            out.error_event(&protocol::Error::bad_request(message));
            out.finish();
            let _ = writer.join();
            std::process::exit(2);
        }
    };

    let (tx, rx) = mpsc::channel::<Msg<backend::Event>>();
    let mut engine = match backend::Engine::new(out.clone(), tx.clone()) {
        Ok(engine) => engine,
        Err(error) => {
            error!("The engine could not start: {}", error.message);
            out.error_event(&error);
            out.finish();
            let _ = writer.join();
            std::process::exit(1);
        }
    };
    let mut hello = engine.hello();
    hello["logFile"] = serde_json::json!(log_file);
    out.event("hello", hello);
    if let Some(pid) = args.parent_pid {
        watch_parent(pid, tx.clone());
    }

    let reader_out = out.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match protocol::parse(&line) {
                Ok(request) => {
                    if tx.send(Msg::Request(request)).is_err() {
                        return;
                    }
                }
                Err((Some(id), error)) => reader_out.reply(id, Err(error)),
                Err((None, error)) => reader_out.error_event(&error),
            }
        }
        let _ = tx.send(Msg::Closed);
    });

    for msg in rx {
        let request = match msg {
            Msg::Request(request) => request,
            Msg::Closed => break,
            Msg::Backend(event) => {
                engine.on_event(event);
                continue;
            }
        };
        match request.cmd.as_str() {
            "ping" => out.reply(request.id, Ok(serde_json::json!({}))),
            "shutdown" => {
                engine.shutdown();
                out.reply(request.id, Ok(serde_json::json!({})));
                break;
            }
            known if protocol::COMMANDS.contains(&known) => engine.on_request(request),
            other => out.reply(
                request.id,
                Err(protocol::Error::bad_request(format!(
                    "Unknown command {other}."
                ))),
            ),
        }
    }
    info!("Exiting.");
    engine.shutdown();
    out.finish();
    let _ = writer.join();
    // Backend threads may still be blocked (decoders, the stdin reader); don't wait for them.
    std::process::exit(0);
}
