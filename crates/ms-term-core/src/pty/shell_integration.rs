//! Startup files for the default interactive shell. User files stay in place.

use std::fs;
use std::io;
use std::path::Path;

use alacritty_terminal::tty::{Options, Shell};
use tempfile::TempDir;

const BASH_RC: &str = r#"
if [[ -n ${MS_TERMINAL_BASH_LOGIN-} ]]; then
    unset MS_TERMINAL_BASH_LOGIN
    [[ -r /etc/profile ]] && source /etc/profile
    for __ms_profile in ~/.bash_profile ~/.bash_login ~/.profile; do
        if [[ -r $__ms_profile ]]; then
            source "$__ms_profile"
            break
        fi
    done
    unset __ms_profile
elif [[ -r ~/.bashrc ]]; then
    source ~/.bashrc
fi
if [[ -n ${MS_TERMINAL_SSH_BRIDGE_DIR-} && ${PATH%%:*} != "$MS_TERMINAL_SSH_BRIDGE_DIR" ]]; then
    export PATH="$MS_TERMINAL_SSH_BRIDGE_DIR:$PATH"
fi
# PS0 is expanded after readline accepts a complete command (Bash 4.4+).
PS0=${PS0-}$'\e]133;C\a'
__ms_command_end() {
    printf '\033]133;D\007'
    return "$1"
}
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND=('__ms_command_end "$?"' "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND='__ms_command_end "$?"'${PROMPT_COMMAND:+$'\n'$PROMPT_COMMAND}
fi
"#;

const ZSH_ENV: &str = r#"
typeset -g __ms_integration_dir=$ZDOTDIR
if [[ -n ${MS_TERMINAL_ORIGINAL_ZDOTDIR+x} ]]; then
    ZDOTDIR=$MS_TERMINAL_ORIGINAL_ZDOTDIR
else
    unset ZDOTDIR
fi
unset MS_TERMINAL_ORIGINAL_ZDOTDIR
[[ -r ${ZDOTDIR-$HOME}/.zshenv ]] && source "${ZDOTDIR-$HOME}/.zshenv"
typeset -g __ms_user_zdotdir=${ZDOTDIR-}
typeset -g __ms_user_zdotdir_set=${ZDOTDIR+x}
ZDOTDIR=$__ms_integration_dir
"#;

const ZSH_PROFILE: &str = r#"
if [[ -n $__ms_user_zdotdir_set ]]; then
    ZDOTDIR=$__ms_user_zdotdir
else
    unset ZDOTDIR
fi
[[ -r ${ZDOTDIR-$HOME}/.zprofile ]] && source "${ZDOTDIR-$HOME}/.zprofile"
__ms_user_zdotdir=${ZDOTDIR-}
__ms_user_zdotdir_set=${ZDOTDIR+x}
ZDOTDIR=$__ms_integration_dir
"#;

const ZSH_RC: &str = r#"
if [[ -n $__ms_user_zdotdir_set ]]; then
    ZDOTDIR=$__ms_user_zdotdir
else
    unset ZDOTDIR
fi
unset __ms_integration_dir __ms_user_zdotdir __ms_user_zdotdir_set
[[ -r ${ZDOTDIR-$HOME}/.zshrc ]] && source "${ZDOTDIR-$HOME}/.zshrc"
if [[ -n ${MS_TERMINAL_SSH_BRIDGE_DIR-} && ${PATH%%:*} != "$MS_TERMINAL_SSH_BRIDGE_DIR" ]]; then
    export PATH="$MS_TERMINAL_SSH_BRIDGE_DIR:$PATH"
fi
autoload -Uz add-zsh-hook
__ms_command_start() { printf '\033]133;C\007'; }
__ms_command_end() { printf '\033]133;D\007'; }
add-zsh-hook preexec __ms_command_start
add-zsh-hook precmd __ms_command_end
"#;

const FISH_INIT: &str = r#"
if set -q MS_TERMINAL_SSH_BRIDGE_DIR; and test "$PATH[1]" != "$MS_TERMINAL_SSH_BRIDGE_DIR"
    set -gx PATH "$MS_TERMINAL_SSH_BRIDGE_DIR" $PATH
end
function __ms_command_start --on-event fish_preexec
    printf '\033]133;C\007'
end
function __ms_command_end --on-event fish_postexec
    printf '\033]133;D\007'
end
"#;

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
