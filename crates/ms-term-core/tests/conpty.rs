#![cfg(windows)]

use std::thread;
use std::time::{Duration, Instant};

use ms_term_core::{Agent, Palette, SpawnOptions, TermEvent, TerminalHandle};

fn cmd(args: &[&str]) -> TerminalHandle {
    TerminalHandle::spawn(
        SpawnOptions {
            cwd: None,
            shell: Some((
                "cmd.exe".into(),
                args.iter().map(|arg| (*arg).into()).collect(),
            )),
            cols: 80,
            rows: 24,
            scrollback: 100,
        },
        || {},
    )
    .unwrap()
}

fn wait_until(mut predicate: impl FnMut() -> bool, context: impl FnOnce() -> String) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("ConPTY did not produce the expected result\n{}", context());
}

fn screen(terminal: &TerminalHandle) -> String {
    terminal.with_core(|core| {
        let snapshot = core.snapshot(&Palette::default_dark());
        (0..24)
            .map(|row| format!("{row:2}|{}|", snapshot.row_text(row)))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
fn reports_the_shell_exit_status() {
    let terminal = cmd(&["/d", "/c", "exit", "7"]);
    wait_until(
        || {
            terminal
                .poll_events()
                .contains(&TermEvent::ChildExit(Some(7)))
        },
        || format!("screen:\n{}", screen(&terminal)),
    );
}

#[test]
fn interactive_shell_receives_input_and_renders_its_output() {
    let terminal = cmd(&["/d", "/q"]);
    terminal.write(b"echo mst-conpty-check\r".to_vec());
    wait_until(
        || {
            terminal.with_core(|core| {
                let snapshot = core.snapshot(&Palette::default_dark());
                (0..24).any(|row| snapshot.row_text(row) == "mst-conpty-check")
            })
        },
        || {
            format!(
                "screen:\n{}\nevents: {:?}",
                screen(&terminal),
                terminal.poll_events()
            )
        },
    );
}

#[test]
fn powershell_reports_commands_and_program_signals() {
    let terminal = TerminalHandle::spawn(
        SpawnOptions {
            cwd: None,
            shell: None,
            cols: 120,
            rows: 24,
            scrollback: 100,
        },
        || {},
    )
    .unwrap();
    let mut events = Vec::new();
    let mut wait_for = |wanted: &TermEvent| {
        wait_until(
            || {
                events.extend(terminal.poll_events());
                events.contains(wanted)
            },
            || format!("waiting for {wanted:?}\nscreen:\n{}", screen(&terminal)),
        );
    };
    // The working directory report means the first prompt is up.
    let first_prompt = std::env::current_dir().unwrap();
    wait_for(&TermEvent::Cwd(first_prompt));
    terminal.write(
        b"[Console]::Write([string][char]27+']9;mst-note'+[char]7+[char]27+']7501;state=blocked:app=mst-test'+[char]27+[char]92); Start-Sleep -Milliseconds 300\r"
            .to_vec(),
    );
    wait_for(&TermEvent::CommandStarted);
    wait_for(&TermEvent::Notification {
        title: None,
        body: "mst-note".into(),
    });
    wait_for(&TermEvent::Status(Some(ms_term_core::ProgramStatus {
        state: ms_term_core::ProgramState::Blocked,
        app: Some("mst-test".into()),
        message: None,
    })));
    wait_for(&TermEvent::CommandFinished);
    // The next prompt drops what the finished program left unfinished.
    wait_for(&TermEvent::Status(None));
}

#[test]
fn an_agent_started_from_the_shell_is_reported_until_it_ends() {
    // A real program under an agent's name; it pings for a minute.
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("claude.exe");
    let ping = std::path::Path::new(&std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("ping.exe");
    std::fs::copy(ping, &claude).unwrap();

    let terminal = cmd(&["/d", "/q"]);
    assert_eq!(terminal.foreground_agent(), None);
    terminal.write(format!("\"{}\" -n 60 127.0.0.1\r", claude.display()).into_bytes());
    wait_until(
        || terminal.foreground_agent() == Some(Agent::ClaudeCode),
        || format!("screen:\n{}", screen(&terminal)),
    );
    terminal.write(b"\x03".to_vec());
    wait_until(
        || terminal.foreground_agent().is_none(),
        || format!("screen:\n{}", screen(&terminal)),
    );
}
