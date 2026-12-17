//! The protocol (`protocol.md`): one JSON object per line on stdin (requests) and stdout (replies
//! and events). Identical in both repositories.

use std::path::PathBuf;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Bumped only for breaking changes; fields may be added freely.
pub const PROTOCOL: u32 = 1;

/// Every command of protocol 1; those not built yet answer `unsupported`.
pub const COMMANDS: &[&str] = &[
    "ping",
    "shutdown",
    "probe",
    "project.set",
    "preview.attach",
    "preview.rect",
    "preview.detach",
    "preview.attachShared",
    "preview.size",
    "play",
    "pause",
    "seek",
    "step",
    "rate",
    "volume",
    "stats",
    "frame",
    "thumbnails",
    "waveform",
    "proxy",
    "export",
    "cancel",
];

#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(
    dead_code,
    reason = "every kind of protocol 1; not every backend uses each"
)]
pub enum ErrorKind {
    BadRequest,
    NotFound,
    Unsupported,
    Busy,
    Io,
    Internal,
}

#[derive(Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::BadRequest, message)
    }
}

pub type Reply = Result<Value, Error>;

/// A request line, or why it isn't one (with its id when that much could be read).
pub fn parse(line: &str) -> Result<Request, (Option<u64>, Error)> {
    serde_json::from_str(line).map_err(|error| {
        let id = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|value| value["id"].as_u64());
        (id, Error::bad_request(format!("Not a request: {error}")))
    })
}

pub fn reply(id: u64, result: Reply) -> String {
    match result {
        Ok(result) => json!({ "id": id, "ok": true, "result": result }),
        Err(error) => json!({
            "id": id,
            "ok": false,
            "error": { "kind": error.kind, "message": error.message },
        }),
    }
    .to_string()
}

pub fn event(name: &str, data: Value) -> String {
    json!({ "event": name, "data": data }).to_string()
}

/// The one way out to stdout: every line goes through a single writer thread.
#[derive(Clone)]
pub struct Out(mpsc::Sender<String>);

impl Out {
    pub fn new(lines: mpsc::Sender<String>) -> Self {
        Self(lines)
    }

    /// Sends a reply; failed requests are logged too.
    pub fn reply(&self, id: u64, result: Reply) {
        let failed = result.is_err();
        let line = reply(id, result);
        if failed {
            warn!("{line}");
        }
        let _ = self.0.send(line);
    }

    /// Sends an event; `error` events are logged too.
    pub fn event(&self, name: &str, data: Value) {
        let line = event(name, data);
        if name == "error" {
            warn!("{line}");
        }
        let _ = self.0.send(line);
    }

    /// Ends the writer once every line sent before this one is out.
    pub fn finish(&self) {
        let _ = self.0.send(String::new());
    }

    pub fn error_event(&self, error: &Error) {
        self.event(
            "error",
            json!({ "kind": error.kind, "message": error.message }),
        );
    }
}

// Reading arguments.

pub fn arg_f64(args: &Value, name: &str) -> Result<f64, Error> {
    args[name]
        .as_f64()
        .ok_or_else(|| Error::bad_request(format!("`{name}` must be a number.")))
}

pub fn arg_i64(args: &Value, name: &str) -> Result<i64, Error> {
    args[name]
        .as_i64()
        .ok_or_else(|| Error::bad_request(format!("`{name}` must be an integer.")))
}

/// A local media file the app named: absolute, existing, never a network path.
pub fn arg_path(args: &Value, name: &str) -> Result<PathBuf, Error> {
    let text = args[name]
        .as_str()
        .ok_or_else(|| Error::bad_request(format!("`{name}` must be a path.")))?;
    local_path(text)
}

pub fn local_path(text: &str) -> Result<PathBuf, Error> {
    // Opening \\host\share makes Windows sign in to that host with the user's credentials.
    let lower = text.to_ascii_lowercase();
    if text.starts_with("\\\\") || text.starts_with("//") || lower.starts_with("\\\\?\\unc\\") {
        return Err(Error::bad_request("Network paths are refused."));
    }
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(Error::bad_request("The path must be absolute."));
    }
    if !path.is_file() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!("No such file: {text}"),
        ));
    }
    Ok(path)
}

/// The rectangle of `preview.attach` / `preview.rect`, in physical pixels of the parent's client area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub fn arg_rect(args: &Value) -> Result<Rect, Error> {
    let rect = &args["rect"];
    let get = |name: &str| {
        rect[name]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| Error::bad_request(format!("`rect.{name}` must be an integer.")))
    };
    let rect = Rect {
        x: get("x")?,
        y: get("y")?,
        width: get("width")?,
        height: get("height")?,
    };
    if rect.width < 0 || rect.height < 0 {
        return Err(Error::bad_request("`rect` must not have a negative size."));
    }
    Ok(rect)
}

/// The source of the one clip the MVP plays: the first clip with a `source` in the project.
#[allow(dead_code)] // the GStreamer engine plays this; FFmpeg reads the whole project
pub fn first_source(project: &Value) -> Result<PathBuf, Error> {
    let source = project["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|track| track["clips"].as_array().into_iter().flatten())
        .find_map(|clip| clip["source"].as_str())
        .ok_or_else(|| Error::bad_request("The project has no clip with a `source`."))?;
    local_path(source)
}

/// `seek`'s `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekMode {
    Exact,
    Keyframe,
}

pub fn arg_seek_mode(args: &Value) -> Result<SeekMode, Error> {
    match args["mode"].as_str() {
        None | Some("exact") => Ok(SeekMode::Exact),
        Some("keyframe") => Ok(SeekMode::Keyframe),
        Some(other) => Err(Error::bad_request(format!(
            "`mode` must be exact or keyframe, not {other}."
        ))),
    }
}

/// The reply to a seek that a newer one replaced before it was done.
pub fn superseded() -> Reply {
    Ok(json!({ "superseded": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_request() {
        let request = parse(r#"{"id":7,"cmd":"seek","args":{"time":1000000}}"#).unwrap();
        assert_eq!((request.id, request.cmd.as_str()), (7, "seek"));
        assert_eq!(request.args["time"], 1_000_000);
        assert!(parse(r#"{"id":1,"cmd":"ping"}"#).unwrap().args.is_null());
    }

    #[test]
    fn a_bad_line_keeps_its_id_when_it_has_one() {
        let (id, error) = parse(r#"{"id":3,"args":{}}"#).unwrap_err();
        assert_eq!((id, error.kind), (Some(3), ErrorKind::BadRequest));
        assert_eq!(parse("not json").unwrap_err().0, None);
    }

    #[test]
    fn writes_replies_and_events() {
        let ok: Value = serde_json::from_str(&reply(1, Ok(json!({})))).unwrap();
        assert_eq!(ok, json!({ "id": 1, "ok": true, "result": {} }));
        let failed: Value =
            serde_json::from_str(&reply(2, Err(Error::new(ErrorKind::Unsupported, "no")))).unwrap();
        assert_eq!(failed["error"]["kind"], "unsupported");
        let hello: Value = serde_json::from_str(&event("hello", json!({ "protocol": 1 }))).unwrap();
        assert_eq!(hello["event"], "hello");
    }

    #[test]
    fn refuses_network_and_relative_paths() {
        for path in [
            r"\\host\share\a.mp4",
            "//host/share/a.mp4",
            r"\\?\UNC\host\a.mp4",
        ] {
            assert_eq!(
                local_path(path).unwrap_err().message,
                "Network paths are refused."
            );
        }
        assert_eq!(local_path("a.mp4").unwrap_err().kind, ErrorKind::BadRequest);
        assert_eq!(
            local_path(r"C:\no\such\file.mp4").unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[test]
    fn reads_rects_and_modes() {
        let args =
            json!({ "rect": { "x": 1, "y": 2, "width": 3, "height": 4 }, "mode": "keyframe" });
        assert_eq!(
            arg_rect(&args).unwrap(),
            Rect {
                x: 1,
                y: 2,
                width: 3,
                height: 4
            }
        );
        assert_eq!(arg_seek_mode(&args).unwrap(), SeekMode::Keyframe);
        assert_eq!(arg_seek_mode(&json!({})).unwrap(), SeekMode::Exact);
        assert!(arg_rect(&json!({ "rect": { "x": 1 } })).is_err());
    }

    #[test]
    fn finds_the_first_source() {
        let project = json!({ "tracks": [{ "clips": [] }, { "clips": [{ "id": "x" }, { "source": "rel.mp4" }] }] });
        assert_eq!(
            first_source(&project).unwrap_err().kind,
            ErrorKind::BadRequest
        );
        assert!(first_source(&json!({ "tracks": [] })).is_err());
    }
}
