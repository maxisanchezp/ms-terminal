//! What `mst` does for SSH on Windows: report the session typed in a local
//! shell to the terminal, and answer `ssh` as its askpass program.

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal as _, Write as _};
use std::process::Command;

use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
};

/// Print the app's answer to `question` for `ssh` to read.
pub fn askpass(pipe: &OsStr, question: Option<OsString>) -> i32 {
    let question = question.unwrap_or_default();
    let answer = pipe
        .to_str()
        .and_then(|pipe| crate::cli::ask(pipe, &question.to_string_lossy()).ok())
        .flatten();
    match answer {
        Some(answer) if writeln!(io::stdout(), "{answer}").is_ok() => 0,
        _ => 1,
    }
}

/// `mst --ssh <token> <ssh arguments>`, which is what typing `ssh` in the
/// PowerShell of a tab runs. Commands that are not an interactive login run
/// as they are.
pub fn session(token: &str, args: &[OsString]) -> i32 {
    let Ok(program) = which::which("ssh") else {
        eprintln!("ssh: OpenSSH client not found");
        return 127;
    };
    // Ctrl+C is for ssh; this process has to outlive it to report the end.
    // SAFETY: the handler is a function with the expected signature.
    unsafe { SetConsoleCtrlHandler(Some(ignore_interrupt), 1) };
    let mut command = Command::new(&program);
    let words: Option<Vec<String>> = args
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect();
    let tracked = words.filter(|_| {
        ms_term_core::ssh_interactive_destination(args).is_some()
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
    });
    let status = match &tracked {
        Some(words) => {
            write_to_terminal(&ms_term_core::ssh_begin_marker(token, words));
            if ms_term_core::ssh_supports_shell_integration(&program, args) {
                command
                    .arg("-t")
                    .args(args)
                    .arg(ms_term_core::ssh_shell_command());
            } else {
                command.args(args);
            }
            let status = command.status();
            write_to_terminal(&ms_term_core::ssh_end_marker(token));
            status
        }
        None => command.args(args).status(),
    };
    match status {
        Ok(status) => status.code().unwrap_or(255),
        Err(error) => {
            eprintln!("ssh: {error}");
            255
        }
    }
}

unsafe extern "system" fn ignore_interrupt(event: u32) -> i32 {
    i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
}

/// Write an escape sequence so that the console passes it on.
fn write_to_terminal(sequence: &str) {
    // SAFETY: plain console calls on the standard output handle.
    unsafe {
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        let console = GetConsoleMode(output, &mut mode) != 0;
        if console {
            let escapes = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            SetConsoleMode(output, mode | escapes);
        }
        let mut stdout = io::stdout();
        let _ = stdout
            .write_all(sequence.as_bytes())
            .and_then(|()| stdout.flush());
        if console {
            SetConsoleMode(output, mode);
        }
    }
}
