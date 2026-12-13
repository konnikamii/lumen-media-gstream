//! The engine's log: `lumen-media.log` in the folder the app passes (`--log-dir`), else in
//! `%LOCALAPPDATA%\lumen-media\logs`. Never stdout (that is the protocol's). When the file passes
//! 5 MB it becomes `lumen-media.1.log` (replacing the older one) and a new file starts. Panics are
//! logged too. If the file can't be opened, logging is off and the engine still runs.
//! Identical in both repositories.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const NAME: &str = "lumen-media.log";
const OLD_NAME: &str = "lumen-media.1.log";

struct Log {
    dir: PathBuf,
    file: File,
    bytes: u64,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// The default folder: `%LOCALAPPDATA%\lumen-media\logs`.
pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| Path::new(&dir).join("lumen-media").join("logs"))
}

/// Opens the log in `dir` and logs panics; returns the file's path, or None if it can't be written.
pub fn init(dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(NAME);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let bytes = file.metadata().map_or(0, |m| m.len());
    *LOG.lock().unwrap_or_else(|p| p.into_inner()) = Some(Log {
        dir: dir.to_path_buf(),
        file,
        bytes,
    });
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write("ERROR", format_args!("panic: {info}"));
        // The last-chance message on stderr (PLAN.md §4).
        previous(info);
    }));
    Some(path)
}

/// Writes one line: `2026-12-13 14:52:07.123Z WARN  text` (UTC). Use the `info!`, `warn!`, `error!` macros.
pub fn write(level: &str, args: Arguments) {
    let mut guard = LOG.lock().unwrap_or_else(|p| p.into_inner());
    let Some(log) = guard.as_mut() else { return };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let line = format!(
        "{} {level:<5} {args}\n",
        timestamp(now.as_secs(), now.subsec_millis())
    );
    if log.bytes + line.len() as u64 > MAX_BYTES {
        let _ = log.file.flush();
        let (current, old) = (log.dir.join(NAME), log.dir.join(OLD_NAME));
        // Rust opens files with delete sharing, so the open file can be renamed.
        if std::fs::rename(&current, &old).is_ok()
            && let Ok(file) = OpenOptions::new().create(true).append(true).open(&current)
        {
            log.file = file;
            log.bytes = 0;
        }
    }
    if log.file.write_all(line.as_bytes()).is_ok() {
        log.bytes += line.len() as u64;
    }
}

/// UTC, from the system clock (no time-zone data needed).
fn timestamp(unix_seconds: u64, millis: u32) -> String {
    let (days, seconds) = (unix_seconds / 86_400, unix_seconds % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        millis
    )
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => { $crate::log::write("INFO", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => { $crate::log::write("WARN", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => { $crate::log::write("ERROR", format_args!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    #[test]
    fn timestamp_is_utc_civil_time() {
        assert_eq!(super::timestamp(0, 0), "1970-01-01 00:00:00.000Z");
        assert_eq!(super::timestamp(951_782_400, 5), "2000-02-29 00:00:00.005Z");
        assert_eq!(
            super::timestamp(1_797_173_527, 123),
            "2026-12-13 14:52:07.123Z"
        );
    }
}
