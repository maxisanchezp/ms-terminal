//! `mst <file>`: open a file in the running MS Terminal.
//!
//! On Windows `ms-terminal.exe` is a GUI-subsystem app with no console, so
//! this console binary is the command line. It forwards the file over the
//! named pipe, and starts `ms-terminal.exe` (next to this executable) when no
//! instance is running. On Unix the packaged `mst` is a shell script running
//! `ms-terminal --open`; this binary does exactly the same.

#![allow(dead_code)] // The shared `cli` module also holds the server side.

#[cfg(windows)]
#[path = "../cli.rs"]
mod cli;
#[cfg(windows)]
#[path = "../ssh/helper.rs"]
mod ssh;

#[cfg(windows)]
fn main() {
    let mut args = std::env::args_os().skip(1);
    // Set only for the `ssh` whose questions the app answers.
    if let Some(pipe) = std::env::var_os("MS_TERMINAL_ASKPASS") {
        std::process::exit(ssh::askpass(&pipe, args.next()));
    }
    let args: Vec<_> = args.collect();
    if let [flag, token, rest @ ..] = args.as_slice()
        && flag == "--ssh"
    {
        std::process::exit(ssh::session(token.to_str().unwrap_or_default(), rest));
    }
    if let Err(message) = open(args) {
        eprintln!("mst: {message}");
        std::process::exit(2);
    }
}

#[cfg(windows)]
fn open(args: Vec<std::ffi::OsString>) -> Result<(), String> {
    use cli::ForwardError;
    let mut args = args.into_iter();
    let (Some(file), None) = (args.next(), args.next()) else {
        return Err("Usage: mst <file>".into());
    };
    let path = cli::resolve_file(file)?;
    match cli::forward(&path) {
        Err(ForwardError::NoServer(_)) => {}
        other => return other.map_err(ForwardError::into_message),
    }
    let mut app = start_app(&path)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match cli::forward(&path) {
            Err(ForwardError::NoServer(message)) => {
                if app.try_wait().map_err(|e| e.to_string())?.is_some() {
                    return Err("MS Terminal exited before it could open the file".into());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("MS Terminal did not start in time. {message}"));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other.map_err(ForwardError::into_message),
        }
    }
}

/// Start `ms-terminal.exe`, detached so closing this console leaves it open.
#[cfg(windows)]
fn start_app(file: &std::path::Path) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let exe = std::env::current_exe()
        .map_err(|error| error.to_string())?
        .with_file_name("ms-terminal.exe");
    let mut command = std::process::Command::new(&exe);
    if let Some(directory) = file.parent() {
        command.current_dir(directory);
    }
    command
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|error| format!("Could not start {}: {error}", exe.display()))
}

#[cfg(unix)]
fn main() {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map(|exe| exe.with_file_name("ms-terminal"));
    let error = std::process::Command::new(exe.unwrap_or_else(|_| "ms-terminal".into()))
        .arg("--open")
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("mst: could not run ms-terminal: {error}");
    std::process::exit(2);
}
