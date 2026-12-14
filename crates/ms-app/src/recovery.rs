//! Pure planning for the unsaved-edit backup cycle, and the startup notice.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
#[cfg(unix)]
use std::time::{Duration, Instant};

use gpui_kit::SharedString;
use ms_files::RecoveryStore;

/// Stable within one process; never persisted.
pub fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The recovery store plus what keeps the backup job and the quit paths from
/// racing: the job takes `io` around every single file operation and stops
/// once `quitting` is set; a quit path sets `quitting` first, then takes `io`
/// (waiting for at most one in-flight operation) before touching the store.
#[derive(Debug)]
pub struct RecoveryGuard {
    pub store: RecoveryStore,
    quitting: AtomicBool,
    io: Mutex<()>,
}

impl RecoveryGuard {
    pub fn new(store: RecoveryStore) -> RecoveryGuard {
        RecoveryGuard {
            store,
            quitting: AtomicBool::new(false),
            io: Mutex::new(()),
        }
    }

    /// For a quit path: flag quitting, then wait out any in-flight job
    /// operation. Hold the guard while using `store`.
    pub fn begin_quit(&self) -> MutexGuard<'_, ()> {
        self.quitting.store(true, Ordering::SeqCst);
        self.lock_io()
    }

    fn lock_io(&self) -> MutexGuard<'_, ()> {
        self.io.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One job file operation: `None` (nothing done) once quitting is set.
    fn job_op<T>(&self, op: impl FnOnce(&RecoveryStore) -> T) -> Option<T> {
        let _io = self.lock_io();
        if self.quitting.load(Ordering::SeqCst) {
            return None;
        }
        Some(op(&self.store))
    }
}

/// Hash and write snapshots on the worker. Change the remembered hash only
/// after a successful write, so failures are retried on the next cycle.
pub fn run_backup_cycle(
    guard: &RecoveryGuard,
    texts: &HashMap<PathBuf, SharedString>,
    written: &mut HashMap<PathBuf, u64>,
) -> Option<String> {
    let mut first_error = None;
    for (path, text) in texts {
        let hash = text_hash(text);
        if written.get(path) == Some(&hash) {
            continue;
        }
        match guard.job_op(|store| store.write(path, text)) {
            None => return first_error,
            Some(Ok(_)) => {
                written.insert(path.clone(), hash);
            }
            Some(Err(e)) => {
                first_error.get_or_insert_with(|| e.to_string());
            }
        }
    }
    written.retain(|path, _| {
        if texts.contains_key(path) {
            return true;
        }
        match guard.job_op(|store| store.remove(path)) {
            Some(Ok(())) => false,
            Some(Err(e)) => {
                first_error.get_or_insert_with(|| e.to_string());
                true
            }
            None => true,
        }
    });
    first_error
}

/// A later signal this long after the first means the UI thread is hung.
#[cfg(unix)]
const HUNG_AFTER: Duration = Duration::from_secs(2);

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum SignalAction {
    /// The first signal: ask the app to back up and quit.
    Forward,
    /// A repeat while the app is quitting.
    Ignore,
    /// A repeat after `HUNG_AFTER`: the app did not quit, so end the process.
    Exit,
}

#[cfg(unix)]
fn signal_action(first: Option<Instant>, now: Instant) -> SignalAction {
    match first {
        None => SignalAction::Forward,
        Some(first) if now.duration_since(first) >= HUNG_AFTER => SignalAction::Exit,
        Some(_) => SignalAction::Ignore,
    }
}

/// Catch SIGTERM, SIGHUP and SIGINT. The receiver gets one `()` for the first
/// signal; a thread keeps watching so a hung UI thread cannot make the
/// process unkillable by signal. `None` when the handlers cannot be set.
#[cfg(unix)]
pub fn watch_signals() -> Option<smol::channel::Receiver<()>> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = match signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) {
        Ok(signals) => signals,
        Err(e) => {
            eprintln!("ms-terminal: cannot watch signals: {e}");
            return None;
        }
    };
    let (tx, rx) = smol::channel::unbounded();
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let mut first = None;
            for _ in signals.forever() {
                let now = Instant::now();
                match signal_action(first, now) {
                    SignalAction::Forward => {
                        first = Some(now);
                        let _ = tx.try_send(());
                    }
                    SignalAction::Ignore => {}
                    SignalAction::Exit => std::process::exit(1),
                }
            }
        });
    match spawned {
        Ok(_) => Some(rx),
        Err(e) => {
            eprintln!("ms-terminal: cannot watch signals: {e}");
            None
        }
    }
}

/// Windows has no signals to catch; the periodic backup is the safety net.
/// A future improvement is to back up on WM_ENDSESSION.
#[cfg(windows)]
pub fn watch_signals() -> Option<smol::channel::Receiver<()>> {
    None
}

/// The notification shown when an earlier session left backups behind.
pub fn startup_notice(dir: &std::path::Path, n: usize) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!(
        "Unsaved edits from an earlier session were saved in {} ({n} file{s}). Open them from a terminal; they are kept until you delete them.",
        dir.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[cfg(unix)]
    use std::time::Instant;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn guard_in(dir: &std::path::Path) -> RecoveryGuard {
        RecoveryGuard::new(RecoveryStore::session(dir).unwrap())
    }

    #[test]
    fn backup_cycle_writes_changes_and_removes_clean_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let guard = guard_in(dir.path());
        let mut texts = HashMap::from([(p("/a"), "first".into()), (p("/b"), "old".into())]);
        let mut written = HashMap::new();
        assert!(run_backup_cycle(&guard, &texts, &mut written).is_none());
        texts.insert(p("/a"), "second".into());
        texts.remove(&p("/b"));
        assert!(run_backup_cycle(&guard, &texts, &mut written).is_none());
        assert_eq!(written, HashMap::from([(p("/a"), text_hash("second"))]));
        let entries = guard.store.list().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read_to_string(&entries[0].file).unwrap(), "second");
        drop(guard.begin_quit());
        texts.clear();
        texts.insert(p("/c"), "late".into());
        run_backup_cycle(&guard, &texts, &mut written);
        assert_eq!(guard.store.list().unwrap(), entries);
    }

    #[test]
    fn signal_waits_for_in_flight_op() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let dir = tempfile::tempdir().unwrap();
        let guard = Arc::new(guard_in(dir.path()));
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let g = guard.clone();
        let op = std::thread::spawn(move || {
            g.job_op(|_| {
                held_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        held_rx.recv().unwrap();
        let entered = Arc::new(AtomicBool::new(false));
        let (g, e) = (guard.clone(), entered.clone());
        let quitter = std::thread::spawn(move || {
            let _io = g.begin_quit();
            e.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!entered.load(Ordering::SeqCst), "must wait for the op");
        release_tx.send(()).unwrap();
        quitter.join().unwrap();
        assert!(entered.load(Ordering::SeqCst));
        assert_eq!(op.join().unwrap(), Some(()));
    }

    #[test]
    fn failed_backup_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recovery");
        std::fs::write(&path, "blocked").unwrap();
        let guard = RecoveryGuard::new(RecoveryStore::new(path.clone()));
        let texts = HashMap::from([(p("/a"), "text".into())]);
        let mut written = HashMap::new();
        assert!(run_backup_cycle(&guard, &texts, &mut written).is_some());
        assert!(written.is_empty());
        std::fs::remove_file(path).unwrap();
        assert!(run_backup_cycle(&guard, &texts, &mut written).is_none());
        assert_eq!(written.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn signal_action_forwards_first_ignores_early_repeats_exits_late() {
        let t0 = Instant::now();
        assert_eq!(signal_action(None, t0), SignalAction::Forward);
        assert_eq!(
            signal_action(Some(t0), t0 + Duration::from_millis(1999)),
            SignalAction::Ignore
        );
        assert_eq!(
            signal_action(Some(t0), t0 + Duration::from_secs(2)),
            SignalAction::Exit
        );
    }

    #[test]
    fn text_hash_differs_for_different_text() {
        assert_eq!(text_hash("abc"), text_hash("abc"));
        assert_ne!(text_hash("abc"), text_hash("abd"));
    }

    #[test]
    fn startup_notice_pluralises() {
        let dir = std::path::Path::new("/s/recovery");
        assert_eq!(
            startup_notice(dir, 1),
            "Unsaved edits from an earlier session were saved in /s/recovery (1 file). Open them from a terminal; they are kept until you delete them."
        );
        assert!(startup_notice(dir, 2).contains("(2 files)"));
    }
}
