//! The startup hooks of interactive shells, local and remote.

// A remote shell also reports its directory, which the SSH Explorer follows;
// many servers do not set that up themselves. Paths are percent-encoded byte
// by byte.
const BASH_REMOTE_CWD: &str = r#"
__ms_report_cwd() {
    local LC_ALL=C dir=$PWD out= c i n
    for ((i = 0; i < ${#dir}; i++)); do
        c=${dir:i:1}
        if [[ $c != [a-zA-Z0-9/._~-] ]]; then
            printf -v n '%d' "'$c"
            printf -v c '%%%02X' $((n & 255))
        fi
        out+=$c
    done
    printf '\033]7;file://%s%s\007' "$HOSTNAME" "$out"
}
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND+=(__ms_report_cwd)
else
    PROMPT_COMMAND+=$'\n'__ms_report_cwd
fi
"#;

const ZSH_REMOTE_CWD: &str = r#"
__ms_report_cwd() {
    emulate -L zsh
    setopt extendedglob no_multibyte
    local LC_ALL=C MATCH
    local dir=${PWD//(#m)[^a-zA-Z0-9\/._~-]/%${(l:2::0:)$(([##16]#MATCH))}}
    print -rn -- $'\e]7;file://'$HOST$dir$'\a'
}
autoload -Uz add-zsh-hook
add-zsh-hook precmd __ms_report_cwd
"#;

const FISH_REMOTE_CWD: &str = r#"
function __ms_report_cwd --on-event fish_prompt
    printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- $PWD)
end
"#;

pub(super) const BASH_RC: &str = r#"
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

pub(super) const ZSH_ENV: &str = r#"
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

pub(super) const ZSH_PROFILE: &str = r#"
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

pub(super) const ZSH_RC: &str = r#"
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

pub(super) const FISH_INIT: &str = r#"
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

/// OpenSSH executes this command with the remote user's login shell. Use sh
/// for the bootstrap, then start the user's interactive shell with the same
/// startup hooks as local terminals.
pub fn ssh_shell_command() -> String {
    let script = format!(
        r#"
shell=${{SHELL:-/bin/sh}}
case "${{shell##*/}}" in
    fish) exec "$shell" -l -i --init-command {fish} ;;
    bash|zsh) ;;
    *) exec "$shell" -l ;;
esac
dir=$(mktemp -d "${{TMPDIR:-/tmp}}/mst-shell.XXXXXXXX") || exec "$shell" -l
trap 'rm -rf -- "$dir"' EXIT
trap 'exit 129' HUP
trap 'exit 143' TERM
case "${{shell##*/}}" in
    bash)
        cat > "$dir/bashrc" <<'MS_BASH_RC'
{bash}
MS_BASH_RC
        MS_TERMINAL_BASH_LOGIN=1 "$shell" --rcfile "$dir/bashrc" -i
        ;;
    zsh)
        cat > "$dir/.zshenv" <<'MS_ZSH_ENV'
{zsh_env}
MS_ZSH_ENV
        cat > "$dir/.zprofile" <<'MS_ZSH_PROFILE'
{zsh_profile}
MS_ZSH_PROFILE
        cat > "$dir/.zshrc" <<'MS_ZSH_RC'
{zsh_rc}
MS_ZSH_RC
        if [ "${{ZDOTDIR+x}}" ]; then
            export MS_TERMINAL_ORIGINAL_ZDOTDIR="$ZDOTDIR"
        fi
        ZDOTDIR="$dir" "$shell" -l -i
        ;;
esac
"#,
        fish = shell_quote(&format!("{FISH_INIT}{FISH_REMOTE_CWD}")),
        bash = format_args!("{BASH_RC}{BASH_REMOTE_CWD}"),
        zsh_env = ZSH_ENV,
        zsh_profile = ZSH_PROFILE,
        zsh_rc = format_args!("{ZSH_RC}{ZSH_REMOTE_CWD}"),
    );
    format!("sh -c {}", shell_quote(&script))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
