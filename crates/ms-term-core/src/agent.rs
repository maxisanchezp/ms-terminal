//! Which AI coding agent a process is. Pure, so every platform tests it.

/// An AI coding agent running in a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    Codex,
    Gemini,
    OpenCode,
    Copilot,
    Cursor,
    Antigravity,
}

/// Programs that are an agent themselves.
const PROGRAMS: [(&str, Agent); 8] = [
    ("claude", Agent::ClaudeCode),
    ("codex", Agent::Codex),
    ("gemini", Agent::Gemini),
    ("opencode", Agent::OpenCode),
    ("copilot", Agent::Copilot),
    ("cursor-agent", Agent::Cursor),
    ("agy", Agent::Antigravity),
    ("antigravity", Agent::Antigravity),
];

/// npm packages of the agents that run on a JavaScript runtime.
const PACKAGES: [(&str, Agent); 5] = [
    ("@anthropic-ai/claude-code", Agent::ClaudeCode),
    ("@openai/codex", Agent::Codex),
    ("@google/gemini-cli", Agent::Gemini),
    ("opencode-ai", Agent::OpenCode),
    ("@github/copilot", Agent::Copilot),
];

const SHELLS: [&str; 4] = ["sh", "bash", "zsh", "dash"];

/// Splits on both separators, whatever the host.
fn components(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split(['/', '\\'])
}

/// The lowercase file name without its executable or script ending.
fn program_name(path: &str) -> String {
    let mut name = components(path)
        .next_back()
        .unwrap_or_default()
        .to_ascii_lowercase();
    for ending in [".exe", ".cmd", ".js", ".cjs", ".mjs"] {
        if let Some(stem) = name.strip_suffix(ending) {
            name.truncate(stem.len());
            break;
        }
    }
    name
}

fn named(name: &str) -> Option<Agent> {
    PROGRAMS
        .iter()
        .find_map(|&(program, agent)| (program == name).then_some(agent))
}

fn in_cursor_directory(path: &str) -> bool {
    components(path)
        .rev()
        .skip(1)
        .any(|part| part.eq_ignore_ascii_case("cursor-agent"))
}

fn package_agent(script: &str) -> Option<Agent> {
    let parts: Vec<_> = components(script).collect();
    let modules = parts
        .iter()
        .rposition(|part| part.eq_ignore_ascii_case("node_modules"))?;
    let package = &parts[modules + 1..];
    let length = if package.first()?.starts_with('@') {
        2
    } else {
        1
    };
    let package = package.get(..length)?.join("/");
    PACKAGES
        .iter()
        .find_map(|&(name, agent)| package.eq_ignore_ascii_case(name).then_some(agent))
}

/// The agent started by this command line, if it is one.
pub(crate) fn identify(args: &[String]) -> Option<Agent> {
    let (program, rest) = args.split_first()?;
    // A login shell's name starts with a dash.
    let program = program.strip_prefix('-').unwrap_or(program);
    let name = program_name(program);
    if let Some(agent) = named(&name) {
        return Some(agent);
    }
    if in_cursor_directory(program) {
        return Some(Agent::Cursor);
    }
    let shell = SHELLS.contains(&name.as_str());
    if !shell && !["node", "nodejs", "bun"].contains(&name.as_str()) {
        return None;
    }
    let position = rest.iter().position(|arg| !arg.starts_with('-'))?;
    // `-c` takes a command, not a script.
    let command = |arg: &String| !arg.starts_with("--") && arg.contains('c');
    if shell && rest[..position].iter().any(command) {
        return None;
    }
    let script = &rest[position];
    named(&program_name(script))
        .or_else(|| in_cursor_directory(script).then_some(Agent::Cursor))
        .or_else(|| package_agent(script))
}

/// The arguments in a macOS `KERN_PROCARGS2` buffer: the argument count, the
/// executable's path, NUL padding, then the arguments.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_procargs(buffer: &[u8]) -> Option<Vec<String>> {
    let (count, rest) = buffer.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let path_end = rest.iter().position(|&byte| byte == 0)?;
    let rest = &rest[path_end..];
    let start = rest.iter().position(|&byte| byte != 0)?;
    let mut rest = &rest[start..];
    // Not `with_capacity`: the count is not trusted.
    let mut args = Vec::new();
    for _ in 0..count {
        let end = rest.iter().position(|&byte| byte == 0)?;
        args.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end + 1..];
    }
    Some(args)
}

/// One entry of a Windows process snapshot.
#[cfg(any(windows, test))]
pub(crate) struct Process {
    pub pid: u32,
    pub parent: u32,
    /// The executable's file name.
    pub name: String,
}

/// The agent a process is. `args` is only read for runtimes, which are
/// identified from the script they run.
#[cfg(any(windows, test))]
pub(crate) fn process_agent(
    name: &str,
    args: impl FnOnce() -> Option<Vec<String>>,
) -> Option<Agent> {
    if ["node", "nodejs", "bun", "sh", "bash"].contains(&program_name(name).as_str()) {
        identify(&args()?)
    } else {
        identify(&[name.to_owned()])
    }
}

/// Processes looked at in one walk, at most.
pub(crate) const WALK_CAP: usize = 256;

/// The agent nearest to the shell among it and its descendants. `created`
/// orders processes: a child older than its parent only reuses its pid.
#[cfg(any(windows, test))]
pub(crate) fn nearest_agent(
    processes: &[Process],
    shell: u32,
    mut created: impl FnMut(u32) -> Option<u64>,
    mut agent: impl FnMut(&Process) -> Option<Agent>,
) -> Option<Agent> {
    let root = processes.iter().find(|process| process.pid == shell)?;
    let mut queue = vec![root];
    let mut seen = std::collections::HashSet::from([shell]);
    let mut next = 0;
    while let Some(&process) = queue.get(next) {
        next += 1;
        if let Some(found) = agent(process) {
            return Some(found);
        }
        let born = created(process.pid);
        for child in processes.iter().filter(|child| child.parent == process.pid) {
            if queue.len() >= WALK_CAP {
                break;
            }
            let older =
                matches!((born, created(child.pid)), (Some(parent), Some(child)) if child < parent);
            if !older && seen.insert(child.pid) {
                queue.push(child);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).into()).collect()
    }

    fn check(line: &[&str], expected: Option<Agent>) {
        assert_eq!(identify(&args(line)), expected, "{line:?}");
    }

    #[test]
    fn each_agent_by_its_program_name() {
        for (name, agent) in [
            ("claude", Agent::ClaudeCode),
            ("codex", Agent::Codex),
            ("gemini", Agent::Gemini),
            ("opencode", Agent::OpenCode),
            ("copilot", Agent::Copilot),
            ("cursor-agent", Agent::Cursor),
            ("agy", Agent::Antigravity),
            ("antigravity", Agent::Antigravity),
        ] {
            check(&[name], Some(agent));
        }
        check(&["/x/claude/latest/claude"], Some(Agent::ClaudeCode));
        check(
            &[r"C:\Users\a b\.local\bin\Claude.EXE"],
            Some(Agent::ClaudeCode),
        );
        check(&["-codex"], Some(Agent::Codex));
    }

    #[test]
    fn runtimes_are_identified_by_the_script_they_run() {
        check(
            &["node", "--no-warnings", "/usr/bin/gemini"],
            Some(Agent::Gemini),
        );
        check(
            &[
                "node",
                r"C:\n\node_modules\@google\gemini-cli\dist\index.js",
            ],
            Some(Agent::Gemini),
        );
        for (package, agent) in [
            ("@anthropic-ai/claude-code", Agent::ClaudeCode),
            ("@openai/codex", Agent::Codex),
            ("opencode-ai", Agent::OpenCode),
            ("@github/copilot", Agent::Copilot),
        ] {
            let script = format!("/n/node_modules/x/node_modules/{package}/dist/cli.mjs");
            check(&["/usr/bin/bun", &script], Some(agent));
        }
        check(&["bash", "/opt/bin/codex"], Some(Agent::Codex));
        check(
            &["/h/cursor-agent/versions/1/node", "/h/x/index.js"],
            Some(Agent::Cursor),
        );
        check(
            &["node", "/h/cursor-agent/versions/1/index.js"],
            Some(Agent::Cursor),
        );
    }

    #[test]
    fn other_programs_are_not_agents() {
        check(&[], None);
        for line in [
            &["-zsh"][..],
            &["vim", "claude"],
            &["grep", "codex"],
            &["node", "server.js"],
            &["bash", "-c", "claude"],
            &["sh", "-ec", "claude"],
            &["node", "/home/u/claude/server.js"],
            &["claude-wrapper"],
        ] {
            check(line, None);
        }
    }

    fn procargs(argc: i32, parts: &[u8]) -> Vec<u8> {
        let mut buffer = argc.to_ne_bytes().to_vec();
        buffer.extend_from_slice(parts);
        buffer
    }

    #[test]
    fn procargs_skips_the_executable_path_and_its_padding() {
        let buffer = procargs(2, b"/bin/sh\0\0\0\0sh\0/opt/claude\0HOME=/h\0");
        assert_eq!(parse_procargs(&buffer), Some(args(&["sh", "/opt/claude"])));
    }

    #[test]
    fn truncated_or_invalid_procargs_are_rejected() {
        for buffer in [
            Vec::new(),
            vec![1, 0],
            procargs(1, b""),
            procargs(1, b"/bin/sh"),
            procargs(1, b"/bin/sh\0\0"),
            procargs(2, b"/bin/sh\0sh\0"),
            procargs(1, b"/bin/sh\0sh"),
            procargs(-1, b"/bin/sh\0sh\0"),
            procargs(i32::MAX, b"/bin/sh\0sh\0"),
        ] {
            assert_eq!(parse_procargs(&buffer), None, "{buffer:?}");
        }
    }

    fn process(pid: u32, parent: u32, name: &str) -> Process {
        Process {
            pid,
            parent,
            name: name.into(),
        }
    }

    fn walk(processes: &[Process], shell: u32) -> Option<Agent> {
        nearest_agent(
            processes,
            shell,
            |_| None,
            |process| process_agent(&process.name, || None),
        )
    }

    #[test]
    fn the_nearest_descendant_agent_wins() {
        let processes = [
            process(1, 0, "powershell.exe"),
            process(2, 1, "cmd.exe"),
            process(3, 2, "codex.exe"),
            process(4, 1, "claude.exe"),
            process(5, 9, "gemini.exe"),
        ];
        assert_eq!(walk(&processes, 1), Some(Agent::ClaudeCode));
        assert_eq!(walk(&processes, 2), Some(Agent::Codex));
        assert_eq!(walk(&processes, 3), Some(Agent::Codex));
        assert_eq!(walk(&processes, 7), None);
    }

    #[test]
    fn a_child_older_than_its_parent_is_a_reused_pid() {
        let processes = [process(1, 0, "powershell.exe"), process(2, 1, "claude.exe")];
        let found = |child_time| {
            nearest_agent(
                &processes,
                1,
                |pid| Some(if pid == 1 { 10 } else { child_time }),
                |process| process_agent(&process.name, || None),
            )
        };
        assert_eq!(found(9), None);
        assert_eq!(found(11), Some(Agent::ClaudeCode));
    }

    #[test]
    fn cycles_end_and_the_walk_is_capped() {
        let cycle = [process(1, 2, "a.exe"), process(2, 1, "b.exe")];
        assert_eq!(walk(&cycle, 1), None);

        let mut chain: Vec<_> = (1..400).map(|pid| process(pid, pid - 1, "a.exe")).collect();
        chain.push(process(400, 399, "claude.exe"));
        assert_eq!(walk(&chain, 1), None);
    }

    #[test]
    fn only_runtimes_have_their_command_line_read() {
        let unread = || -> Option<Vec<String>> { panic!("command line read") };
        assert_eq!(process_agent("claude.exe", unread), Some(Agent::ClaudeCode));
        assert_eq!(process_agent("powershell.exe", unread), None);
        for name in ["node.exe", "Bun.EXE", "bash.exe", "sh.exe", "nodejs"] {
            let line = args(&[name, "/opt/bin/codex"]);
            assert_eq!(process_agent(name, || Some(line)), Some(Agent::Codex));
        }
        assert_eq!(process_agent("node.exe", || None), None);
    }
}
