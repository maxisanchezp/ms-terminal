//! Pure explorer tree model: listings in, flat rows and selection out.
//! Nothing here touches the disk; the view feeds it `ms_files::list_dir` results.

mod clipboard;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::SharedString;
use ms_files::{DirEntryInfo, EntryKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub name: SharedString,
    pub depth: usize,
    /// True for directories and symlinks to directories.
    pub is_dir: bool,
    pub expanded: bool,
    /// The entry itself, or any ancestor directory, is gitignored.
    pub ignored: bool,
}

/// What `ExplorerModel::apply_listed` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Changed,
    /// The dir and everything below it were dropped.
    Forgot,
    Unchanged,
}

#[derive(Debug)]
pub struct ExplorerModel {
    root: PathBuf,
    show_hidden: bool,
    listings: HashMap<PathBuf, Vec<DirEntryInfo>>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    rows: Vec<Row>,
}

fn is_dir_kind(kind: EntryKind) -> bool {
    matches!(kind, EntryKind::Dir | EntryKind::Symlink { to_dir: true })
}

/// Rewrites `path` from under `from` to under `to`, if it is `from` or inside it.
fn rebase(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    path.strip_prefix(from).ok().map(|rest| to.join(rest))
}

impl ExplorerModel {
    pub fn new(root: PathBuf) -> Self {
        Self::with_hidden(root, false)
    }

    pub fn with_hidden(root: PathBuf, show_hidden: bool) -> Self {
        Self {
            root,
            show_hidden,
            listings: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            rows: Vec::new(),
        }
    }

    pub fn change_root(&mut self, root: PathBuf) {
        *self = Self {
            show_hidden: self.show_hidden,
            ..Self::new(root)
        };
    }

    pub fn toggle_hidden(&mut self) {
        let before = self.selection_snapshot();
        self.show_hidden = !self.show_hidden;
        self.rebuild();
        self.fix_selection(before);
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        let before = self.selection_snapshot();
        self.show_hidden = show;
        self.rebuild();
        self.fix_selection(before);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_listing(&mut self, dir: &Path, entries: Vec<DirEntryInfo>) {
        let before = self.selection_snapshot();
        self.listings.insert(dir.to_path_buf(), entries);
        self.rebuild();
        self.fix_selection(before);
    }

    /// Applies the outcome of listing `dir`. A vanished root settles as an
    /// empty listing: it is always wanted, so forgetting it would make the
    /// view list it again forever. Any other vanished dir is forgotten.
    pub fn apply_listed(
        &mut self,
        dir: &Path,
        result: std::io::Result<Vec<DirEntryInfo>>,
    ) -> Applied {
        match result {
            Ok(entries) => {
                self.set_listing(dir, entries);
                Applied::Changed
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && dir != self.root => {
                self.forget(dir);
                Applied::Forgot
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.set_listing(dir, Vec::new());
                Applied::Changed
            }
            // Unreadable: show it empty rather than ask again forever; a dir
            // already listed keeps its last listing.
            Err(_) if self.needs_listing().iter().any(|d| d == dir) => {
                self.set_listing(dir, Vec::new());
                Applied::Changed
            }
            Err(_) => Applied::Unchanged,
        }
    }

    /// Drops `dir`'s listing, its descendants' listings and every expanded flag
    /// at or below it. Used when a directory vanishes.
    pub fn forget(&mut self, dir: &Path) {
        let before = self.selection_snapshot();
        self.listings.retain(|k, _| !k.starts_with(dir));
        self.expanded.retain(|k| !k.starts_with(dir));
        self.rebuild();
        self.fix_selection(before);
    }

    /// Returns the new expanded state.
    pub fn toggle(&mut self, dir: &Path) -> bool {
        let now = if self.expanded.remove(dir) {
            self.select_dir_if_hidden(dir);
            false
        } else {
            self.expanded.insert(dir.to_path_buf());
            true
        };
        self.rebuild();
        now
    }

    pub fn expand(&mut self, dir: &Path) {
        if self.expanded.insert(dir.to_path_buf()) {
            self.rebuild();
        }
    }

    /// Remember even unloaded ancestors so each arriving listing requests the next.
    pub fn expand_to_file(&mut self, path: &Path) -> bool {
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        if relative
            .components()
            .any(|part| part.as_os_str().as_encoded_bytes().starts_with(b"."))
        {
            self.show_hidden = true;
        }
        self.expanded.extend(
            path.ancestors()
                .skip(1)
                .take_while(|p| *p != self.root)
                .map(Path::to_owned),
        );
        self.rebuild();
        true
    }

    pub fn collapse(&mut self, dir: &Path) {
        if self.expanded.remove(dir) {
            self.select_dir_if_hidden(dir);
            self.rebuild();
        }
    }

    /// A selection inside a dir that was just collapsed would vanish with its
    /// row: move it to the dir.
    fn select_dir_if_hidden(&mut self, dir: &Path) {
        if self
            .selected
            .as_deref()
            .is_some_and(|sel| sel != dir && sel.starts_with(dir))
        {
            self.selected = Some(dir.to_path_buf());
        }
    }

    /// The root plus every expanded dir whose parent has a listing: the dirs to
    /// list and watch. Root first, the rest sorted.
    pub fn expanded_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self
            .expanded
            .iter()
            .filter(|d| {
                *d != &self.root
                    && d.parent()
                        .is_some_and(|parent| self.listings.contains_key(parent))
            })
            .cloned()
            .collect();
        dirs.sort();
        dirs.insert(0, self.root.clone());
        dirs
    }

    /// Expanded dirs (see `expanded_dirs`) that have no listing yet.
    pub fn needs_listing(&self) -> Vec<PathBuf> {
        self.expanded_dirs()
            .into_iter()
            .filter(|d| !self.listings.contains_key(d))
            .collect()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn select(&mut self, path: Option<PathBuf>) {
        self.selected = path;
    }

    pub fn selected_index(&self) -> Option<usize> {
        let sel = self.selected.as_deref()?;
        self.rows.iter().position(|r| r.path == sel)
    }

    /// The selected dir, else the parent of the selected file, else the root.
    pub fn target_dir(&self) -> PathBuf {
        let Some(sel) = self.selected.as_deref() else {
            return self.root.clone();
        };
        let is_dir = self.selected_index().is_some_and(|i| self.rows[i].is_dir);
        if is_dir {
            sel.to_path_buf()
        } else {
            sel.parent()
                .map_or_else(|| self.root.clone(), Path::to_path_buf)
        }
    }

    /// Rewrites the `from` prefix to `to` in expanded dirs, listings and the
    /// selection after a rename.
    pub fn remap(&mut self, from: &Path, to: &Path) {
        self.expanded = self
            .expanded
            .drain()
            .map(|p| rebase(&p, from, to).unwrap_or(p))
            .collect();
        self.listings = self
            .listings
            .drain()
            .map(|(dir, mut entries)| {
                for e in &mut entries {
                    if let Some(p) = rebase(&e.path, from, to) {
                        if e.path == from
                            && let Some(name) = to.file_name()
                        {
                            e.name = name.to_owned();
                        }
                        e.path = p;
                    }
                }
                (rebase(&dir, from, to).unwrap_or(dir), entries)
            })
            .collect();
        if let Some(sel) = self.selected.as_deref()
            && let Some(p) = rebase(sel, from, to)
        {
            self.selected = Some(p);
        }
        self.rebuild();
    }

    /// The selection and where it sat in the rows, taken before a change.
    fn selection_snapshot(&self) -> Option<(PathBuf, usize)> {
        let index = self.selected_index()?;
        Some((self.selected.clone()?, index))
    }

    /// Keeps the selection if its path is still a row; otherwise moves it to the
    /// row now at its old index (clamped), or clears it when no rows remain.
    fn fix_selection(&mut self, before: Option<(PathBuf, usize)>) {
        let Some((path, index)) = before else { return };
        if self.rows.iter().any(|r| r.path == path) {
            return;
        }
        self.selected = self
            .rows
            .get(index.min(self.rows.len().saturating_sub(1)))
            .map(|r| r.path.clone());
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        self.push_children(&self.root, 0, false, &mut rows);
        self.rows = rows;
    }

    fn push_children(&self, dir: &Path, depth: usize, ignored: bool, out: &mut Vec<Row>) {
        let Some(entries) = self.listings.get(dir) else {
            return;
        };
        for e in entries {
            if !self.show_hidden && e.hidden {
                continue;
            }
            let is_dir = is_dir_kind(e.kind);
            let expanded = is_dir && self.expanded.contains(&e.path);
            let ignored = ignored || e.ignored;
            out.push(Row {
                path: e.path.clone(),
                name: SharedString::from(e.name.to_string_lossy().into_owned()),
                depth,
                is_dir,
                expanded,
                ignored,
            });
            if expanded {
                self.push_children(&e.path, depth + 1, ignored, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn entry(dir: &str, name: &str, kind: EntryKind) -> DirEntryInfo {
        DirEntryInfo {
            name: name.into(),
            path: PathBuf::from(dir).join(name),
            kind,
            ignored: false,
            hidden: name.starts_with('.'),
        }
    }

    fn file(dir: &str, name: &str) -> DirEntryInfo {
        entry(dir, name, EntryKind::File)
    }

    fn dir(parent: &str, name: &str) -> DirEntryInfo {
        entry(parent, name, EntryKind::Dir)
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn hidden_toggle_filters_subtrees_and_follows_directory_changes() {
        let mut m = ExplorerModel::new(p("/r"));
        m.set_listing(
            &p("/r"),
            vec![
                dir("/r", ".config"),
                file("/r", ".env"),
                file("/r", "visible"),
            ],
        );
        m.expand(&p("/r/.config"));
        m.set_listing(&p("/r/.config"), vec![file("/r/.config", "nested")]);
        m.set_show_hidden(true);
        m.select(Some(p("/r/.config/nested")));
        m.toggle_hidden();
        assert_eq!(m.rows().len(), 1);
        assert_eq!(m.selected(), Some(Path::new("/r/visible")));
        m.toggle_hidden();
        assert_eq!(m.rows().len(), 4);
        m.toggle_hidden();
        m.change_root(p("/other"));
        m.set_listing(&p("/other"), vec![file("/other", ".env")]);
        assert!(m.rows().is_empty());
    }

    #[test]
    fn entries_marked_hidden_follow_the_toggle_without_a_dot() {
        let mut m = ExplorerModel::new(p("/r"));
        let appdata = DirEntryInfo {
            hidden: true,
            ..dir("/r", "AppData")
        };
        m.set_listing(&p("/r"), vec![appdata, dir("/r", "Documents")]);
        assert_eq!(names(&m), ["Documents"]);
        m.toggle_hidden();
        assert_eq!(names(&m), ["AppData", "Documents"]);
    }

    /// root{src/{main.rs}, Cargo.toml}
    fn model() -> ExplorerModel {
        let mut m = ExplorerModel::new(p("/r"));
        m.set_listing(&p("/r"), vec![dir("/r", "src"), file("/r", "Cargo.toml")]);
        m
    }

    fn names(m: &ExplorerModel) -> Vec<String> {
        m.rows().iter().map(|r| r.name.to_string()).collect()
    }

    #[test]
    fn rows_flatten_expanded_dirs_depth_first() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![file("/r/src", "main.rs")]);
        let got: Vec<_> = m
            .rows()
            .iter()
            .map(|r| (r.name.to_string(), r.depth, r.is_dir, r.expanded))
            .collect();
        assert_eq!(
            got,
            [
                ("src".to_string(), 0, true, true),
                ("main.rs".to_string(), 1, false, false),
                ("Cargo.toml".to_string(), 0, false, false),
            ]
        );
    }

    #[test]
    fn collapsed_dir_hides_children_but_keeps_listing() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![file("/r/src", "main.rs")]);
        m.collapse(&p("/r/src"));
        assert_eq!(names(&m), ["src", "Cargo.toml"]);
        m.expand(&p("/r/src"));
        assert_eq!(names(&m), ["src", "main.rs", "Cargo.toml"]);
        assert!(m.needs_listing().is_empty());
    }

    #[test]
    fn expanded_dir_without_listing_shows_no_children() {
        let mut m = model();
        assert!(m.toggle(&p("/r/src")));
        assert_eq!(names(&m), ["src", "Cargo.toml"]);
        assert!(!m.toggle(&p("/r/src")));
        assert!(!m.rows()[0].expanded);
    }

    #[test]
    fn needs_listing_reports_newly_expanded_dirs_once() {
        let mut m = ExplorerModel::new(p("/r"));
        assert_eq!(m.needs_listing(), [p("/r")]);
        m.set_listing(&p("/r"), vec![dir("/r", "src")]);
        assert!(m.needs_listing().is_empty());
        m.expand(&p("/r/src"));
        assert_eq!(m.needs_listing(), [p("/r/src")]);
        assert_eq!(m.expanded_dirs(), [p("/r"), p("/r/src")]);
        m.set_listing(&p("/r/src"), vec![]);
        assert!(m.needs_listing().is_empty());
    }

    #[test]
    fn expanded_dirs_skip_dirs_whose_parent_is_not_loaded() {
        let mut m = model();
        m.expand(&p("/r/src/deep"));
        assert_eq!(m.expanded_dirs(), [p("/r")]);
    }

    #[test]
    fn picker_reveal_expands_unloaded_ancestors_without_leaving_root() {
        let mut m = model();
        assert!(!m.expand_to_file(&p("/elsewhere/file")));
        assert!(m.expand_to_file(&p("/r/src/deep/.env")));
        assert_eq!(m.needs_listing(), [p("/r/src")]);
        m.set_listing(&p("/r/src"), vec![dir("/r/src", "deep")]);
        assert_eq!(m.needs_listing(), [p("/r/src/deep")]);
        m.set_listing(&p("/r/src/deep"), vec![file("/r/src/deep", ".env")]);
        assert!(names(&m).contains(&".env".to_owned()));
    }

    #[test]
    fn selection_survives_relisting_when_path_still_exists() {
        let mut m = model();
        m.select(Some(p("/r/Cargo.toml")));
        m.set_listing(
            &p("/r"),
            vec![dir("/r", "a"), dir("/r", "src"), file("/r", "Cargo.toml")],
        );
        assert_eq!(m.selected(), Some(p("/r/Cargo.toml").as_path()));
        assert_eq!(m.selected_index(), Some(2));
    }

    #[test]
    fn selection_moves_to_neighbour_when_selected_path_vanishes() {
        let mut m = ExplorerModel::new(p("/r"));
        m.set_listing(
            &p("/r"),
            vec![file("/r", "a"), file("/r", "b"), file("/r", "c")],
        );
        m.select(Some(p("/r/b")));
        m.set_listing(&p("/r"), vec![file("/r", "a"), file("/r", "c")]);
        assert_eq!(m.selected(), Some(p("/r/c").as_path()));
        m.select(Some(p("/r/c")));
        m.set_listing(&p("/r"), vec![file("/r", "a")]);
        assert_eq!(m.selected(), Some(p("/r/a").as_path()));
        m.set_listing(&p("/r"), vec![]);
        assert_eq!(m.selected(), None);
    }

    #[test]
    fn forget_vanished_dir_drops_descendants_and_selection_falls_back() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![dir("/r/src", "a")]);
        m.expand(&p("/r/src/a"));
        m.set_listing(&p("/r/src/a"), vec![file("/r/src/a", "x.rs")]);
        m.select(Some(p("/r/src/a/x.rs")));
        assert_eq!(names(&m), ["src", "a", "x.rs", "Cargo.toml"]);

        m.forget(&p("/r/src"));
        // src stays a collapsed row in the root listing; its subtree is gone.
        assert_eq!(names(&m), ["src", "Cargo.toml"]);
        assert!(!m.rows()[0].expanded);
        assert_eq!(m.selected(), Some(p("/r/Cargo.toml").as_path()));
        assert_eq!(m.expanded_dirs(), [p("/r")]);
        m.expand(&p("/r/src"));
        assert_eq!(m.needs_listing(), [p("/r/src")]);
    }

    #[test]
    fn target_dir_is_selected_dir_or_parent_or_root() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![file("/r/src", "main.rs")]);
        assert_eq!(m.target_dir(), p("/r"));
        m.select(Some(p("/r/src")));
        assert_eq!(m.target_dir(), p("/r/src"));
        m.select(Some(p("/r/src/main.rs")));
        assert_eq!(m.target_dir(), p("/r/src"));
        m.select(Some(p("/r/Cargo.toml")));
        assert_eq!(m.target_dir(), p("/r"));
    }

    #[test]
    fn remap_moves_expanded_state_and_selection_under_renamed_dir() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![dir("/r/src", "a")]);
        m.expand(&p("/r/src/a"));
        m.set_listing(&p("/r/src/a"), vec![file("/r/src/a", "x.rs")]);
        m.select(Some(p("/r/src/a/x.rs")));

        m.remap(&p("/r/src"), &p("/r/lib"));

        assert_eq!(m.selected(), Some(p("/r/lib/a/x.rs").as_path()));
        assert_eq!(names(&m), ["lib", "a", "x.rs", "Cargo.toml"]);
        assert_eq!(m.expanded_dirs(), [p("/r"), p("/r/lib"), p("/r/lib/a")]);
        assert!(m.needs_listing().is_empty());
        assert_eq!(m.selected_index(), Some(2));
    }

    #[test]
    fn children_of_ignored_dir_are_ignored() {
        let mut m = ExplorerModel::new(p("/r"));
        let mut target = dir("/r", "target");
        target.ignored = true;
        m.set_listing(&p("/r"), vec![target, file("/r", "a.rs")]);
        m.expand(&p("/r/target"));
        m.set_listing(&p("/r/target"), vec![dir("/r/target", "debug")]);
        m.expand(&p("/r/target/debug"));
        m.set_listing(&p("/r/target/debug"), vec![file("/r/target/debug", "x")]);
        let got: Vec<_> = m
            .rows()
            .iter()
            .map(|r| (r.name.to_string(), r.ignored))
            .collect();
        assert_eq!(
            got,
            [
                ("target".to_string(), true),
                ("debug".to_string(), true),
                ("x".to_string(), true),
                ("a.rs".to_string(), false),
            ]
        );
    }

    #[test]
    fn symlink_to_dir_is_a_dir_row_and_non_utf8_names_are_lossy() {
        use std::ffi::OsString;
        let mut m = ExplorerModel::new(p("/r"));
        let mut bad = file("/r", "x");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            bad.name = OsString::from_vec(b"b\xffd".to_vec());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            bad.name = OsString::from_wide(&[u16::from(b'b'), 0xD800, u16::from(b'd')]);
        }
        m.set_listing(
            &p("/r"),
            vec![
                entry("/r", "link", EntryKind::Symlink { to_dir: true }),
                bad,
            ],
        );
        assert!(m.rows()[0].is_dir);
        assert_eq!(m.rows()[1].name.as_ref(), "b\u{fffd}d");
    }

    #[test]
    fn collapse_moves_selection_from_hidden_child_to_dir() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![file("/r/src", "main.rs")]);
        m.select(Some(p("/r/src/main.rs")));
        m.collapse(&p("/r/src"));
        assert_eq!(m.selected(), Some(p("/r/src").as_path()));
        m.expand(&p("/r/src"));
        m.select(Some(p("/r/src/main.rs")));
        assert!(!m.toggle(&p("/r/src")));
        assert_eq!(m.selected(), Some(p("/r/src").as_path()));
        // A selection outside the dir stays put.
        m.select(Some(p("/r/Cargo.toml")));
        m.expand(&p("/r/src"));
        m.collapse(&p("/r/src"));
        assert_eq!(m.selected(), Some(p("/r/Cargo.toml").as_path()));
    }

    fn not_found() -> std::io::Result<Vec<DirEntryInfo>> {
        Err(std::io::ErrorKind::NotFound.into())
    }

    #[test]
    fn root_not_found_settles_without_relisting() {
        let mut m = model();
        assert_eq!(m.apply_listed(&p("/r"), not_found()), Applied::Changed);
        assert!(m.rows().is_empty());
        assert!(m.needs_listing().is_empty());
    }

    #[test]
    fn non_root_not_found_forgets_the_dir() {
        let mut m = model();
        m.expand(&p("/r/src"));
        m.set_listing(&p("/r/src"), vec![file("/r/src", "main.rs")]);
        assert_eq!(m.apply_listed(&p("/r/src"), not_found()), Applied::Forgot);
        assert_eq!(names(&m), ["src", "Cargo.toml"]);
        assert!(!m.rows()[0].expanded);
    }

    #[test]
    fn other_error_keeps_an_existing_listing() {
        let mut m = model();
        let denied = Err(std::io::ErrorKind::PermissionDenied.into());
        assert_eq!(m.apply_listed(&p("/r"), denied), Applied::Unchanged);
        assert_eq!(names(&m), ["src", "Cargo.toml"]);
    }
}
