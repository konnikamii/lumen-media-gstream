//! lumen-media: the media engine (GStreamer backend). Reads requests from stdin and writes
//! replies and events to stdout, one JSON line each (`protocol.md`). Nothing else ever goes to
//! stdout; it exits when stdin closes or on `shutdown`.

// No console window when the app starts it; stdin/stdout still work as pipes.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod protocol;

use std::io::{BufRead, Write};
use std::sync::mpsc;

use protocol::{COMMANDS, Error, ErrorKind, PROTOCOL, Request};
use serde_json::{Value, json};

const BACKEND: &str = "gstreamer";

fn main() {
    // One writer, so lines from different threads never interleave.
    let (out, lines) = mpsc::channel::<String>();
    let writer = std::thread::spawn(move || {
        let mut stdout = std::io::stdout().lock();
        for line in lines {
            if writeln!(stdout, "{line}")
                .and_then(|()| stdout.flush())
                .is_err()
            {
                break;
            }
        }
    });

    let _ = out.send(protocol::event(
        "hello",
        json!({
            "engine": env!("CARGO_PKG_VERSION"),
            "protocol": PROTOCOL,
            "backend": BACKEND,
            "backendVersion": null,
            "encoders": [],
            "decoders": [],
        }),
    ));

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        match protocol::parse(&line) {
            Ok(request) => {
                let shutdown = request.cmd == "shutdown";
                let _ = out.send(protocol::reply(request.id, handle(&request)));
                if shutdown {
                    break;
                }
            }
            Err((Some(id), error)) => {
                let _ = out.send(protocol::reply(id, Err(error)));
            }
            Err((None, error)) => {
                let _ = out.send(protocol::event(
                    "error",
                    json!({ "kind": error.kind, "message": error.message }),
                ));
            }
        }
    }
    drop(out);
    let _ = writer.join();
}

fn handle(request: &Request) -> Result<Value, Error> {
    match request.cmd.as_str() {
        "ping" | "shutdown" => Ok(json!({})),
        known if COMMANDS.contains(&known) => Err(Error::new(
            ErrorKind::Unsupported,
            format!("{known} is not built yet."),
        )),
        other => Err(Error::new(
            ErrorKind::BadRequest,
            format!("Unknown command {other}."),
        )),
    }
}
