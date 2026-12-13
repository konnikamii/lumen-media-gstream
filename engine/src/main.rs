//! lumen-media: the media engine. Reads requests from stdin and writes replies and events to
//! stdout, one JSON line each (`protocol.md`). Nothing else ever goes to stdout; it exits when
//! stdin closes or on `shutdown`. This file is identical in both repositories; the backend is in
//! `backend/`.

// No console window when the app starts it; stdin/stdout still work as pipes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod preview;
mod protocol;

use std::io::{BufRead, Write};
use std::sync::mpsc;

use protocol::{Out, Request};

/// What the backend's loop receives: requests from stdin, and its own events from its threads.
pub enum Msg<E> {
    Request(Request),
    /// stdin closed: the app quit or crashed.
    Closed,
    Backend(E),
}

fn main() {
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

    let (tx, rx) = mpsc::channel::<Msg<backend::Event>>();
    let mut engine = match backend::Engine::new(out.clone(), tx.clone()) {
        Ok(engine) => engine,
        Err(error) => {
            out.error_event(&error);
            out.finish();
            let _ = writer.join();
            std::process::exit(1);
        }
    };
    out.event("hello", engine.hello());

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
    engine.shutdown();
    out.finish();
    let _ = writer.join();
    // Backend threads may still be blocked (decoders, the stdin reader); don't wait for them.
    std::process::exit(0);
}
