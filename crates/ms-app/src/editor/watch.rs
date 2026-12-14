//! Filesystem watching for open editors: one `notify` watcher per parent
//! directory, shared and refcounted, with events debounced 150 ms per file
//! and delivered over a channel the owning `EditorView` awaits on the main
//! thread (map section 8).

use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{App, Global};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// Reference counts per key. `acquire` reports the first reference and
/// `release` the last, which is when a watch is created or dropped.
#[derive(Debug)]
pub struct RefCounts<K: Hash + Eq + Clone> {
    counts: HashMap<K, usize>,
}

impl<K: Hash + Eq + Clone> Default for RefCounts<K> {
    fn default() -> Self {
        Self {
            counts: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Clone> RefCounts<K> {
    /// True when this is the first reference to `key`.
    pub fn acquire(&mut self, key: &K) -> bool {
        let n = self.counts.entry(key.clone()).or_insert(0);
        *n += 1;
        *n == 1
    }

    /// True when that was the last reference to `key`. Releasing an unknown
    /// key is a no-op that returns false.
    pub fn release(&mut self, key: &K) -> bool {
        match self.counts.get_mut(key) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            Some(_) => {
                self.counts.remove(key);
                true
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.counts.len()
    }
}

/// What the notify callback tells the debounce thread.
enum Msg {
    /// An event touched this path.
    File(PathBuf),
    /// Something happened to the directory as a whole (or events were lost):
    /// every watched file in it is suspect.
    Dir(PathBuf),
}

/// Who wants to hear about which file.
#[derive(Default)]
struct Subs {
    next_id: u64,
    by_file: HashMap<PathBuf, Vec<(u64, smol::channel::Sender<()>)>>,
    by_dir: HashMap<PathBuf, Vec<(u64, smol::channel::Sender<()>)>>,
}

/// What a debounce deadline is for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    File(PathBuf),
    Dir(PathBuf),
}

/// Our atomic-save temp files (containing `.ms-tmp-`): never interesting
/// to directory subscribers.
fn is_save_temp(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.') && n.contains(".ms-tmp-"))
}

#[derive(Default)]
struct Dirs {
    refs: RefCounts<PathBuf>,
    watchers: HashMap<PathBuf, RecommendedWatcher>,
}

/// The shared watcher service.
pub struct Hub {
    tx: Sender<Msg>,
    dirs: Mutex<Dirs>,
    subs: Arc<Mutex<Subs>>,
    warned: AtomicBool,
}

/// Dropping it ends the subscription and, for the last file of a directory,
/// the directory watch.
pub struct WatchHandle {
    hub: Arc<Hub>,
    /// The subscribed file, or the subscribed directory itself.
    path: PathBuf,
    is_dir: bool,
    id: u64,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        let (tx, rx) = channel();
        let subs = Arc::new(Mutex::new(Subs::default()));
        let thread_subs = subs.clone();
        std::thread::spawn(move || debounce_loop(&rx, &thread_subs));
        Arc::new(Hub {
            tx,
            dirs: Mutex::new(Dirs::default()),
            subs,
            warned: AtomicBool::new(false),
        })
    }

    /// Watch `file` (via its parent directory). The receiver gets one `()`
    /// per debounced burst of events touching the file, coalesced.
    pub fn subscribe(
        self: &Arc<Self>,
        file: &Path,
    ) -> Result<(WatchHandle, smol::channel::Receiver<()>), String> {
        let dir = file
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", file.display()))?;
        self.acquire_dir(dir)?;
        let (tx, rx) = smol::channel::bounded(1);
        let mut subs = self.subs.lock().unwrap();
        subs.next_id += 1;
        let id = subs.next_id;
        subs.by_file
            .entry(file.to_path_buf())
            .or_default()
            .push((id, tx));
        drop(subs);
        let handle = WatchHandle {
            hub: self.clone(),
            path: file.to_path_buf(),
            is_dir: false,
            id,
        };
        Ok((handle, rx))
    }

    /// Watch the directory `dir` itself. The receiver gets one `()` per
    /// debounced burst of events on its entries (or on `dir` itself being
    /// removed or renamed), ignoring our own save temp files.
    pub fn subscribe_dir(
        self: &Arc<Self>,
        dir: &Path,
    ) -> Result<(WatchHandle, smol::channel::Receiver<()>), String> {
        self.acquire_dir(dir)?;
        let (tx, rx) = smol::channel::bounded(1);
        let mut subs = self.subs.lock().unwrap();
        subs.next_id += 1;
        let id = subs.next_id;
        subs.by_dir
            .entry(dir.to_path_buf())
            .or_default()
            .push((id, tx));
        drop(subs);
        let handle = WatchHandle {
            hub: self.clone(),
            path: dir.to_path_buf(),
            is_dir: true,
            id,
        };
        Ok((handle, rx))
    }

    /// Take a reference on the watcher for `dir`, creating it if needed.
    fn acquire_dir(&self, dir: &Path) -> Result<(), String> {
        let mut dirs = self.dirs.lock().unwrap();
        if dirs.refs.acquire(&dir.to_path_buf()) {
            match self.new_watcher(dir) {
                Ok(w) => {
                    dirs.watchers.insert(dir.to_path_buf(), w);
                }
                Err(e) => {
                    dirs.refs.release(&dir.to_path_buf());
                    return Err(format!("can't watch {}: {e}", dir.display()));
                }
            }
        }
        Ok(())
    }

    fn new_watcher(&self, dir: &Path) -> notify::Result<RecommendedWatcher> {
        let tx = self.tx.clone();
        let dir_owned = dir.to_path_buf();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                // The backend lost track (e.g. a queue overflow).
                let _ = tx.send(Msg::Dir(dir_owned.clone()));
                return;
            };
            // Reads and opens are not changes (and our own probes cause them).
            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }
            if event.need_rescan() || event.paths.is_empty() {
                let _ = tx.send(Msg::Dir(dir_owned.clone()));
            }
            for path in event.paths {
                let _ = tx.send(Msg::File(path));
            }
        })?;
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
        Ok(watcher)
    }

    /// True the first time it is called: callers show one notification per
    /// session when watching is unavailable.
    pub fn first_failure(&self) -> bool {
        !self.warned.swap(true, Ordering::SeqCst)
    }

    #[cfg(test)]
    fn watched_dirs(&self) -> usize {
        self.dirs.lock().unwrap().watchers.len()
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        {
            let mut subs = self.hub.subs.lock().unwrap();
            let map = if self.is_dir {
                &mut subs.by_dir
            } else {
                &mut subs.by_file
            };
            if let Some(list) = map.get_mut(&self.path) {
                list.retain(|(id, _)| *id != self.id);
                if list.is_empty() {
                    map.remove(&self.path);
                }
            }
        }
        let dir = if self.is_dir {
            Some(self.path.as_path())
        } else {
            self.path.parent()
        };
        let Some(dir) = dir else {
            return;
        };
        let mut dirs = self.hub.dirs.lock().unwrap();
        if dirs.refs.release(&dir.to_path_buf()) {
            dirs.watchers.remove(dir);
        }
    }
}

/// Trailing debounce per file or directory: each fires `DEBOUNCE` after its
/// last event.
/// Exits when every sender is gone (the hub and all watchers dropped).
fn debounce_loop(rx: &Receiver<Msg>, subs: &Mutex<Subs>) {
    let mut deadlines: HashMap<Key, Instant> = HashMap::new();
    loop {
        let received = match deadlines.values().min() {
            Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(Msg::File(path)) => {
                let due = Instant::now() + DEBOUNCE;
                let subs = subs.lock().unwrap();
                if subs.by_file.contains_key(&path) {
                    deadlines.insert(Key::File(path.clone()), due);
                }
                // An entry of a watched directory, or the directory itself
                // (removed or renamed).
                if let Some(parent) = path.parent()
                    && !is_save_temp(&path)
                    && subs.by_dir.contains_key(parent)
                {
                    deadlines.insert(Key::Dir(parent.to_path_buf()), due);
                }
                if subs.by_dir.contains_key(&path) {
                    deadlines.insert(Key::Dir(path), due);
                }
            }
            Ok(Msg::Dir(dir)) => {
                let due = Instant::now() + DEBOUNCE;
                let subs = subs.lock().unwrap();
                for file in subs.by_file.keys().filter(|f| f.parent() == Some(&dir)) {
                    deadlines.insert(Key::File(file.clone()), due);
                }
                if subs.by_dir.contains_key(&dir) {
                    deadlines.insert(Key::Dir(dir), due);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        let ready: Vec<Key> = deadlines
            .iter()
            .filter(|(_, t)| **t <= now)
            .map(|(p, _)| p.clone())
            .collect();
        for key in ready {
            deadlines.remove(&key);
            let subs = subs.lock().unwrap();
            let list = match &key {
                Key::File(path) => subs.by_file.get(path),
                Key::Dir(path) => subs.by_dir.get(path),
            };
            for (_, tx) in list.into_iter().flatten() {
                // Full means a wake-up is already pending.
                let _ = tx.try_send(());
            }
        }
    }
}

struct HubGlobal(Arc<Hub>);

impl Global for HubGlobal {}

/// The app-wide watcher service.
pub fn hub(cx: &mut App) -> Arc<Hub> {
    if let Some(g) = cx.try_global::<HubGlobal>() {
        return g.0.clone();
    }
    let hub = Hub::new();
    cx.set_global(HubGlobal(hub.clone()));
    hub
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn refcounts_report_first_and_last() {
        let mut r = RefCounts::<&str>::default();
        assert!(r.acquire(&"a"));
        assert!(!r.acquire(&"a"));
        assert!(r.acquire(&"b"));
        assert_eq!(r.len(), 2);
        assert!(!r.release(&"a"));
        assert!(r.release(&"a"));
        assert_eq!(r.len(), 1);
        assert!(r.release(&"b"));
        assert_eq!(r.len(), 0);
    }

    #[test]
    fn releasing_an_unknown_key_is_harmless() {
        let mut r = RefCounts::<&str>::default();
        assert!(!r.release(&"zzz"));
        assert!(r.acquire(&"zzz"));
    }

    fn next(rx: &smol::channel::Receiver<()>, wait: Duration) -> bool {
        smol::block_on(smol::future::or(async { rx.recv().await.is_ok() }, async {
            smol::Timer::after(wait).await;
            false
        }))
    }

    const SOON: Duration = Duration::from_secs(2);

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().canonicalize().unwrap();
        (d, dir)
    }

    #[test]
    fn delivers_create_replace_and_delete() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let file = dir.join("a.txt");
        let (_h, rx) = hub.subscribe(&file).unwrap();

        fs::write(&file, "one").unwrap();
        assert!(next(&rx, SOON), "no event for create");

        // An agent's atomic replace: write a temp file, rename over.
        let tmpf = dir.join(".a.txt.tmp");
        fs::write(&tmpf, "two").unwrap();
        fs::rename(&tmpf, &file).unwrap();
        assert!(next(&rx, SOON), "no event for rename-over");

        fs::remove_file(&file).unwrap();
        assert!(next(&rx, SOON), "no event for delete");
    }

    #[test]
    fn other_files_in_the_directory_are_ignored() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let (_h, rx) = hub.subscribe(&dir.join("a.txt")).unwrap();
        fs::write(dir.join("other.txt"), "x").unwrap();
        assert!(!next(&rx, Duration::from_millis(500)));
    }

    #[test]
    fn a_burst_is_debounced() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let file = dir.join("a.txt");
        let (_h, rx) = hub.subscribe(&file).unwrap();
        for i in 0..20 {
            fs::write(&file, format!("{i}")).unwrap();
        }
        assert!(next(&rx, SOON));
        // The whole burst collapsed: nothing else is queued.
        assert!(!next(&rx, Duration::from_millis(400)));
    }

    #[test]
    fn directory_watch_is_shared_and_released_with_the_last_file() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let (h1, _r1) = hub.subscribe(&dir.join("a")).unwrap();
        let (h2, _r2) = hub.subscribe(&dir.join("b")).unwrap();
        assert_eq!(hub.watched_dirs(), 1);
        drop(h1);
        assert_eq!(hub.watched_dirs(), 1);
        drop(h2);
        assert_eq!(hub.watched_dirs(), 0);
    }

    #[test]
    fn unwatchable_directory_is_an_error_not_a_panic() {
        let hub = Hub::new();
        let result = hub.subscribe(Path::new("/definitely/not/a/dir/file.txt"));
        assert!(result.is_err());
        assert_eq!(hub.watched_dirs(), 0);
    }

    #[test]
    fn first_failure_reports_once() {
        let hub = Hub::new();
        assert!(hub.first_failure());
        assert!(!hub.first_failure());
    }

    #[test]
    fn dir_subscription_fires_on_create_rename_delete() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let (_h, rx) = hub.subscribe_dir(&dir).unwrap();
        let a = dir.join("a");
        let b = dir.join("b");

        fs::write(&a, "x").unwrap();
        assert!(next(&rx, SOON), "no event for create");
        fs::rename(&a, &b).unwrap();
        assert!(next(&rx, SOON), "no event for rename");
        fs::remove_file(&b).unwrap();
        assert!(next(&rx, SOON), "no event for delete");
    }

    #[test]
    fn dir_subscription_ignores_our_temp_files() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let (_h, rx) = hub.subscribe_dir(&dir).unwrap();
        // FSEvents may still report the directory's own creation after the
        // watch starts; only events caused by the temp file matter here.
        while next(&rx, Duration::from_millis(500)) {}
        let t = dir.join(".x.ms-tmp-1");
        fs::write(&t, "x").unwrap();
        fs::remove_file(&t).unwrap();
        assert!(!next(&rx, Duration::from_millis(600)));
    }

    #[test]
    fn dir_and_file_subscribers_share_one_watcher() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let file = dir.join("a.txt");
        let (_hf, rxf) = hub.subscribe(&file).unwrap();
        let (hd, _rxd) = hub.subscribe_dir(&dir).unwrap();
        assert_eq!(hub.watched_dirs(), 1);
        drop(hd);
        assert_eq!(hub.watched_dirs(), 1);
        fs::write(&file, "x").unwrap();
        assert!(next(&rxf, SOON), "file subscriber lost its watch");
    }

    #[test]
    fn dir_subscription_fires_when_dir_is_removed() {
        let (_d, dir) = tmp();
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        let hub = Hub::new();
        let (_h, rx) = hub.subscribe_dir(&sub).unwrap();
        fs::remove_dir(&sub).unwrap();
        assert!(next(&rx, SOON), "no event for removed directory");
    }

    #[test]
    fn dir_watch_is_released_with_the_handle() {
        let (_d, dir) = tmp();
        let hub = Hub::new();
        let (h, _rx) = hub.subscribe_dir(&dir).unwrap();
        assert_eq!(hub.watched_dirs(), 1);
        drop(h);
        assert_eq!(hub.watched_dirs(), 0);
    }
}
