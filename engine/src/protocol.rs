//! The protocol (`protocol.md`): one JSON object per line on stdin (requests) and stdout (replies
//! and events).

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
    "play",
    "pause",
    "seek",
    "step",
    "rate",
    "volume",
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
    #[allow(dead_code, reason = "read once the backend commands are built")]
    pub args: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(
    dead_code,
    reason = "every kind of protocol 1; most come with the backend"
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
}

/// A request line, or why it isn't one (with its id when that much could be read).
pub fn parse(line: &str) -> Result<Request, (Option<u64>, Error)> {
    serde_json::from_str(line).map_err(|error| {
        let id = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|value| value["id"].as_u64());
        (
            id,
            Error::new(ErrorKind::BadRequest, format!("Not a request: {error}")),
        )
    })
}

pub fn reply(id: u64, result: Result<Value, Error>) -> String {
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
}
