//! Starts the engine and speaks the protocol: requests with ids, replies matched to them, events
//! handed to a callback.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What to do with a reply when it arrives.
enum Waiter {
    Channel(Sender<Value>),
    /// Print it (typed commands).
    Print,
    /// Print it only if it failed (key presses in the preview window).
    ErrorsOnly,
}

pub struct Client {
    stdin: Mutex<ChildStdin>,
    next_id: AtomicU64,
    waiters: Arc<Mutex<HashMap<u64, Waiter>>>,
    child: Mutex<Child>,
    pub hello: Value,
    /// From starting the process to its `hello`.
    pub cold_start: Duration,
}

impl Client {
    pub fn start(
        engine: &Path,
        on_event: impl Fn(&Value) + Send + 'static,
    ) -> Result<Self, String> {
        let started = Instant::now();
        let mut child = Command::new(engine)
            // As the app does: the engine exits if we go away without closing its stdin.
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Could not start {}: {error}", engine.display()))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let waiters: Arc<Mutex<HashMap<u64, Waiter>>> = Arc::default();
        let (hello_tx, hello_rx) = mpsc::channel();
        let reader_waiters = waiters.clone();
        std::thread::spawn(move || {
            let mut hello_tx = Some(hello_tx);
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    println!("< (not JSON) {line}");
                    continue;
                };
                if value["event"] == "hello" {
                    if let Some(tx) = hello_tx.take() {
                        let _ = tx.send(value["data"].clone());
                    }
                    continue;
                }
                if let Some(id) = value["id"].as_u64() {
                    let waiter = reader_waiters.lock().ok().and_then(|mut w| w.remove(&id));
                    match waiter {
                        Some(Waiter::Channel(tx)) => {
                            let _ = tx.send(value);
                        }
                        Some(Waiter::ErrorsOnly) if value["ok"] == true => {}
                        _ => println!("< {line}"),
                    }
                } else {
                    on_event(&value);
                }
            }
            println!("(engine closed its output)");
        });
        let hello = hello_rx
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "The engine sent no hello.".to_string())?;
        Ok(Self {
            stdin: Mutex::new(stdin),
            next_id: AtomicU64::new(1),
            waiters,
            child: Mutex::new(child),
            hello,
            cold_start: started.elapsed(),
        })
    }

    pub fn backend(&self) -> &str {
        self.hello["backend"].as_str().unwrap_or("?")
    }

    fn send_with(&self, cmd: &str, args: Value, waiter: Waiter) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut waiters) = self.waiters.lock() {
            waiters.insert(id, waiter);
        }
        let request = json!({ "id": id, "cmd": cmd, "args": args });
        if let Ok(mut stdin) = self.stdin.lock() {
            let _ = writeln!(stdin, "{request}");
        }
    }

    /// Sends a request; its reply comes on the receiver.
    pub fn send(&self, cmd: &str, args: Value) -> Receiver<Value> {
        let (tx, rx) = mpsc::channel();
        self.send_with(cmd, args, Waiter::Channel(tx));
        rx
    }

    /// Sends a request and prints the reply when it comes.
    pub fn send_printed(&self, cmd: &str, args: Value) {
        self.send_with(cmd, args, Waiter::Print);
    }

    /// Sends a request and prints the reply only if it failed.
    pub fn send_quiet(&self, cmd: &str, args: Value) {
        self.send_with(cmd, args, Waiter::ErrorsOnly);
    }

    /// Sends a request and waits for its result (or its error message).
    pub fn call(&self, cmd: &str, args: Value) -> Result<Value, String> {
        let reply = self
            .send(cmd, args)
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| format!("No reply to {cmd}."))?;
        if reply["ok"] == true {
            Ok(reply["result"].clone())
        } else {
            Err(format!(
                "{cmd}: {} ({})",
                reply["error"]["message"].as_str().unwrap_or("?"),
                reply["error"]["kind"].as_str().unwrap_or("?")
            ))
        }
    }

    pub fn process_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        use std::os::windows::io::AsRawHandle;
        self.child.lock().ok().map(|child| child.as_raw_handle())
    }

    pub fn shutdown(&self) {
        let _ = self
            .send("shutdown", Value::Null)
            .recv_timeout(Duration::from_secs(5));
        if let Ok(mut child) = self.child.lock() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
        }
    }
}
