// ALVR Lite: asynchronous, coalescing session.json writer.
//
// Problem: session.json used to be serialized and written to disk while the caller was holding the
// global SESSION_MANAGER write lock. The video send thread, the encoder callback
// (send_video_nal), the tracking loop and the compositor vsync wait all take that lock (read) for
// every frame or tracking sample. Any disk hiccup (slow HDD, antivirus scan, OneDrive sync) during
// a settings change or a client connection state change was therefore turned into a frame time
// spike on the streaming threads.
//
// Solution: callers only hand a snapshot of the session to this writer. A single background thread
// serializes and writes it. If more snapshots arrive while a write is in flight, only the latest
// one is kept (older states would be overwritten anyway). `flush()` blocks until everything queued
// so far is on disk, and must be called before the process exits.

use alvr_common::error;
use alvr_session::SessionConfig;
use serde_json as json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, OnceLock},
    thread,
};

struct WriterState {
    pending: Option<(PathBuf, SessionConfig)>,
    write_in_flight: bool,
}

struct SessionWriter {
    state: Mutex<WriterState>,
    condvar: Condvar,
}

static WRITER: OnceLock<&'static SessionWriter> = OnceLock::new();

fn writer() -> &'static SessionWriter {
    WRITER.get_or_init(|| {
        let writer: &'static SessionWriter = Box::leak(Box::new(SessionWriter {
            state: Mutex::new(WriterState {
                pending: None,
                write_in_flight: false,
            }),
            condvar: Condvar::new(),
        }));

        let spawn_result = thread::Builder::new()
            .name("alvr-session-writer".into())
            .spawn(move || writer_loop(writer));
        if let Err(e) = spawn_result {
            error!("Failed to spawn session writer thread: {e}");
        }

        writer
    })
}

fn writer_loop(writer: &'static SessionWriter) {
    loop {
        let (path, session) = {
            let mut state = writer.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(request) = state.pending.take() {
                    state.write_in_flight = true;
                    break request;
                }
                state = writer
                    .condvar
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
            }
        };

        if let Err(e) = write_session_now(&session, &path) {
            error!("Failed to save session to {}: {e}", path.display());
        }

        let mut state = writer.state.lock().unwrap_or_else(|e| e.into_inner());
        state.write_in_flight = false;
        writer.condvar.notify_all();
    }
}

/// Synchronous write. Writes to a temporary file first and then renames it, so a crash or power
/// loss during the write never leaves a truncated session.json behind.
pub fn write_session_now(session: &SessionConfig, path: &Path) -> std::io::Result<()> {
    let contents = json::to_string_pretty(session).map_err(std::io::Error::other)?;

    let temp_path = path.with_extension("json.tmp");
    fs::write(&temp_path, contents)?;
    fs::rename(&temp_path, path)
}

/// Queue a session snapshot to be written in background. Never blocks on disk I/O.
pub fn save_session_async(session: SessionConfig, path: &Path) {
    let writer = writer();

    let mut state = writer.state.lock().unwrap_or_else(|e| e.into_inner());
    state.pending = Some((path.to_owned(), session));
    writer.condvar.notify_all();
}

/// Block until all queued session snapshots have been written to disk.
pub fn flush() {
    let Some(writer) = WRITER.get() else {
        // Nothing was ever queued
        return;
    };

    let mut state = writer.state.lock().unwrap_or_else(|e| e.into_inner());
    while state.pending.is_some() || state.write_in_flight {
        state = writer
            .condvar
            .wait(state)
            .unwrap_or_else(|e| e.into_inner());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Run with: cargo test --release -p alvr_server_io -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_session_save_lock_hold_time() {
        const ITERATIONS: u32 = 200;
        let dir =
            std::env::temp_dir().join(format!("alvr_lite_writer_bench_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");
        let session = SessionConfig::default();

        // Upstream: serialization + write happen while the caller holds the session lock
        let mut synchronous = Duration::ZERO;
        let mut worst_synchronous = Duration::ZERO;
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            fs::write(&path, json::to_string_pretty(&session).unwrap()).unwrap();
            let elapsed = start.elapsed();
            synchronous += elapsed;
            worst_synchronous = worst_synchronous.max(elapsed);
        }

        // ALVR Lite: the caller only clones the session and queues it
        let mut queued = Duration::ZERO;
        let mut worst_queued = Duration::ZERO;
        for _ in 0..ITERATIONS {
            let start = Instant::now();
            save_session_async(session.clone(), &path);
            let elapsed = start.elapsed();
            queued += elapsed;
            worst_queued = worst_queued.max(elapsed);
        }
        flush();

        println!(
            "session.json save, time spent by the caller (holding the global lock): upstream avg \
             {:?} / max {:?}, ALVR Lite avg {:?} / max {:?}",
            synchronous / ITERATIONS,
            worst_synchronous,
            queued / ITERATIONS,
            worst_queued
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn async_save_then_flush_writes_latest_snapshot() {
        let dir =
            std::env::temp_dir().join(format!("alvr_lite_writer_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.json");

        let mut session = SessionConfig::default();
        for i in 0..20 {
            session.restart_settings_hash = i;
            save_session_async(session.clone(), &path);
        }
        flush();

        let written: SessionConfig = json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.restart_settings_hash, 19);
        assert!(!path.with_extension("json.tmp").exists());

        fs::remove_dir_all(&dir).ok();
    }
}
