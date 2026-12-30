#![cfg(unix)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ms_term_core::{Agent, GridSize, Palette, SpawnOptions, TermEvent, TerminalHandle};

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
fn remote_shell_command_captures_output() {
    use std::collections::HashMap;
    use std::process::Command;

    for shell in ["bash", "zsh", "fish"] {
        if Command::new(shell).arg("--version").output().is_err() {
            continue;
        }
        if shell == "bash"
            && !Command::new(shell)
                .args(["-c", "(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) ))"])
                .status()
                .is_ok_and(|status| status.success())
        {
            continue;
        }
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().to_str().unwrap().to_owned();
        let mut options = sh("");
        options.shell = Some((
            shell.into(),
            vec!["-c".into(), ms_term_core::ssh_shell_command()],
        ));
        options.cols = 80;
        let terminal = TerminalHandle::spawn_with_env(
            options,
            || {},
            HashMap::from([
                ("HOME".into(), home_path.clone()),
                ("ZDOTDIR".into(), home_path.clone()),
                ("TMPDIR".into(), home_path),
                ("SHELL".into(), shell.into()),
            ]),
        )
        .unwrap();
        assert!(wait_until(|| rows(&terminal)
            .iter()
            .any(|row| !row.is_empty())));
        terminal.write(b"printf 'remote-result\\n'\r".to_vec());
        assert!(
            wait_until(
                || terminal.with_core(|core| core.last_command_output() == Some("remote-result"))
            ),
            "{shell}: {:?}",
            rows(&terminal)
        );
        terminal.write(b"exit\r".to_vec());
        assert!(wait_until(|| terminal
            .poll_events()
            .iter()
            .any(|event| matches!(event, TermEvent::ChildExit(Some(0))))));
        assert!(!home.path().read_dir().unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("mst-shell.")
        }));
    }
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
    // macOS temp paths (`/var/folders/.../T/...`) are longer than 40 columns
    // and would wrap onto a second row.
    o.cols = 200;
    let h = TerminalHandle::spawn(o, || {}).unwrap();
    let want = dir.path().canonicalize().unwrap();
    assert!(wait_until(|| {
        let r = rows(&h)[0].clone();
        !r.is_empty() && std::path::Path::new(&r).canonicalize().ok().as_ref() == Some(&want)
    }));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn local_shell_directory_follows_cd_without_osc7() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let child = root.join("nested folder");
    std::fs::create_dir(&child).unwrap();
    let mut options = sh("while read -r dir; do cd \"$dir\" || exit 1; done");
    options.cwd = Some(root.clone());
    let terminal = TerminalHandle::spawn(options, || {}).unwrap();
    assert_eq!(terminal.shell_cwd().as_ref(), Some(&root));
    terminal.write(b"nested folder\r".to_vec());
    assert!(wait_until(|| terminal.shell_cwd().as_ref() == Some(&child)));
    terminal.write(b"..\r".to_vec());
    assert!(wait_until(|| terminal.shell_cwd().as_ref() == Some(&root)));
}

#[test]
fn env_advertises_truecolor() {
    let h = TerminalHandle::spawn(sh("printf $COLORTERM; sleep 1"), || {}).unwrap();
    assert!(wait_until(|| rows(&h)[0] == "truecolor"));
}

#[test]
fn resize_reaches_child() {
    let h = TerminalHandle::spawn(sh("sleep 0.3; stty size; sleep 1"), || {}).unwrap();
    h.resize(GridSize::new(80, 24, 1, 1));
    assert!(
        wait_until(|| rows(&h).iter().any(|r| r == "24 80")),
        "{:?}",
        rows(&h)
    );
}

#[test]
fn resize_with_cell_size_reaches_child() {
    let h = TerminalHandle::spawn(sh("sleep 0.3; stty size; sleep 1"), || {}).unwrap();
    h.resize(GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    });
    assert!(
        wait_until(|| rows(&h).iter().any(|r| r == "24 80")),
        "{:?}",
        rows(&h)
    );
}

#[test]
fn flush_sync_if_due_flushes_only_when_due() {
    let h = TerminalHandle::spawn(sh("printf '\\033[?2026hstuck'; sleep 2"), || {}).unwrap();
    assert!(wait_until(|| h.with_core(|c| c.sync_deadline().is_some())));
    assert_eq!(rows(&h)[0], "");
    assert!(!h.flush_sync_if_due(Instant::now() - Duration::from_secs(1)));
    assert_eq!(rows(&h)[0], "");
    assert!(h.flush_sync_if_due(Instant::now() + Duration::from_secs(1)));
    assert_eq!(rows(&h)[0], "stuck");
    assert!(!h.flush_sync_if_due(Instant::now() + Duration::from_secs(1)));
}

#[test]
fn resize_zero_does_not_panic() {
    let h = TerminalHandle::spawn(sh("sleep 1"), || {}).unwrap();
    h.resize(GridSize::new(0, 0, 0, 0));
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
fn child_exit_reported_while_background_job_holds_pty() {
    let h = TerminalHandle::spawn(sh("trap '' HUP; sleep 5 & exit 3"), || {}).unwrap();
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(2) && !seen.contains(&TermEvent::ChildExit(Some(3)))
    {
        seen.extend(h.poll_events());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(seen.contains(&TermEvent::ChildExit(Some(3))), "{seen:?}");
    let t = Instant::now();
    drop(h);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "drop blocked on background job"
    );
}

#[test]
fn drop_kills_child_without_hanging() {
    let h = TerminalHandle::spawn(sh("echo $$; sleep 100"), || {}).unwrap();
    assert!(wait_until(|| rows(&h)[0].trim().parse::<i32>().is_ok()));
    let pid: i32 = rows(&h)[0].trim().parse().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(h);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
    assert!(
        wait_until_within(Duration::from_secs(1), || {
            // SAFETY: signal 0 only probes for existence.
            let r = unsafe { libc::kill(pid, 0) };
            r != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        }),
        "child {pid} still alive after drop"
    );
}

fn wait_until_within(d: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn pid_is_gone(pid: i32) -> bool {
    // SAFETY: signal 0 only probes for existence.
    let r = unsafe { libc::kill(pid, 0) };
    r != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[test]
fn drop_returns_quickly_even_if_shell_ignores_hup() {
    let h = TerminalHandle::spawn(sh("trap '' HUP; echo $$; sleep 30"), || {}).unwrap();
    assert!(wait_until(|| rows(&h)[0].trim().parse::<i32>().is_ok()));
    let pid: i32 = rows(&h)[0].trim().parse().unwrap();
    let started = Instant::now();
    drop(h);
    let took = started.elapsed();
    assert!(
        took < Duration::from_millis(100),
        "drop blocked for {took:?}"
    );
    // The detached reaper still escalates (SIGHUP, 500 ms, SIGKILL) and reaps:
    // no process and no zombie is left, so `kill(pid, 0)` reports ESRCH.
    assert!(
        wait_until_within(Duration::from_secs(2), || pid_is_gone(pid)),
        "child {pid} still present 2 s after drop"
    );
}

#[test]
fn spawning_a_missing_shell_is_an_error_not_a_panic() {
    let opts = SpawnOptions {
        cwd: None,
        shell: Some(("/nonexistent/ms-terminal-shell".into(), Vec::new())),
        cols: 40,
        rows: 10,
        scrollback: 100,
    };
    assert!(TerminalHandle::spawn(opts, || {}).is_err());
}

/// A shell script that runs until its input ends, first saying it started.
/// A script works everywhere; a copied system binary does not.
fn script(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt as _;

    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_str().unwrap().to_owned()
}

const WAIT_FOR_INPUT: &str = ": > \"$0.started\"\nwhile read -r line; do :; done";

fn interactive_shell() -> TerminalHandle {
    let mut options = sh("");
    options.shell = Some(("/bin/sh".into(), vec!["-i".into()]));
    options.cols = 200;
    TerminalHandle::spawn(options, || {}).unwrap()
}

fn assert_agent(h: &TerminalHandle, expected: Option<Agent>) {
    assert!(
        wait_until(|| h.foreground_agent() == expected),
        "expected {expected:?}, got {:?}: {:?}",
        h.foreground_agent(),
        rows(h)
    );
}

fn started(script: &str) -> bool {
    wait_until(|| std::path::Path::new(&format!("{script}.started")).exists())
}

#[test]
fn an_agent_in_the_foreground_is_reported_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let claude = script(dir.path(), "claude", WAIT_FOR_INPUT);
    let h = interactive_shell();
    assert_eq!(h.foreground_agent(), None);
    h.write(format!("{claude}\r").into_bytes());
    assert_agent(&h, Some(Agent::ClaudeCode));
    assert!(started(&claude));
    h.write(b"\x03".to_vec());
    assert_agent(&h, None);
}

#[test]
fn an_agent_started_by_a_wrapper_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let codex = script(dir.path(), "codex", WAIT_FOR_INPUT);
    // Not the last command, so the shell cannot replace itself with it.
    let wrapper = script(dir.path(), "wrapper", &format!("{codex}\ntrue"));
    let h = interactive_shell();
    h.write(format!("{wrapper}\r").into_bytes());
    assert_agent(&h, Some(Agent::Codex));
}

#[test]
fn a_background_agent_is_not_reported() {
    let dir = tempfile::tempdir().unwrap();
    let claude = script(dir.path(), "claude", WAIT_FOR_INPUT);
    let h = interactive_shell();
    h.write(format!("{claude} &\r").into_bytes());
    assert!(started(&claude), "{:?}", rows(&h));
    h.write(b"echo back\r".to_vec());
    assert!(wait_until(|| rows(&h).iter().any(|row| row == "back")));
    assert_eq!(h.foreground_agent(), None);
}
