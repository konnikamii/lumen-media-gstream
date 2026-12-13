//! lumen-media-cli: starts the engine, prints every line it writes, and sends what you type.
//!
//! `lumen-media-cli [path to lumen-media.exe]` (default: beside this exe). Type a command and
//! optional JSON arguments, e.g. `ping` or `probe {"path": "D:\\a.mp4"}`; `quit` sends `shutdown`.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn main() {
    let engine = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = std::env::current_exe().expect("this program's path");
            exe.with_file_name("lumen-media.exe")
        });
    let mut child = match Command::new(&engine)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("Could not start {}: {error}", engine.display());
            std::process::exit(1);
        }
    };
    let stdout = child.stdout.take().expect("piped stdout");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            println!("< {line}");
        }
        println!("(engine closed its output)");
    });

    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut next_id = 1u64;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (cmd, args) = line.split_once(' ').unwrap_or((line, ""));
        let cmd = if cmd == "quit" { "shutdown" } else { cmd };
        let args: Value = if args.trim().is_empty() {
            Value::Null
        } else {
            match serde_json::from_str(args) {
                Ok(args) => args,
                Err(error) => {
                    eprintln!("Arguments are not JSON: {error}");
                    continue;
                }
            }
        };
        let request = json!({ "id": next_id, "cmd": cmd, "args": args });
        next_id += 1;
        if writeln!(stdin, "{request}").is_err() {
            break;
        }
        if cmd == "shutdown" {
            break;
        }
    }
    drop(stdin);
    let _ = child.wait();
}
