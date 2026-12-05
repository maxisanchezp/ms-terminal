//! Pure planning for the unsaved-edit backup cycle, and the startup notice.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui_kit::SharedString;
use ms_files::RecoveryStore;

/// What one backup cycle should do on disk.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BackupPlan {
    /// Paths to back up, with the hash of the text being written.
    pub write: Vec<(PathBuf, u64)>,
    /// Backups this session wrote for buffers that are no longer dirty.
    pub remove: Vec<PathBuf>,
    /// The writes whose path this session has not written yet: an earlier
    /// session's backup of it may exist and must be moved aside first.
    pub preserve_first: Vec<PathBuf>,
}

/// Stable within one process; never persisted.
pub fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Write each dirty path whose text differs from what was last written;
/// remove each written path that is no longer dirty. Never removes a backup
/// this session did not write (it may hold an earlier session's only copy).
pub fn plan_backups(dirty: &[(PathBuf, u64)], written: &HashMap<PathBuf, u64>) -> BackupPlan {
    let write: Vec<(PathBuf, u64)> = dirty
        .iter()
        .filter(|(path, hash)| written.get(path) != Some(hash))
        .cloned()
        .collect();
    let mut remove: Vec<PathBuf> = written
        .keys()
        .filter(|path| !dirty.iter().any(|(d, _)| d == *path))
        .cloned()
        .collect();
    remove.sort();
    let preserve_first = write
        .iter()
        .map(|(path, _)| path)
        .filter(|path| !written.contains_key(*path))
        .cloned()
        .collect();
    BackupPlan {
        write,
        remove,
        preserve_first,
    }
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

/// What a cycle's disk work achieved. Only successes change `written`.
#[derive(Debug, Default)]
pub struct BackupOutcome {
    pub written: Vec<(PathBuf, u64)>,
    pub removed: Vec<PathBuf>,
    /// The first write error, for a once-per-session warning.
    pub first_error: Option<String>,
}

/// Carry out a plan. A failed write is left out of `written` (so the next
/// cycle retries it); a failed remove stays in `written` and is retried too.
/// Every file operation runs under the guard's lock; once the app is
/// quitting the job stops and reports only what already succeeded.
pub fn run_backup_plan(
    guard: &RecoveryGuard,
    plan: BackupPlan,
    texts: HashMap<PathBuf, SharedString>,
) -> BackupOutcome {
    let mut outcome = BackupOutcome::default();
    for (path, hash) in &plan.write {
        let (path, hash) = (path.clone(), *hash);
        let Some(text) = texts.get(&path) else {
            continue;
        };
        // An earlier session's copy of this file must survive our first write.
        if plan.preserve_first.contains(&path) {
            match guard.job_op(|store| store.preserve(&path)) {
                None => return outcome,
                Some(Err(e)) => {
                    outcome.first_error.get_or_insert_with(|| e.to_string());
                    continue;
                }
                Some(Ok(())) => {}
            }
        }
        match guard.job_op(|store| store.write(&path, text)) {
            None => return outcome,
            Some(Ok(_)) => outcome.written.push((path, hash)),
            Some(Err(e)) => {
                outcome.first_error.get_or_insert_with(|| e.to_string());
            }
        }
    }
    for path in plan.remove {
        match guard.job_op(|store| store.remove(&path)) {
            None => return outcome,
            Some(Ok(())) => outcome.removed.push(path),
            Some(Err(_)) => {}
        }
    }
    outcome
}

/// A later signal this long after the first means the UI thread is hung.
const HUNG_AFTER: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
enum SignalAction {
    /// The first signal: ask the app to back up and quit.
    Forward,
    /// A repeat while the app is quitting.
    Ignore,
    /// A repeat after `HUNG_AFTER`: the app did not quit, so end the process.
    Exit,
}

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

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn plan_writes_new_and_changed_only() {
        let written = HashMap::from([(p("/a"), 1), (p("/b"), 2)]);
        let dirty = [(p("/a"), 1), (p("/b"), 3), (p("/c"), 4)];
        let plan = plan_backups(&dirty, &written);
        assert_eq!(plan.write, vec![(p("/b"), 3), (p("/c"), 4)]);
        assert!(plan.remove.is_empty());
    }

    #[test]
    fn plan_preserves_before_first_write_of_a_path_only() {
        let written = HashMap::from([(p("/a"), 1)]);
        let dirty = [(p("/a"), 2), (p("/b"), 3)];
        let plan = plan_backups(&dirty, &written);
        assert_eq!(plan.write, vec![(p("/a"), 2), (p("/b"), 3)]);
        assert_eq!(plan.preserve_first, vec![p("/b")]);
    }

    #[test]
    fn plan_removes_only_what_this_session_wrote() {
        // /old has a backup from an earlier session: never in `written`.
        let written = HashMap::from([(p("/saved"), 1), (p("/still"), 2)]);
        let dirty = [(p("/still"), 2)];
        let plan = plan_backups(&dirty, &written);
        assert_eq!(plan.remove, vec![p("/saved")]);
        assert!(plan.write.is_empty());
    }

    #[test]
    fn plan_is_empty_when_nothing_changed() {
        let written = HashMap::from([(p("/a"), 1)]);
        assert_eq!(
            plan_backups(&[(p("/a"), 1)], &written),
            BackupPlan::default()
        );
        assert_eq!(plan_backups(&[], &HashMap::new()), BackupPlan::default());
    }

    #[test]
    fn run_backup_plan_reports_only_successes() {
        let dir = tempfile::tempdir().unwrap();
        let store = guard_in(dir.path());
        store.store.write(&p("/gone"), "old").unwrap();
        let plan = BackupPlan {
            write: vec![(p("/a"), 7)],
            remove: vec![p("/gone")],
            ..Default::default()
        };
        let texts = HashMap::from([(p("/a"), SharedString::from("text"))]);
        let out = run_backup_plan(&store, plan, texts);
        assert_eq!(out.written, vec![(p("/a"), 7)]);
        assert_eq!(out.removed, vec![p("/gone")]);
        assert!(out.first_error.is_none());
        let listed = store.store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original, p("/a"));
    }

    fn guard_in(dir: &std::path::Path) -> RecoveryGuard {
        RecoveryGuard::new(RecoveryStore::new(dir.join("recovery")))
    }

    #[test]
    fn job_runs_normally_when_not_quitting() {
        let dir = tempfile::tempdir().unwrap();
        let guard = guard_in(dir.path());
        let plan = BackupPlan {
            write: vec![(p("/a"), 1)],
            ..Default::default()
        };
        let texts = HashMap::from([(p("/a"), SharedString::from("t"))]);
        let out = run_backup_plan(&guard, plan, texts);
        assert_eq!(out.written, vec![(p("/a"), 1)]);
        assert_eq!(guard.store.list().unwrap().len(), 1);
    }

    #[test]
    fn job_stops_after_quitting_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let guard = guard_in(dir.path());
        guard.store.write(&p("/gone"), "keep").unwrap();
        drop(guard.begin_quit());
        let plan = BackupPlan {
            write: vec![(p("/a"), 1)],
            remove: vec![p("/gone")],
            ..Default::default()
        };
        let texts = HashMap::from([(p("/a"), SharedString::from("t"))]);
        let out = run_backup_plan(&guard, plan, texts);
        assert!(out.written.is_empty() && out.removed.is_empty());
        assert!(out.first_error.is_none());
        let listed = guard.store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original, p("/gone"));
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
    fn run_backup_plan_reports_preserve_failure() {
        let dir = tempfile::tempdir().unwrap();
        let guard = guard_in(dir.path());
        guard.store.write(&p("/a"), "old").unwrap();
        // A read-only store dir makes the aside rename fail.
        let store_dir = guard.store.dir().to_path_buf();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let plan = BackupPlan {
            write: vec![(p("/a"), 1)],
            preserve_first: vec![p("/a")],
            ..Default::default()
        };
        let texts = HashMap::from([(p("/a"), SharedString::from("new"))]);
        let out = run_backup_plan(&guard, plan, texts);
        std::fs::set_permissions(&store_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if out.first_error.is_none() {
            return; // running as root: permissions do not block the rename
        }
        assert!(out.written.is_empty());
    }

    #[test]
    fn run_backup_plan_keeps_failed_writes_out_of_written() {
        let dir = tempfile::tempdir().unwrap();
        // The store dir is a file: every write fails.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let store = RecoveryGuard::new(RecoveryStore::new(blocker.join("recovery")));
        let plan = BackupPlan {
            write: vec![(p("/a"), 7)],
            ..Default::default()
        };
        let texts = HashMap::from([(p("/a"), SharedString::from("t"))]);
        let out = run_backup_plan(&store, plan, texts);
        assert!(out.written.is_empty());
        assert!(out.first_error.is_some());
    }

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
