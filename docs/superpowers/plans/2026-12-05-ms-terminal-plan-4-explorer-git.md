# ms-terminal Plan 4 — Explorer & Git Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the left sidebar so the user can handle files and git without leaving the terminal:
- a file explorer with live refresh and file operations: new file, new folder, rename, and move to trash;
- a git panel: status, inline read-only diff, stage/unstage, discard, commit/amend, fetch/pull/push;
- an "Open Folder" command;
- two leftovers from Plan 3.

**Architecture:**
- UI-free logic lives in crates, each unit-tested in isolation:
  - `ms-files` gains directory listing, file operations and a freedesktop trash.
  - A new crate, `ms-git`, wraps the `git` CLI for every operation, reads included: porcelain-v2 status parsing, diff text, and a runner for writes.
- `ms-app` gains:
  - a sidebar laid out next to the existing `DockArea` with gpui-kit's resizable group, showing either the explorer or the git panel;
  - a `Diff` center tab built on gpui-kit's read-only `Diff` component;
  - router contexts `Explorer`, `GitPanel` and `GitDiff`.

**Tech Stack:**
- Rust 1.98, edition 2024.
- gpui-kit 0.11: `List`, `Diff`, `Textarea`, resizable, `PopupMenu`, `Checkbox`.
- `ignore` 0.4, `notify` 9 and `libc` 0.2, all already locked.
- `git` CLI 2.23 or later, which must be on `PATH` at runtime.

**Spec:** `docs/superpowers/specs/2026-11-27-ms-terminal-design.md`. Relevant sections:
- §2 goals 3 and 4;
- §7.1 Git line;
- §7.2 sidebar;
- §7.6 items 2 (inline read-only diff), 4 (Open Folder), 7 (explorer operations) and 8 (git scope).

**API references for implementers:**
- `docs/superpowers/research/2026-12-05-plan-4-explorer-git-map.md` ("p4 map §N")
- `docs/superpowers/research/2026-11-27-gpui-kit-0.11-api-map.md` ("map §N")
- `docs/superpowers/research/2026-11-27-gpui-kit-editor-api-map.md` ("editor map §N")

Items marked UNVERIFIED there must be confirmed against `~/.cargo/registry/src/` before you rely on them. The gpui flavour in use is `gpui-pre 0.3.14`.

**Inputs from Plan 3:** `docs/superpowers/plans/2026-11-27-plan-3-followups.md`.

## Global Constraints

- Linux only (Wayland + Vulkan). Pinned majors: `gpui-kit = "0.11"`, `alacritty_terminal = "0.26"`, `notify = "9"`.
- **No crates.io dependency that is not already in `Cargo.lock`.** Making an already-locked crate (`ignore`, `libc`, `tempfile`) a direct dependency of another workspace crate is allowed. If anything else seems necessary, report NEEDS_CONTEXT.
- Git always goes through the `git` CLI, run on a background thread and never on the UI thread. Every invocation:
  - uses `std::process::Command` with `-C <repo top>`;
  - sets `GIT_TERMINAL_PROMPT=0`;
  - has stdin null, except `commit -F -`;
  - runs in its own session (`setsid` in `pre_exec`), so ssh and gpg can never prompt on the terminal ms-terminal was launched from.
- Read commands (`status`, `diff`, `rev-parse`, `log`) also pass `--no-optional-locks`.
- Git hooks, signing, credentials and the user's git config must work unchanged. Never pass `-c` overrides, `--no-verify` or `--no-gpg-sign` in app code.
- The sidebar is a single left panel that shows the explorer or the git panel. It is hidden on launch. The shortcut for the panel already shown hides the sidebar.
- Default shortcuts:
  - Ctrl+Shift+E: explorer
  - Ctrl+Shift+G: git panel
  - Ctrl+Shift+P, Ctrl+Shift+F and Ctrl+P keep working while the sidebar is focused.
  - Keys pressed in the sidebar never reach a PTY.
- Every new command is in the palette and remappable. `ms_keymap::Keymap` is authoritative.
- Dark only. All new UI uses the active `ms-theme` colours. Icons come from the default `gpui_kit::assets::Assets` set; git status is shown as letter badges.
- Workspace root = launch cwd until "Open Folder" changes it (spec §7.6.4).
- Never lose user data:
  - delete means trash, never unlink;
  - rename never overwrites;
  - discard asks first;
  - unsaved editor buffers are never discarded without the existing Save / Discard / Cancel prompt.
- Context names: `Workspace`, `Editor`, `Terminal`, `TerminalSearch`, `ProjectSearch`, plus the new `Explorer`, `GitPanel` and `GitDiff`.
- Test modules in `ms-app` start with `use std::prelude::v1::test;` (p4 map §8).
- Commits: Conventional Commits. **No Co-Authored-By / AI attribution.** Never change git config or signing.
- Strict TDD for pure logic.
- Tests that run `git` set `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_AUTHOR_*` and `GIT_COMMITTER_*`, so the author's own config (signing, hooks) never affects them.

## Review Focus

1. **Agents create, rewrite and delete files while the explorer shows them.**
   - The explorer reflects the change within about 1 s.
   - The selection stays on the same path, or moves to its nearest neighbour if the path is gone.
   - A directory that vanishes while expanded collapses quietly, with no panic and no toast.
   - Our own `.ms-tmp-*` save temp files never appear.
   → Tasks 3, 4, 5.
2. **Global shortcuts dead in the sidebar, or sidebar keys leaking into a terminal.** The kit `List`, `Input` and `Diff` contexts must not count as overlays under `Explorer`, `GitPanel` or `GitDiff` → Task 1.
3. **Destructive operations.**
   - Trash moves the file and writes a `.trashinfo`; it never unlinks.
   - Rename onto an existing name fails without touching either file.
   - Discarding an untracked file trashes it.
   - Renaming an open file, dirty or not, keeps the buffer and retargets the tab.
   → Tasks 2, 6, 10.
4. **Git operations that need a TTY or hang.**
   - An ssh passphrase, an HTTPS credential prompt or a pinentry-tty never blocks the UI and never prompts on the launching terminal.
   - Git's stderr is shown with a "run it in a terminal tab" hint.
   - A running fetch, pull or push can be cancelled.
   → Tasks 8, 10.
5. **Odd paths and repository states.**
   - File names with spaces, newlines, quotes or non-UTF-8 bytes.
   - Renames, unborn HEAD (fresh `git init`), detached HEAD, no upstream.
   - A root that is not a repository, or a subdirectory of one.
   - Submodule entries and conflicted entries.
   None of these may panic or show a wrong path. → Tasks 7, 8.

---

### Task 1: Router contexts, commands and default bindings

**Files:**
- Modify:
  - `crates/ms-app/src/input_router.rs`
  - `crates/ms-app/src/actions.rs`
  - `crates/ms-keymap/src/commands.rs`
  - `crates/ms-keymap/default-keymap.json`

**Interfaces:**
- Produces: `OURS` gains `"Explorer"`, `"GitPanel"` and `"GitDiff"`. `overlay_active` exempts the following kit contexts (p4 map §2, same shape as the existing `ProjectSearch` rule):
  - `List` when an `Explorer` ancestor comes before it;
  - `List` and `Input` when a `GitPanel` ancestor comes before them;
  - `Diff` when a `GitDiff` ancestor comes before it.
  
  `Dialog`, `PopupMenu` and `Command` stay overlays everywhere.
- Produces: the builtins and defaults below. `workspace::ToggleExplorer` and `workspace::ToggleGitPanel` already exist; this task only gives them handlers in Task 5.

  | Context | Keys | Command | Title |
  |---|---|---|---|
  | global | — | `workspace::OpenFolder` | "Open Folder" |
  | `Explorer` | `a` | `explorer::NewFile` | "New File" |
  | `Explorer` | `shift-a` | `explorer::NewFolder` | "New Folder" |
  | `Explorer` | `f2` | `explorer::Rename` | "Rename" |
  | `Explorer` | `delete` | `explorer::Trash` | "Move to Trash" |
  | `Explorer` | `right` | `explorer::Expand` | "Expand Folder" |
  | `Explorer` | `left` | `explorer::Collapse` | "Collapse Folder" |
  | `GitPanel` | `ctrl-enter` | `git::Commit` | "Git: Commit" |
  | global | — | `git::Fetch` | "Git: Fetch" |
  | global | — | `git::Pull` | "Git: Pull" |
  | global | — | `git::Push` | "Git: Push" |
  | global | — | `git::Refresh` | "Git: Refresh" |

- [ ] **Step 1: Write failing tests** in `input_router.rs`, building contexts as the existing tests do:

```rust
#[test] fn explorer_list_is_not_overlay() { /* [Root, Workspace, Explorer, List] → !overlay_active */ }
#[test] fn git_panel_input_and_list_are_not_overlays() { /* [.., GitPanel, Input] and [.., GitPanel, List] → !overlay_active */ }
#[test] fn git_diff_view_is_not_overlay() { /* [.., GitDiff, Diff] → !overlay_active */ }
#[test] fn bare_list_or_diff_without_ancestor_is_overlay() { /* [Root, Workspace, List] and [Root, Workspace, Diff] → overlay_active */ }
#[test] fn popup_menu_in_explorer_stays_overlay() { /* [.., Explorer, List, PopupMenu] → overlay_active */ }
#[test] fn ctrl_shift_p_in_explorer_opens_palette() { /* route → Dispatch("command_palette::Toggle") */ }
#[test] fn f2_in_explorer_routes_to_rename() { /* → Dispatch("explorer::Rename") */ }
#[test] fn plain_letter_in_git_input_propagates() { /* "x" in [.., GitPanel, Input] → Propagate, never Write */ }
#[test] fn ctrl_enter_in_git_panel_routes_to_commit() { /* → Dispatch("git::Commit") */ }
```
  Use the palette command id that the existing tests already use.
- [ ] **Step 2:** Run `cargo test -p ms-app input_router` and `cargo test -p ms-keymap`. Expected: FAIL.
- [ ] **Step 3:** Add the contexts and exemptions, the `define_actions!` entries, the builtins in that order, and the keymap blocks. Update the router doc comments.
- [ ] **Step 4:** Run `cargo test -p ms-app` and `cargo test -p ms-keymap`. Expected: PASS, including `every_default_binding_has_an_action_type` and `defaults_reference_only_builtin_commands`.
- [ ] **Step 5:** `git commit -m "feat(app): route explorer, git panel and diff contexts"`

---

### Task 2: `ms-files`: directory listing, name validation, file operations, trash

**Files:**
- Create:
  - `crates/ms-files/src/dir.rs`
  - `crates/ms-files/src/ops.rs`
  - `crates/ms-files/src/trash.rs`
- Modify:
  - `crates/ms-files/src/lib.rs`
  - `crates/ms-files/Cargo.toml`: add `ignore`, `libc`

**Interfaces:**
- Produces, in `dir.rs`:
  - `pub enum EntryKind { Dir, File, Symlink { to_dir: bool } }`
  - `pub struct DirEntryInfo { pub name: OsString, pub path: PathBuf, pub kind: EntryKind, pub ignored: bool }`
  - `pub fn list_dir(dir: &Path) -> io::Result<Vec<DirEntryInfo>>`. It lists every child except `.git` and names starting with `.` that contain `.ms-tmp-`. The order is directories first (symlinks to directories count as directories), then case-insensitive name. `ignored` is true when `ignore::WalkBuilder::new(dir).max_depth(Some(1)).hidden(false).require_git(false).parents(true)` does not yield the entry.
- Produces, in `ops.rs`:
  - `pub enum NameError { Empty, HasSlash, Reserved /* "." or ".." */, HasNul, Exists }`
  - `pub fn validate_name(parent: &Path, name: &str) -> Result<(), NameError>`. It trims nothing: leading and trailing spaces are legal names.
  - `pub fn create_file(path: &Path) -> io::Result<()>`, using `OpenOptions::create_new`.
  - `pub fn create_dir(path: &Path) -> io::Result<()>`
  - `pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()>`, using `libc::renameat2(AT_FDCWD, .., AT_FDCWD, .., RENAME_NOREPLACE)`. An existing target returns `ErrorKind::AlreadyExists`.
- Produces, in `trash.rs`:
  - `pub struct TrashDir { files: PathBuf, info: PathBuf }`
  - `TrashDir::home() -> io::Result<TrashDir>`, which uses `$XDG_DATA_HOME/Trash`, falling back to `~/.local/share/Trash`. `TrashDir::at(root: &Path)` exists for tests.
  - `pub enum TrashError { CrossDevice, Io(io::Error) }`
  - `pub fn move_to_trash(path: &Path, trash: &TrashDir) -> Result<PathBuf /* trashed path */, TrashError>`

  `move_to_trash` follows the freedesktop Trash spec:
  1. Pick a unique name `name`, `name.2`, `name.3`, and so on.
  2. Create `info/<n>.trashinfo` with `create_new`, containing:
     ```
     [Trash Info]
     Path=<percent-encoded absolute path>
     DeletionDate=<local YYYY-MM-DDThh:mm:ss via libc::localtime_r>
     ```
  3. Rename into `files/<n>`.
  4. On `EXDEV`, remove the info file and return `CrossDevice`. On any other failure, remove the info file and return `Io`.

  Directories and symlinks are moved as entries; links are never followed.

- [ ] **Step 1: Write failing tests**, each in its own `tempfile::tempdir()`:

```rust
#[test] fn list_dir_orders_dirs_first_case_insensitive() { /* b/, A.txt, a.txt?, C/ → C, b, A.txt, a.txt order per rule */ }
#[test] fn list_dir_hides_git_dir_and_our_temp_files() { /* .git/, .x.ms-tmp-123 absent; .env present */ }
#[test] fn list_dir_marks_gitignored_entries() { /* .gitignore "*.log\ntarget/" → x.log ignored, target ignored, a.rs not */ }
#[test] fn list_dir_respects_parent_gitignore() { /* root/.gitignore "gen/" ; list_dir(root/sub) marks sub/gen ignored */ }
#[test] fn list_dir_symlink_to_dir_sorts_as_dir_and_is_not_followed_for_kind() { /* kind == Symlink{to_dir:true} */ }
#[test] fn validate_name_rejects_bad_names() { /* "", "a/b", ".", "..", "a\0b", existing → each NameError */ }
#[test] fn rename_no_replace_refuses_existing_target() { /* both files keep their bytes; ErrorKind::AlreadyExists */ }
#[test] fn create_file_refuses_existing() { /* AlreadyExists, content untouched */ }
#[test] fn trash_moves_file_and_writes_info() { /* file gone from source, present in files/, info has Path= absolute (percent-encoded space as %20) and DeletionDate= matching ^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d$ */ }
#[test] fn trash_picks_unique_names() { /* trash two "a.txt" → files/a.txt and files/a.txt.2 */ }
#[test] fn trash_moves_directory_and_dangling_symlink() { /* both moved, symlink target untouched */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-files`. Expected: FAIL (unresolved items).
- [ ] **Step 3:** Implement the three modules and re-export them from `lib.rs`.
- [ ] **Step 4:** Run `cargo test -p ms-files`. Expected: PASS.
- [ ] **Step 5:** `git commit -m "feat(files): add directory listing, file operations and trash"`

---

### Task 3: Directory subscriptions in the watcher hub

**Files:**
- Modify: `crates/ms-app/src/editor/watch.rs` (p4 map §4)

**Interfaces:**
- Consumes: the existing `Hub`, `RefCounts`, the debounce loop, and `WatchHandle`.
- Produces: `Hub::subscribe_dir(self: &Arc<Self>, dir: &Path) -> Result<(WatchHandle, smol::channel::Receiver<()>), String>`.
  - It shares the per-directory notify watcher (non-recursive) and refcount with file subscriptions.
  - It fires one debounced `()` (the existing 150 ms trailing debounce) for any event whose path's parent is `dir`, or whose path is `dir` itself (the directory removed or renamed).
  - It ignores events for names containing `.ms-tmp-` that start with `.`.
  - Dropping the handle releases the directory.
  - Existing file subscriptions behave exactly as before.

- [ ] **Step 1: Write failing tests** in `watch.rs`, using the existing `tmp()` helper and `smol::block_on(or(recv, Timer))`:

```rust
#[test] fn dir_subscription_fires_on_create_rename_delete() { /* create a, rename a→b, remove b: each wakes rx within 2 s */ }
#[test] fn dir_subscription_ignores_our_temp_files() { /* create+remove ".x.ms-tmp-1" only: no wake within 600 ms */ }
#[test] fn dir_and_file_subscribers_share_one_watcher() { /* subscribe file in dir + dir; drop dir handle; file still notified */ }
#[test] fn dir_subscription_fires_when_dir_is_removed() { /* rmdir watched dir → wake */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app watch`. Expected: FAIL.
- [ ] **Step 3:** Implement `subscribe_dir`.
- [ ] **Step 4:** Run `cargo test -p ms-app watch`. Expected: PASS, with the existing watch tests still green.
- [ ] **Step 5:** `git commit -m "feat(app): subscribe to directory changes in the watcher hub"`

---

### Task 4: Explorer model (pure)

**Files:**
- Create: `crates/ms-app/src/explorer/mod.rs` (the model and its tests)
- Modify: `crates/ms-app/src/main.rs` (`mod explorer;`)

**Interfaces:**
- Consumes: `ms_files::{DirEntryInfo, EntryKind}`.
- Produces:
  - `pub struct Row { pub path: PathBuf, pub name: SharedString, pub depth: usize, pub is_dir: bool, pub expanded: bool, pub ignored: bool }`.
    - `name` is lossy UTF-8.
    - `is_dir` is true for directories and symlinks to directories.
  - `pub struct ExplorerModel`, with:
    - `new(root: PathBuf)`
    - `root()`
    - `set_listing(&mut self, dir: &Path, entries: Vec<DirEntryInfo>)`
    - `forget(&mut self, dir: &Path)`: drops that listing, its descendants and their expanded flags. Used when a directory vanishes.
    - `toggle(&mut self, dir: &Path) -> bool`: returns the new expanded state.
    - `expand(&mut self, dir)`, `collapse(&mut self, dir)`
    - `expanded_dirs(&self) -> Vec<PathBuf>`: the root plus every expanded dir with a loaded parent. These are the dirs to list and watch.
    - `needs_listing(&self) -> Vec<PathBuf>`: expanded dirs that have no listing yet.
    - `rows(&self) -> &[Row]`: cached and rebuilt on change. Children of the root sit at depth 0. An expanded dir without a listing shows no children.
    - `selected(&self) -> Option<&Path>`, `select(&mut self, path: Option<PathBuf>)`, `selected_index(&self) -> Option<usize>`
    - `target_dir(&self) -> PathBuf`: the selected dir, else the parent of the selected file, else the root.
    - `remap(&mut self, from: &Path, to: &Path)`: rewrites the prefix of expanded dirs, listings and the selection after a rename.
- Selection rule: `set_listing` and `forget` keep the selection when its path is still a row. Otherwise the selection moves to the row now at the old index (clamped to the last row), or to `None` if there are no rows.

- [ ] **Step 1: Write failing tests** (the model takes listings directly; nothing touches disk):

```rust
#[test] fn rows_flatten_expanded_dirs_depth_first() { /* root{src/{main.rs}, Cargo.toml}; expand src → [src(0,expanded), main.rs(1), Cargo.toml(0)] */ }
#[test] fn collapsed_dir_hides_children_but_keeps_listing() { /* collapse src then expand → children back without set_listing */ }
#[test] fn needs_listing_reports_newly_expanded_dirs_once() { /* expand src → [src]; after set_listing → [] */ }
#[test] fn selection_survives_relisting_when_path_still_exists() {}
#[test] fn selection_moves_to_neighbour_when_selected_path_vanishes() { /* select b of [a,b,c]; relist [a,c] → c */ }
#[test] fn forget_vanished_dir_drops_descendants_and_selection_falls_back() {}
#[test] fn target_dir_is_selected_dir_or_parent_or_root() {}
#[test] fn remap_moves_expanded_state_and_selection_under_renamed_dir() { /* expanded src/a, selected src/a/x.rs; remap src→lib → expanded lib/a, selected lib/a/x.rs */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app explorer`. Expected: FAIL.
- [ ] **Step 3:** Implement `ExplorerModel`.
- [ ] **Step 4:** Run `cargo test -p ms-app explorer`. Expected: PASS.
- [ ] **Step 5:** `git commit -m "feat(app): add explorer tree model"`

---

### Task 5: Sidebar layout and explorer view

**Files:**
- Create:
  - `crates/ms-app/src/explorer/view.rs`
  - `crates/ms-app/src/sidebar.rs`
- Modify:
  - `crates/ms-app/src/workspace.rs`
  - `crates/ms-app/src/workspace_model.rs`
  - `crates/ms-app/src/main.rs`

**Interfaces:**
- Consumes: `ExplorerModel` (Task 4), `Hub::subscribe_dir` (Task 3), `ms_files::list_dir` (Task 2), `Workspace::open_file`, and kit `List`/`ListDelegate` (map §, as in `project_search/view.rs`).
- Produces:
  - In `workspace_model.rs`:
    - `pub enum SidebarKind { Explorer, Git }`
    - `pub fn sidebar_toggle(shown: Option<SidebarKind>, pressed: SidebarKind) -> Option<SidebarKind>`: pressing the shown kind returns `None`; anything else returns `Some(pressed)`.
  - `ExplorerView`, an entity with `key_context("Explorer")`, with:
    - `new(root: PathBuf, workspace: WeakEntity<Workspace>, window, cx)`
    - `set_root(&mut self, root: PathBuf, cx)`
    - `focus(window, cx)`
    - `model(&self) -> &ExplorerModel`
    - `refresh_dir(&mut self, dir: &Path, cx)`
  - `Sidebar`, in `sidebar.rs`, owns `Entity<ExplorerView>` and an `Option<Entity<GitPanel>>` slot that Task 10 fills. It renders the active one.
  - `Workspace` fields `sidebar: Entity<Sidebar>` and `sidebar_shown: Option<SidebarKind>`. Handlers for `workspace::ToggleExplorer`/`ToggleGitPanel` apply `sidebar_toggle`:
    - On show, focus the panel.
    - On hide, if focus was inside the sidebar, focus the last focused center item (the same item `focused()` resolves).
    - Until Task 10, Git shows a placeholder.
- Layout: the workspace root renders `h_resizable("workspace")` with two panels, sized via the kit's resizable API (p4 map §5; UNVERIFIED names must be confirmed):
  1. `resizable_panel().size(px(260.)).size_range(px(180.)..px(560.))` holding the sidebar, only when `sidebar_shown.is_some()`;
  2. the existing `DockArea`.
- Behaviour:
  - The sidebar starts hidden (`sidebar_shown = None`) on every launch.
  - A header row shows the root folder name.
  - Each row draws:
    - indentation of `depth * 12px`;
    - `ChevronRight`/`ChevronDown` for dirs;
    - `Folder`/`FolderOpen`/`File` icons;
    - the name, in `muted_foreground` when ignored.
  - Clicking or pressing Enter (`ListEvent::Confirm`) on a dir toggles it. On a file it calls `open_file(path, None)`, which focuses the editor.
  - `explorer::Expand` and `explorer::Collapse` act on the selected dir. Collapse on a file selects its parent.
  - Listings run with `cx.background_spawn(list_dir)`. A per-dir generation guard drops stale results. `Err(NotFound)` calls `forget`.
  - A `subscribe_dir` handle is kept for each dir in `expanded_dirs()`, and resubscribed when that set changes. Each wake calls `refresh_dir`.
  - Sidebar panels are not `Item`s. They never enter `self.tabs`, `groups()` or the quit and close logic.
- The `List` selection is synchronized from `model.selected_index()` after every rebuild.

- [ ] **Step 1: Write failing tests** for `sidebar_toggle` in `workspace_model.rs`:

```rust
#[test] fn toggle_from_hidden_shows_pressed_kind() { assert_eq!(sidebar_toggle(None, SidebarKind::Explorer), Some(SidebarKind::Explorer)); }
#[test] fn toggle_shown_kind_hides() { assert_eq!(sidebar_toggle(Some(SidebarKind::Git), SidebarKind::Git), None); }
#[test] fn toggle_other_kind_switches() { assert_eq!(sidebar_toggle(Some(SidebarKind::Explorer), SidebarKind::Git), Some(SidebarKind::Git)); }
```
- [ ] **Step 2:** Run `cargo test -p ms-app workspace_model`. Expected: FAIL.
- [ ] **Step 3:** Implement `sidebar_toggle`, `Sidebar`, `ExplorerView` and the workspace wiring.
- [ ] **Step 4:** Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo build --release -p ms-app`. Expected: all clean. Then run the headless launch check from Plan 3 (`timeout 3 ./target/release/ms-terminal`). Expected: exit 124.
- [ ] **Step 5:** `git commit -m "feat(app): add sidebar with live file explorer"`

---

### Task 6: Explorer file operations

**Files:**
- Create: `crates/ms-app/src/name_prompt.rs`
- Modify:
  - `crates/ms-app/src/explorer/view.rs`
  - `crates/ms-app/src/workspace.rs`
  - `crates/ms-app/src/editor/view.rs`
  - `crates/ms-app/src/editor/sync.rs`
  - `crates/ms-app/src/main.rs`

**Interfaces:**
- Consumes: `ms_files::{validate_name, create_file, create_dir, rename_no_replace, move_to_trash, TrashDir, TrashError}`, `ExplorerModel::{target_dir, remap}`, and `prompt::open` (p4 map §4).
- Produces:
  - `name_prompt::open(init: NamePrompt, window, cx, on_submit: impl FnOnce(String, &mut Window, &mut App) + 'static) -> bool`, where `NamePrompt { title: SharedString, initial: String, parent: PathBuf, select_stem: bool }`.
    - It is a dialog using the palette's dialog pattern, with one `Input`.
    - On every change it runs `validate_name(parent, text)` and shows the error line:

      | `NameError` | Text |
      |---|---|
      | `Empty` | "Enter a name" |
      | `HasSlash` | "Names can't contain /" |
      | `Reserved` | "That name is reserved" |
      | `HasNul` | "Names can't contain NUL" |
      | `Exists` | "A file or folder with that name already exists" |

    - Enter submits only when the name is valid. Escape cancels.
    - It returns `false` if another dialog is open.
    - For `Exists`, the initial name of a rename is allowed.
  - `pub fn stem_range(name: &str) -> Range<usize>` (pure): the byte range before the last `.`, or the whole name when the `.` is at index 0 or absent.
  - `EditorView::retarget(&mut self, new_path: PathBuf, cx)`: updates the path, tab title and language, and drops and recreates its watch subscription. Buffer contents and dirty state are untouched.
  - `Workspace::retarget_editors(&mut self, from: &Path, to: &Path, cx)`: retargets every editor whose path equals `from` or starts with `from/`.
  - `Workspace::invalidate_file_cache(&mut self)`.
- Behaviour. The file system calls below all run on `cx.background_spawn`. On error, show `Notification::error` with the `io::Error` text.
  - **New File / New Folder:** create in `target_dir()`, relist, select the new entry, and open the file in the editor (files only).
  - **Rename:** `rename_no_replace`, then `model.remap`, `retarget_editors`, relist the parent, and select the new path.
  - **Trash:** first a `prompt::open` titled `Move “<name>” to Trash?`, with buttons `[("Move to Trash", Danger), ("Cancel", Plain)]`. If an open editor of that path (or under that dir) is dirty, add the line "It has unsaved changes in an open tab." Then `move_to_trash(path, TrashDir::home())`. On `CrossDevice`, show the error "This file is on another filesystem. Delete it from a terminal." Open editors are left alone; their watcher shows the existing Deleted state.
  - Every create, rename or trash invalidates the picker's file cache.
  - The explorer's right-click menu (`ListItem` with a `context_menu`) has the entries New File, New Folder, a separator, Rename, Move to Trash. They dispatch the same actions after selecting the clicked row.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn stem_range_stops_before_last_dot() { assert_eq!(stem_range("main.rs"), 0..4); assert_eq!(stem_range("a.tar.gz"), 0..5); }
#[test] fn stem_range_selects_whole_dotfile_or_extensionless() { assert_eq!(stem_range(".env"), 0..4); assert_eq!(stem_range("Makefile"), 0..8); }
#[test] fn retarget_matches_file_and_descendants_only() { /* pure helper `retarget_path(path, from, to) -> Option<PathBuf>`: src/a.rs under src→lib = lib/a.rs; srcx/a.rs = None */ }
```
  `retarget_path` is the pure helper behind `retarget_editors`; put it in `workspace_model.rs`.
- [ ] **Step 2:** Run `cargo test -p ms-app`. Expected: FAIL.
- [ ] **Step 3:** Implement `name_prompt`, the operations, `retarget`, the context menu and cache invalidation.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(app): add explorer file operations"`

---

### Task 7: `ms-git`: repository discovery, status parsing and diff text

**Files:**
- Create:
  - `crates/ms-git/Cargo.toml`: deps `libc`; dev-deps `tempfile`
  - `crates/ms-git/src/lib.rs`
  - `crates/ms-git/src/cmd.rs`
  - `crates/ms-git/src/status.rs`
  - `crates/ms-git/src/diff.rs`
  - `crates/ms-git/tests/repo.rs`

**Interfaces:**
- Produces, in `cmd.rs`:
  - `pub struct Git { program: PathBuf, env: Vec<(OsString, OsString)> }`, with:
    - `Git::system()`: `"git"` and no extra env;
    - `Git::with_env(self, k, v)`: used by tests.
  - `pub(crate) fn run(&self, cwd: &Path, args: &[&OsStr], stdin: Option<&[u8]>, cancel: Option<&AtomicBool>) -> Result<Output, GitError>`.
    - It applies the Global Constraints: `-C`, `GIT_TERMINAL_PROMPT=0`, `setsid` in `pre_exec`, stdin null unless given.
    - It polls `cancel` every 50 ms. On cancel it sends `libc::kill(-pid, SIGTERM)` and returns `GitError::Cancelled`.
  - `pub enum GitError`:
    - `NotInstalled` (spawn returns `NotFound`)
    - `Failed { code: Option<i32>, stderr: String }`
    - `NeedsTerminal { stderr: String }`
    - `Cancelled`
    - `Io(io::Error)`
  - `pub fn needs_terminal(stderr: &str) -> bool`. It is true when the stderr contains any of:
    - "terminal prompts disabled"
    - "could not read Username"
    - "could not read Password"
    - "Host key verification failed"
    - "Permission denied (publickey"
    - "pinentry"
    - "Inappropriate ioctl for device"
    
    `Failed` is turned into `NeedsTerminal` when this holds.
- Produces, in `lib.rs`:
  - `pub struct Repo { top: PathBuf, git: Git }`
  - `Repo::discover(git: Git, root: &Path) -> Result<Option<Repo>, GitError>`. It runs `rev-parse --show-toplevel`. Exit 128 with "not a git repository" in stderr returns `Ok(None)`.
  - `Repo::top()`
- Produces, in `status.rs`:
  - `Repo::status(&self) -> Result<Status, GitError>`. It runs `--no-optional-locks status --porcelain=v2 -z --branch --untracked-files=normal`.
  - `pub fn parse_status(bytes: &[u8]) -> Result<Status, StatusParseError>`, with the types:

    ```rust
    pub struct Status { pub branch: Branch, pub entries: Vec<Entry> }
    pub struct Branch { pub head: Option<String> /* None = detached */, pub unborn: bool, pub upstream: Option<String>, pub ahead: u32, pub behind: u32 }
    pub struct Entry { pub path: PathBuf /* relative to repo top, raw bytes via OsStr::from_bytes */, pub orig_path: Option<PathBuf>, pub staged: Option<Change>, pub unstaged: Option<Change>, pub untracked: bool, pub conflicted: bool, pub submodule: bool }
    pub enum Change { Modified, Added, Deleted, Renamed, Copied, TypeChanged }
    ```
  - `Change::badge(&self) -> char` maps the variants to `M A D R C T`. `Entry::badge()` returns `?` for untracked, `U` for conflicted, else the unstaged badge, else the staged badge.
- Produces, in `diff.rs`:
  - `pub enum DiffSide { Unstaged, Staged, Untracked }`
  - `pub const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024`
  - `pub struct Patch { pub text: String /* lossy UTF-8 */, pub truncated: bool }`
  - `Repo::diff(&self, path: &Path, side: DiffSide) -> Result<Patch, GitError>`:

    | Side | Command |
    |---|---|
    | `Unstaged` | `--no-optional-locks diff --no-color --no-ext-diff -- <path>` |
    | `Staged` | `--no-optional-locks diff --no-color --no-ext-diff --cached -- <path>` |
    | `Untracked` | `diff --no-color --no-ext-diff --no-index -- /dev/null <path>`. Exit 1 counts as success. |

    Output past `MAX_PATCH_BYTES` is cut at the last `\n` before the cap, with `truncated = true`.

- [ ] **Step 1: Write failing unit tests** in `status.rs`, over byte fixtures:

```rust
#[test] fn parses_branch_headers_with_upstream_and_ab() { /* "# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0" → head Some("main"), ahead 2, behind 1 */ }
#[test] fn parses_detached_and_unborn() { /* "# branch.head (detached)" → head None; "# branch.oid (initial)" → unborn */ }
#[test] fn parses_ordinary_changed_entry() { /* "1 .M N... 100644 100644 100644 h1 h2 src/a b.rs\0" → path "src/a b.rs", unstaged Modified, staged None */ }
#[test] fn parses_rename_entry_with_orig_path() { /* "2 R. N... ... R100 new.rs\0old.rs\0" → staged Renamed, orig_path old.rs */ }
#[test] fn parses_untracked_and_unmerged() { /* "? x\0" untracked; "u UU N... ... f\0" conflicted */ }
#[test] fn parses_submodule_flag() { /* sub field "SC.." → submodule true */ }
#[test] fn keeps_non_utf8_and_newline_paths_verbatim() { /* path bytes b"a\nb\xff" round-trip */ }
#[test] fn needs_terminal_detects_prompts() { assert!(needs_terminal("fatal: could not read Username for 'https://x': terminal prompts disabled")); assert!(!needs_terminal("error: failed to push some refs")); }
```
- [ ] **Step 2: Write failing integration tests** in `tests/repo.rs`. Use a helper `fn repo() -> (TempDir, Repo)` that runs `git init -q` with the isolated env from the Global Constraints, through `Git::system().with_env(..)`:

```rust
#[test] fn discover_returns_none_outside_repo() {}
#[test] fn discover_from_subdirectory_finds_top() {}
#[test] fn status_on_unborn_repo_lists_untracked() { /* fresh init + file → unborn, entry untracked */ }
#[test] fn status_reports_staged_and_unstaged_on_same_file() { /* commit a; edit; add; edit again → staged M and unstaged M */ }
#[test] fn diff_untracked_shows_added_lines() { /* Patch text contains "+hello" */ }
#[test] fn diff_staged_differs_from_unstaged() {}
#[test] fn diff_caps_large_patch() { /* 3 MiB file → truncated, text.len() <= MAX_PATCH_BYTES, ends with '\n' */ }
```
- [ ] **Step 3:** Run `cargo test -p ms-git`. Expected: FAIL.
- [ ] **Step 4:** Implement the crate and add it to the workspace members.
- [ ] **Step 5:** Run `cargo test -p ms-git`. Expected: PASS.
- [ ] **Step 6:** `git commit -m "feat(git): add status parsing and diff via git cli"`

---

### Task 8: `ms-git`: write operations

**Files:**
- Create: `crates/ms-git/src/ops.rs`
- Modify:
  - `crates/ms-git/src/lib.rs`
  - `crates/ms-git/tests/repo.rs`

**Interfaces:**
- Consumes: `Repo`, `Git::run`, `GitError`, `Status`, `Entry`.
- Produces, on `Repo`:
  - `stage(&self, paths: &[PathBuf]) -> Result<(), GitError>`: runs `add -A -- <paths>`, which also stages deletions.
  - `unstage(&self, paths: &[PathBuf], unborn: bool)`: runs `restore --staged -- <paths>`, or `rm --cached -r -q -- <paths>` when `unborn`.
  - `discard(&self, entry: &Entry)`: runs `restore --worktree -- <path>` for tracked changes. Untracked entries return `Err(Failed)` with stderr "untracked files are trashed by the caller"; the app trashes those instead.
  - `last_commit_message(&self) -> Result<Option<String>, GitError>`: runs `--no-optional-locks log -1 --format=%B`. Unborn returns `None`.
  - `commit(&self, message: &str, amend: bool)`: runs `commit -F -` (plus `--amend`) with the message on stdin.
  - `fetch/pull/push(&self, cancel: &AtomicBool)`: `fetch`, `pull` and `push`. `pull` gets `GIT_MERGE_AUTOEDIT=no`, so a merge never waits for an editor. The user's `pull.rebase` / `pull.ff` config decides the strategy, and a divergent-branches refusal surfaces as `Failed`. A push with no upstream retries once as `push -u origin HEAD` only when stderr contains "has no upstream branch" and the remote `origin` exists (`remote` lists it).
- Pure: `pub fn op_args(op: &Op) -> Vec<OsString>` builds every argv. It is table-tested so no path is ever split or quoted.

- [ ] **Step 1: Write failing tests.** Unit tests for `op_args`:

```rust
#[test] fn stage_args_end_paths_after_double_dash() { /* ["add","-A","--","-weird name"] */ }
#[test] fn unborn_unstage_uses_rm_cached() {}
#[test] fn commit_args_read_message_from_stdin() { /* ["commit","-F","-"] and with "--amend" */ }
```

  Integration tests in `tests/repo.rs`:

```rust
#[test] fn stage_then_unstage_round_trips() {}
#[test] fn unstage_works_on_unborn_head() {}
#[test] fn stage_records_deletion() { /* commit a; rm a; stage → staged Deleted */ }
#[test] fn commit_multiline_message_and_amend() { /* commit "t\n\nbody"; last_commit_message == "t\n\nbody\n"; amend "t2" → one commit, message t2 */ }
#[test] fn commit_failure_surfaces_stderr() { /* nothing staged → Failed{stderr contains "nothing"} */ }
#[test] fn push_to_local_bare_remote_sets_upstream() { /* bare repo as origin; push → status upstream Some("origin/<branch>") */ }
#[test] fn cancel_kills_running_command() { /* Git{program: a script "sleep 30"} via a tempdir shell script; cancel after 100 ms → Cancelled within 2 s */ }
#[test] fn https_credential_prompt_becomes_needs_terminal() { /* remote "https://127.0.0.1:9/x.git" fetch → NeedsTerminal or Failed; assert never blocks > 10 s */ }
```
  The last test must not depend on the network. Port 9 refuses at once. Assert only that it returns quickly with an error.
- [ ] **Step 2:** Run `cargo test -p ms-git`. Expected: FAIL.
- [ ] **Step 3:** Implement `ops.rs`.
- [ ] **Step 4:** Run `cargo test -p ms-git`. Expected: PASS.
- [ ] **Step 5:** `git commit -m "feat(git): add stage, commit and remote operations"`

---

### Task 9: Diff tab

**Files:**
- Create: `crates/ms-app/src/git/diff_view.rs`, `crates/ms-app/src/git/mod.rs`
- Modify:
  - `crates/ms-app/src/workspace.rs` (`Item::Diff`)
  - `crates/ms-app/src/workspace_model.rs` (`TabKind::Diff`, quit rule)
  - `crates/ms-app/src/main.rs`
  - `crates/ms-app/Cargo.toml` (adds `ms-git`)

**Interfaces:**
- Consumes: `ms_git::{Repo, DiffSide, Patch}`; the kit `Diff`, `DiffState` and `DiffFile::parse` (p4 map §6).
- Produces:
  - `DiffView`, with `key_context("GitDiff")` and the base and component `Panel` impls like `ProjectSearchView`:
    - `new(repo: Arc<Repo>, path: PathBuf, side: DiffSide, window, cx)`;
    - `refresh(&mut self, cx)`: re-runs the diff in the background, guarded by a generation counter;
    - `key(&self) -> (PathBuf, DiffSide)`.
  - Tab titles: `"<file name> (diff)"`, `"<file name> (staged)"` and `"<file name> (new)"` for untracked.
  - `Workspace::open_diff(&mut self, repo: Arc<Repo>, path: PathBuf, side: DiffSide, window, cx)`: focuses an existing tab with the same key, otherwise places a new one like an editor.
  - `Workspace::refresh_diffs(&mut self, cx)`: refreshes every open diff tab. Task 10 calls it after each status refresh.
  - `should_quit_when_closed` treats `Diff` like `Search`: it does not keep the app alive.
- States rendered:
  - the parsed patch, via `Diff::new(&state).line_number(true).syntax_highlight(true)`;
  - "No changes", for an empty patch;
  - "Binary file", when `DiffFile::is_binary()` holds;
  - a top strip "Diff truncated at 2 MiB", when `truncated`;
  - the `GitError` text, on error.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn diff_tab_title_by_side() { /* pure fn diff_title(path, side) → "a.rs (diff)", "a.rs (staged)", "a.rs (new)" */ }
#[test] fn diff_tabs_do_not_keep_app_alive() { /* should_quit_when_closed(&[TabKind::Diff]) == true */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app`. Expected: FAIL.
- [ ] **Step 3:** Implement `DiffView` and the `Item::Diff` arms: `id`, `focus_handle`, `panel`, `has_focus`, `painted_bounds`, `kind`, `close_item`.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(app): add read-only git diff tab"`

---

### Task 10: Git panel

**Files:**
- Create: `crates/ms-app/src/git/panel.rs`, `crates/ms-app/src/git/model.rs`
- Modify:
  - `crates/ms-app/src/sidebar.rs`
  - `crates/ms-app/src/workspace.rs`

**Interfaces:**
- Consumes: `ms_git::*` (Tasks 7 and 8), `Workspace::{open_diff, refresh_diffs, open_file}`, `ms_files::{move_to_trash, TrashDir}`, `prompt::open`, and the kit `List`, `Textarea` (`TextareaState::new(..).auto_grow(3, 10)`), `Checkbox` and `Button`.
- Produces, in `git/model.rs` (pure):
  - `pub struct Sections { pub staged: Vec<Entry>, pub changes: Vec<Entry> }`. Untracked and conflicted entries go into `changes`. An entry with both sides appears in both. Each section is sorted by path.
  - `pub fn sections(status: &Status) -> Sections`
  - `pub fn can_commit(staged: usize, message: &str, amend: bool) -> bool`: true when `message.trim()` is non-empty and (`staged > 0 || amend`).
  - `pub fn branch_line(b: &Branch) -> String`. Examples: `"main ↑2 ↓1"`, `"main"` without an upstream, `"detached HEAD"`, `"main (no commits yet)"`.
- Produces: `GitPanel`, with `key_context("GitPanel")`:
  - `new(root: PathBuf, workspace: WeakEntity<Workspace>, window, cx)`
  - `set_root(&mut self, root, cx)`
  - `refresh(&mut self, cx)`
  - `focus(window, cx)`
  
  It handles `git::{Commit, Fetch, Pull, Push, Refresh}`. The palette dispatches them through the workspace, which forwards them to the panel even when the panel is hidden.
- Behaviour:
  - **Discovery:** runs on show and on `set_root`. With no repository, the panel shows "Not a git repository" and the hint "Run `git init` in a terminal tab". With no `git` binary, it shows "git is not installed".
  - **Refresh triggers:**
    - showing the panel;
    - every git operation finishing;
    - any editor save;
    - a 2 s poll while the panel is shown.
    
    Only one status run is in flight at a time; a trigger during a run queues exactly one more. After each successful status, the panel calls `workspace.refresh_diffs`.
  - **Layout:**
    - a header with `branch_line` and the buttons Fetch, Pull and Push;
    - a "Staged (n)" section;
    - a "Changes (n)" section.
    
    Each entry row has:
    - a letter badge, coloured `success` for A, `warning` for M/R/C/T, `danger` for D/U, `muted` for ?;
    - the path;
    - a Stage or Unstage button;
    - on change rows, a Discard button.
  - **Row actions:**
    - Clicking a row opens its diff tab: staged side for staged rows; unstaged, or untracked for untracked rows.
    - Conflicted rows open the file in the editor instead.
    - A rename row stages or unstages both `path` and `orig_path`.
  - **Discard:** asks `prompt::open` "Discard changes to “<path>”?", with buttons `[("Discard", Danger), ("Cancel", Plain)]`. For untracked entries the line reads "The file will be moved to Trash." and the action uses `move_to_trash`.
  - **Commit box:**
    - a `Textarea` with placeholder "Commit message (Ctrl+Enter to commit)";
    - an "Amend last commit" `Checkbox`, which prefills an empty box with `last_commit_message` when ticked;
    - a Commit button, enabled by `can_commit`.
    
    A successful commit clears the box and unticks Amend.
  - **Busy state:** one operation at a time. While busy, the buttons are disabled and a `LoaderCircle` spinner shows with the operation name. Fetch, Pull and Push show a Cancel button that sets the cancel flag.
  - **Errors:** a dismissable strip at the top of the panel, in `danger` colours, shows the failed operation, its stderr verbatim (selectable, scrollable, at most 12 lines tall) and, for `NeedsTerminal`, the hint "This needs a terminal (credentials, passphrase or signing prompt). Run `git <op>` in a terminal tab."
  - Quitting while an operation runs neither waits for it nor kills it.

- [ ] **Step 1: Write failing tests** in `git/model.rs`:

```rust
#[test] fn sections_split_and_sort() { /* staged-only, unstaged-only, both, untracked, conflicted → expected membership and order */ }
#[test] fn can_commit_rules() { assert!(!can_commit(0, "msg", false)); assert!(can_commit(0, "msg", true)); assert!(!can_commit(3, "  \n", false)); assert!(can_commit(1, "x", false)); }
#[test] fn branch_line_variants() { /* the four examples above */ }
```
- [ ] **Step 2:** Run `cargo test -p ms-app git::model`. Expected: FAIL.
- [ ] **Step 3:** Implement the model, `GitPanel` and the sidebar wiring (replacing Task 5's placeholder).
- [ ] **Step 4:** Run `cargo test --workspace`, clippy, the release build and the headless launch check. Expected: clean, exit 124.
- [ ] **Step 5:** `git commit -m "feat(app): add git panel"`

---

### Task 11: Open Folder

**Files:**
- Modify:
  - `crates/ms-app/src/workspace.rs`
  - `crates/ms-app/src/workspace_model.rs`

**Interfaces:**
- Consumes: `cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, .. })` (gpui-pre `app.rs:2139`, xdg portal on Linux), `ExplorerView::set_root`, `GitPanel::set_root`, and `invalidate_file_cache`.
- Produces: the `workspace::OpenFolder` handler and `Workspace::set_root(&mut self, root: PathBuf, window, cx)`.
  - `set_root` canonicalizes the path. A path that is not a directory shows an error toast.
  - It replaces `self.root`, resets the explorer and the git panel, and clears the file cache.
  - The window title shows the new root wherever it currently shows the old one.
  - New terminals with no inherited cwd start in the new root.
  - Existing terminals, editors, search tabs and diff tabs are untouched.
  - A picker error shows "Couldn't open the folder picker: <error>". A cancel does nothing.
- Pure helper: `pub fn new_terminal_cwd(inherited: Option<&Path>, root: &Path) -> PathBuf`, in `workspace_model.rs`. If the current code already has an equivalent, reuse it and test that instead.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn new_terminal_uses_inherited_cwd_else_root() {}
```
- [ ] **Step 2:** Run `cargo test -p ms-app workspace_model`. Expected: FAIL.
- [ ] **Step 3:** Implement the handler and `set_root`.
- [ ] **Step 4:** Run `cargo test --workspace`, clippy and the release build. Expected: clean.
- [ ] **Step 5:** `git commit -m "feat(app): add open folder command"`

---

### Task 12: Plan 3 carry-overs

**Files:**
- Modify:
  - `crates/ms-app/src/editor/sync.rs`
  - `crates/ms-app/src/project_search/view.rs`
  - `docs/superpowers/plans/2026-11-27-plan-3-followups.md`

**Interfaces:**
- Produces: a pure `fn save_step(state: SaveState, event: SaveEvent, queued: bool) -> (SaveState, SaveAction, bool /* queued */)` in `editor/sync.rs`. It is extracted from `save()` and its completion handler, with no behaviour change. `SaveEvent` and `SaveAction` are new enums covering the existing branches: request while idle, request while writing, write ok, write failed, and conflict confirmed or cancelled.
- Produces: project-search toggles re-run the query field's current text, not `last_query`. If that text is empty, they do nothing.

- [ ] **Step 1: Write failing tests:** table tests over `save_step` for every branch listed above, including "request while writing sets queued" and "write ok with queued starts another write and clears queued".
  Add `#[test] fn toggle_reruns_current_text()` against a pure helper `rerun_text(field: &str, last: Option<&str>) -> Option<String>`. It returns `Some(field)` when the field is non-empty, and `None` otherwise.
- [ ] **Step 2:** Run `cargo test -p ms-app`. Expected: FAIL.
- [ ] **Step 3:** Implement both. `save()` must call `save_step` and do only I/O.
- [ ] **Step 4:** Run `cargo test --workspace`. Expected: PASS, with all existing save tests still green. Tick the two items as done in the follow-ups doc.
- [ ] **Step 5:** `git commit -m "refactor(editor): extract save state machine; rerun edited search text"`

---

### Task 13: Acceptance checklist and STOP

**Files:**
- Create: `docs/superpowers/acceptance/2026-12-05-plan-4-checklist.md`

- [ ] **Step 1: Write the checklist** in the format of the Plan 3 checklist: how to run, a setup script, then one checkbox per observable behaviour with its exact keys and expected result. It must cover:
  - every Review Focus line;
  - the sidebar toggles;
  - each explorer operation, including an agent creating and deleting files in an expanded dir;
  - the git panel on a fresh `git init`, on a repo with an upstream (a local bare remote in the setup), and on a non-repo;
  - an ssh or HTTPS remote that needs credentials, which must show the hint, and Cancel;
  - the diff tab states;
  - Open Folder;
  - clippy and the release build;
  - the Plan 3 checklist's still-open items (link to it).
- [ ] **Step 2:** Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` and the release build. Expected: clean. Commit `docs: add plan 4 acceptance checklist`.
- [ ] **Step 3: STOP.** Ask the author to run the checklist. Fix forward any failures.
