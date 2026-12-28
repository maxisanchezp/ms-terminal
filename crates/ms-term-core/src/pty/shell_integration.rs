//! Startup files for the default interactive shell. User files stay in place.

use std::fs;
use std::io;
use std::path::Path;

use alacritty_terminal::tty::{Options, Shell};
use tempfile::TempDir;

use super::remote_shell::{BASH_RC, FISH_INIT, ZSH_ENV, ZSH_PROFILE, ZSH_RC};

pub(super) fn configure(options: &mut Options) -> io::Result<Option<TempDir>> {
    // Explicit shell programs may run scripts rather than an interactive prompt.
    if options.shell.is_some() {
        return Ok(None);
    }
    let Ok(program) = std::env::var("SHELL") else {
        return Ok(None);
    };
    let name = Path::new(&program)
        .file_name()
        .and_then(|part| part.to_str());
    let integration = match name {
        // macOS ships Bash 3.2, which has no PS0 hook.
        Some("bash")
            if cfg!(target_os = "macos")
                && program == "/bin/bash"
                && !options.env.contains_key("MS_TERMINAL_SSH_BRIDGE_DIR") =>
        {
            None
        }
        Some("bash") => {
            let dir = tempfile::tempdir()?;
            let rc = dir.path().join("bashrc");
            fs::write(&rc, BASH_RC)?;
            let Some(rc) = rc.to_str() else {
                return Ok(None);
            };
            options.shell = Some(Shell::new(
                program,
                vec!["--rcfile".into(), rc.into(), "-i".into()],
            ));
            if cfg!(target_os = "macos") {
                options
                    .env
                    .insert("MS_TERMINAL_BASH_LOGIN".into(), "1".into());
            }
            Some(dir)
        }
        Some("zsh") => {
            let dir = tempfile::tempdir()?;
            let Some(path) = dir.path().to_str() else {
                return Ok(None);
            };
            fs::write(dir.path().join(".zshenv"), ZSH_ENV)?;
            fs::write(dir.path().join(".zprofile"), ZSH_PROFILE)?;
            fs::write(dir.path().join(".zshrc"), ZSH_RC)?;
            if let Ok(original) = std::env::var("ZDOTDIR") {
                options
                    .env
                    .insert("MS_TERMINAL_ORIGINAL_ZDOTDIR".into(), original);
            }
            options.env.insert("ZDOTDIR".into(), path.into());
            let mut args = vec!["-i".into()];
            if cfg!(target_os = "macos") {
                args.push("-l".into());
            }
            options.shell = Some(Shell::new(program, args));
            Some(dir)
        }
        Some("fish") => {
            let mut args = vec!["-i".into(), "--init-command".into(), FISH_INIT.into()];
            if cfg!(target_os = "macos") {
                args.push("-l".into());
            }
            options.shell = Some(Shell::new(program, args));
            None
        }
        _ => None,
    };
    Ok(integration)
}
