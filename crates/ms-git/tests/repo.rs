use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ms_git::{Change, DiffSide, Git, GitError, HunkAction, MAX_PATCH_BYTES, Repo};
use tempfile::TempDir;

const ENV: [(&str, &str); 7] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "T"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "T"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

fn git() -> Git {
    ENV.iter()
        .fold(Git::system(), |g, (k, v)| g.with_env(*k, *v))
}

fn sh(dir: &Path, args: &[&str]) {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args.iter().map(OsStr::new));
    for (k, v) in ENV {
        c.env(k, v);
    }
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> (TempDir, Repo) {
    let dir = TempDir::new().unwrap();
    sh(dir.path(), &["init", "-q", "-b", "main"]);
    let repo = Repo::discover(git(), dir.path()).unwrap().expect("repo");
    (dir, repo)
}

#[test]
fn discover_returns_none_outside_repo() {
    let dir = TempDir::new().unwrap();
    // Keep git from walking up into an enclosing repository.
    let g = git().with_env("GIT_CEILING_DIRECTORIES", dir.path().parent().unwrap());
    assert!(Repo::discover(g, dir.path()).unwrap().is_none());
}

#[test]
fn discover_from_subdirectory_finds_top() {
    let (dir, _) = repo();
    let sub = dir.path().join("a/b");
    fs::create_dir_all(&sub).unwrap();
    let found = Repo::discover(git(), &sub).unwrap().unwrap();
    assert_eq!(
        found.top().canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
}

#[test]
fn repo_is_send_and_sync() {
    fn check<T: Send + Sync>() {}
    check::<Repo>();
}

#[test]
fn editor_base_reads_head_and_handles_missing_or_ignored_paths() {
    let (dir, repo) = repo();
    let tracked = repo.top().join(format!("{MAGIC_PREFIX}tracked.txt"));
    let added = repo.top().join(format!("{MAGIC_PREFIX}new.txt"));
    let ignored = repo.top().join("ignored.txt");
    fs::write(repo.top().join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(&tracked, "committed\r\n").unwrap();
    assert_eq!(repo.editor_base(&added), Some(Vec::new()));
    assert_eq!(repo.editor_base(&ignored), None);
    sh(dir.path(), &["add", "."]);
    sh(dir.path(), &["commit", "-q", "-m", "initial"]);
    fs::write(&tracked, "staged\n").unwrap();
    sh(dir.path(), &["add", "."]);
    fs::write(&tracked, "on disk\n").unwrap();
    assert_eq!(
        repo.editor_base(&tracked).as_deref(),
        Some(&b"committed\r\n"[..])
    );
    assert_eq!(repo.editor_base(&added), Some(Vec::new()));
    assert_eq!(repo.editor_base(&ignored), None);
}

#[test]
fn missing_program_is_not_installed() {
    let dir = TempDir::new().unwrap();
    let g = Git::system().with_program("/nonexistent/git-xyz");
    assert!(matches!(
        Repo::discover(g, dir.path()),
        Err(ms_git::GitError::NotInstalled)
    ));
}

#[test]
fn status_on_unborn_repo_lists_untracked() {
    let (dir, repo) = repo();
    fs::write(dir.path().join("f.txt"), "x").unwrap();
    let s = repo.status().unwrap();
    assert!(s.branch.unborn);
    assert_eq!(s.branch.head.as_deref(), Some("main"));
    assert_eq!(s.entries.len(), 1);
    assert!(s.entries[0].untracked);
    assert_eq!(s.entries[0].path, Path::new("f.txt"));
}

#[test]
fn status_reports_staged_and_unstaged_on_same_file() {
    let (dir, repo) = repo();
    let f = dir.path().join("a.txt");
    fs::write(&f, "one\n").unwrap();
    sh(dir.path(), &["add", "a.txt"]);
    sh(dir.path(), &["commit", "-q", "-m", "init"]);
    fs::write(&f, "two\n").unwrap();
    sh(dir.path(), &["add", "a.txt"]);
    fs::write(&f, "three\n").unwrap();
    let s = repo.status().unwrap();
    assert!(!s.branch.unborn);
    assert_eq!(s.entries.len(), 1);
    assert_eq!(s.entries[0].staged, Some(Change::Modified));
    assert_eq!(s.entries[0].unstaged, Some(Change::Modified));
}

#[test]
fn diff_untracked_shows_added_lines() {
    let (dir, repo) = repo();
    fs::write(dir.path().join("n.txt"), "hello\n").unwrap();
    let p = repo.diff(Path::new("n.txt"), DiffSide::Untracked).unwrap();
    assert!(p.text.contains("+hello"), "{}", p.text);
    assert!(!p.truncated);
}

#[test]
fn diff_staged_differs_from_unstaged() {
    let (dir, repo) = repo();
    let f = dir.path().join("a.txt");
    fs::write(&f, "one\n").unwrap();
    sh(dir.path(), &["add", "a.txt"]);
    sh(dir.path(), &["commit", "-q", "-m", "init"]);
    fs::write(&f, "two\n").unwrap();
    sh(dir.path(), &["add", "a.txt"]);
    fs::write(&f, "three\n").unwrap();
    let staged = repo.diff(Path::new("a.txt"), DiffSide::Staged).unwrap();
    let unstaged = repo.diff(Path::new("a.txt"), DiffSide::Unstaged).unwrap();
    assert!(staged.text.contains("+two") && !staged.text.contains("+three"));
    assert!(unstaged.text.contains("+three") && unstaged.text.contains("-two"));
}

#[test]
fn diff_caps_large_patch() {
    let (dir, repo) = repo();
    let line = "0123456789abcdef0123456789abcdef0123456789abcdef\n";
    let content = line.repeat(3 * 1024 * 1024 / line.len() + 1);
    fs::write(dir.path().join("big.txt"), content).unwrap();
    let p = repo
        .diff(Path::new("big.txt"), DiffSide::Untracked)
        .unwrap();
    assert!(p.truncated);
    assert!(p.text.len() <= MAX_PATCH_BYTES);
    assert!(p.text.ends_with('\n'));
}

fn commit_file(dir: &Path, name: &str, content: &str) {
    fs::write(dir.join(name), content).unwrap();
    sh(dir, &["add", name]);
    sh(dir, &["commit", "-q", "-m", "init"]);
}

fn log_count(dir: &Path) -> usize {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-list", "--count", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn stage_then_unstage_round_trips() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "one\n");
    fs::write(dir.path().join("a.txt"), "two\n").unwrap();
    fs::write(dir.path().join("-weird name"), "x").unwrap();
    let paths = [PathBuf::from("a.txt"), PathBuf::from("-weird name")];
    repo.stage(&paths, None).unwrap();
    let s = repo.status().unwrap();
    assert!(s.entries.iter().all(|e| e.staged.is_some()), "{s:?}");
    assert_eq!(s.entries.len(), 2);
    repo.unstage(&paths, false, None).unwrap();
    let s = repo.status().unwrap();
    assert!(s.entries.iter().all(|e| e.staged.is_none()), "{s:?}");
}

#[test]
fn unstage_works_on_unborn_head() {
    let (dir, repo) = repo();
    fs::write(dir.path().join("f.txt"), "x").unwrap();
    let paths = [PathBuf::from("f.txt")];
    repo.stage(&paths, None).unwrap();
    let s = repo.status().unwrap();
    assert!(s.branch.unborn);
    assert_eq!(s.entries[0].staged, Some(Change::Added));
    repo.unstage(&paths, true, None).unwrap();
    let s = repo.status().unwrap();
    assert!(s.entries[0].untracked, "{s:?}");
}

#[test]
fn stage_records_deletion() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "one\n");
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    repo.stage(&[PathBuf::from("a.txt")], None).unwrap();
    let s = repo.status().unwrap();
    assert_eq!(s.entries[0].staged, Some(Change::Deleted));
}

#[test]
fn discard_restores_tracked_and_refuses_untracked() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "one\n");
    fs::write(dir.path().join("a.txt"), "two\n").unwrap();
    fs::write(dir.path().join("u.txt"), "u").unwrap();
    let s = repo.status().unwrap();
    let tracked = s.entries.iter().find(|e| !e.untracked).unwrap();
    let untracked = s.entries.iter().find(|e| e.untracked).unwrap();
    repo.discard(tracked, None).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "one\n"
    );
    match repo.discard(untracked, None) {
        Err(GitError::Failed { stderr, .. }) => assert!(stderr.contains("trashed")),
        other => panic!("{other:?}"),
    }
    assert!(dir.path().join("u.txt").exists());
}

#[test]
fn commit_multiline_message_and_amend() {
    let (dir, repo) = repo();
    assert_eq!(repo.last_commit_message().unwrap(), None);
    fs::write(dir.path().join("a.txt"), "x").unwrap();
    repo.stage(&[PathBuf::from("a.txt")], None).unwrap();
    repo.commit("t\n\nbody", false, None).unwrap();
    assert_eq!(
        repo.last_commit_message().unwrap().as_deref(),
        Some("t\n\nbody\n")
    );
    repo.commit("t2", true, None).unwrap();
    assert_eq!(log_count(dir.path()), 1);
    assert_eq!(repo.last_commit_message().unwrap().as_deref(), Some("t2\n"));
}

#[test]
fn commit_failure_surfaces_stderr() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "x");
    match repo.commit("nothing", false, None) {
        Err(GitError::Failed { stderr, .. }) => {
            assert!(stderr.contains("nothing"), "{stderr}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn push_to_local_bare_remote_sets_upstream() {
    let (dir, repo) = repo();
    let remote = TempDir::new().unwrap();
    sh(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    commit_file(dir.path(), "a.txt", "x");
    sh(
        dir.path(),
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    let cancel = AtomicBool::new(false);
    repo.push(&cancel).unwrap();
    let s = repo.status().unwrap();
    assert_eq!(s.branch.upstream.as_deref(), Some("origin/main"));
    repo.fetch(&cancel).unwrap();
    repo.pull(&cancel).unwrap();
}

#[test]
fn push_without_origin_fails_without_retry() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "x");
    let cancel = AtomicBool::new(false);
    assert!(matches!(repo.push(&cancel), Err(GitError::Failed { .. })));
}

#[test]
fn https_credential_prompt_does_not_hang() {
    let (dir, repo) = repo();
    commit_file(dir.path(), "a.txt", "x");
    sh(
        dir.path(),
        &["remote", "add", "origin", "https://127.0.0.1:9/x.git"],
    );
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let res = repo.fetch(&cancel);
    assert!(
        matches!(
            res,
            Err(GitError::NeedsTerminal { .. } | GitError::Failed { .. })
        ),
        "{res:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A file name that git would read as a glob matching `a.txt` if it were
/// not passed literally. `*` is not a valid file name on Windows.
#[cfg(unix)]
const GLOB_NAME: &str = "*";
#[cfg(windows)]
const GLOB_NAME: &str = "[a].txt";

/// A prefix that git would read as pathspec magic; Windows file names cannot
/// contain `:`, so there it is empty.
#[cfg(unix)]
const MAGIC_PREFIX: &str = ":(literal) ";
#[cfg(windows)]
const MAGIC_PREFIX: &str = "";

fn two_modified_files(dir: &Path) {
    fs::write(dir.join(GLOB_NAME), "s1\n").unwrap();
    fs::write(dir.join("a.txt"), "a1\n").unwrap();
    sh(dir, &["add", "--", GLOB_NAME, "a.txt"]);
    sh(dir, &["commit", "-q", "-m", "init"]);
    fs::write(dir.join(GLOB_NAME), "s2\n").unwrap();
    fs::write(dir.join("a.txt"), "a2\n").unwrap();
}

#[test]
fn stage_treats_glob_names_literally() {
    let (dir, repo) = repo();
    two_modified_files(dir.path());
    repo.stage(&[PathBuf::from(GLOB_NAME)], None).unwrap();
    let s = repo.status().unwrap();
    let star = s
        .entries
        .iter()
        .find(|e| e.path == Path::new(GLOB_NAME))
        .unwrap();
    let a = s
        .entries
        .iter()
        .find(|e| e.path == Path::new("a.txt"))
        .unwrap();
    assert_eq!(star.staged, Some(Change::Modified));
    assert_eq!(a.staged, None);
}

#[test]
fn discard_treats_glob_names_literally() {
    let (dir, repo) = repo();
    two_modified_files(dir.path());
    let s = repo.status().unwrap();
    let star = s
        .entries
        .iter()
        .find(|e| e.path == Path::new(GLOB_NAME))
        .unwrap();
    repo.discard(star, None).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join(GLOB_NAME)).unwrap(),
        "s1\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "a2\n"
    );
}

#[test]
fn diff_treats_glob_names_literally() {
    let (dir, repo) = repo();
    two_modified_files(dir.path());
    let p = repo.diff(Path::new(GLOB_NAME), DiffSide::Unstaged).unwrap();
    assert!(
        p.text.contains("+s2") && !p.text.contains("a2"),
        "{}",
        p.text
    );
}

#[test]
fn empty_path_lists_do_nothing() {
    let (dir, repo) = repo();
    two_modified_files(dir.path());
    repo.stage(&[], None).unwrap();
    repo.unstage(&[], false, None).unwrap();
    let s = repo.status().unwrap();
    assert!(s.entries.iter().all(|e| e.staged.is_none()), "{s:?}");
}

#[test]
fn discover_inside_git_dir_is_none() {
    let (dir, _) = repo();
    let found = Repo::discover(git(), &dir.path().join(".git")).unwrap();
    assert!(found.is_none());
}

#[test]
fn hunk_actions_keep_other_changes_and_refuse_an_outdated_diff() {
    let (dir, repo) = repo();
    let path = Path::new("changes.txt");
    let file = dir.path().join(path);
    let base: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    fs::write(&file, &base).unwrap();
    sh(dir.path(), &["add", "changes.txt"]);
    sh(dir.path(), &["commit", "-q", "-m", "initial"]);
    let first = base.replace("line 3\n", "first change\n");
    let both = first.replace("line 26\n", "second change\n");
    fs::write(&file, &both).unwrap();

    let shown = repo.diff(path, DiffSide::Unstaged).unwrap();
    assert_eq!(shown.hunks().len(), 2);
    repo.apply_hunk(path, &shown, 0, HunkAction::Stage).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), both);
    let staged = repo.diff(path, DiffSide::Staged).unwrap();
    assert!(staged.text.contains("+first change"));
    assert!(!staged.text.contains("+second change"));

    assert!(
        repo.apply_hunk(path, &shown, 0, HunkAction::Discard)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), both);
    let current = repo.diff(path, DiffSide::Unstaged).unwrap();
    repo.apply_hunk(path, &current, 0, HunkAction::Discard)
        .unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), first);
    assert_eq!(repo.diff(path, DiffSide::Staged).unwrap(), staged);

    repo.apply_hunk(path, &staged, 0, HunkAction::Unstage)
        .unwrap();
    assert!(repo.diff(path, DiffSide::Staged).unwrap().text.is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), first);
}

#[test]
fn branch_switch_lists_local_names_and_keeps_conflicting_worktree_edits() {
    let (dir, repo) = repo();
    let file = dir.path().join("branch.txt");
    fs::write(&file, "main\n").unwrap();
    sh(dir.path(), &["add", "branch.txt"]);
    sh(dir.path(), &["commit", "-q", "-m", "initial"]);
    sh(dir.path(), &["switch", "-c", "feature/topic"]);
    fs::write(&file, "feature\n").unwrap();
    sh(dir.path(), &["commit", "-qam", "feature"]);
    sh(dir.path(), &["switch", "main"]);

    assert_eq!(repo.local_branches().unwrap(), ["feature/topic", "main"]);
    fs::write(&file, "local edit\n").unwrap();
    assert!(repo.switch_branch(OsStr::new("feature/topic")).is_err());
    assert_eq!(repo.status().unwrap().branch.head.as_deref(), Some("main"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "local edit\n");

    fs::write(&file, "main\n").unwrap();
    repo.switch_branch(OsStr::new("feature/topic")).unwrap();
    assert_eq!(
        repo.status().unwrap().branch.head.as_deref(),
        Some("feature/topic")
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "feature\n");
}
