use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ms_term_core::{Palette, SpawnOptions, TermEvent, TerminalHandle};

fn sh(cmd: &str) -> SpawnOptions {
    SpawnOptions {
        cwd: None,
        shell: Some(("/bin/sh".into(), vec!["-c".into(), cmd.into()])),
        cols: 40,
        rows: 10,
        scrollback: 100,
    }
}

fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn rows(h: &TerminalHandle) -> Vec<String> {
    h.with_core(|c| {
        let s = c.snapshot(&Palette::default_dark());
        (0..10).map(|r| s.row_text(r)).collect()
    })
}

#[test]
fn output_reaches_core() {
    let h = TerminalHandle::spawn(sh("printf hello; sleep 1"), || {}).unwrap();
    assert!(wait_until(|| rows(&h)[0] == "hello"), "{:?}", rows(&h));
}

#[test]
fn input_is_echoed_by_cat() {
    let h = TerminalHandle::spawn(sh("cat"), || {}).unwrap();
    h.write(b"ping\r".to_vec());
    assert!(wait_until(|| rows(&h).iter().any(|r| r.contains("ping"))));
}

#[test]
fn child_exit_reports_code() {
    let h = TerminalHandle::spawn(sh("exit 3"), || {}).unwrap();
    let mut seen = Vec::new();
    assert!(wait_until(|| {
        seen.extend(h.poll_events());
        seen.contains(&TermEvent::ChildExit(Some(3)))
    }));
    assert_eq!(
        seen.iter()
            .filter(|e| matches!(e, TermEvent::ChildExit(_)))
            .count(),
        1
    );
    assert!(!seen.contains(&TermEvent::Wakeup));
}

#[test]
fn cwd_option_is_respected() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = sh("pwd; sleep 1");
    o.cwd = Some(dir.path().to_path_buf());
    let h = TerminalHandle::spawn(o, || {}).unwrap();
    let want = dir.path().canonicalize().unwrap();
    assert!(wait_until(|| {
        let r = rows(&h)[0].clone();
        !r.is_empty() && std::path::Path::new(&r).canonicalize().ok().as_ref() == Some(&want)
    }));
}

#[test]
fn env_advertises_truecolor() {
    let h = TerminalHandle::spawn(sh("printf $COLORTERM; sleep 1"), || {}).unwrap();
    assert!(wait_until(|| rows(&h)[0] == "truecolor"));
}

#[test]
fn resize_reaches_child() {
    let h = TerminalHandle::spawn(sh("sleep 0.3; stty size; sleep 1"), || {}).unwrap();
    h.resize(80, 24);
    assert!(
        wait_until(|| rows(&h).iter().any(|r| r == "24 80")),
        "{:?}",
        rows(&h)
    );
}

#[test]
fn resize_zero_does_not_panic() {
    let h = TerminalHandle::spawn(sh("sleep 1"), || {}).unwrap();
    h.resize(0, 0);
}

#[test]
fn wakeup_callback_fires() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let _h = TerminalHandle::spawn(sh("printf x; sleep 1"), move || {
        n2.fetch_add(1, Ordering::SeqCst);
    })
    .unwrap();
    assert!(wait_until(|| n.load(Ordering::SeqCst) > 0));
}

#[test]
fn drop_kills_child_without_hanging() {
    let h = TerminalHandle::spawn(sh("sleep 100"), || {}).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(h);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
}
