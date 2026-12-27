//! What a paste or a file drop sends to the shell.
//!
//! A terminal only carries text, so files are typed as their paths, and a
//! picture on the clipboard is saved to a file first. Chat tools such as
//! Claude Code and Codex attach an image when its path is pasted.

use std::borrow::Cow;
use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui_kit::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use url::Url;

/// Saved pictures are named with this, and only those are ever deleted.
const PREFIX: &str = "paste-";
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) enum Paste {
    Text(String),
    Files(Vec<PathBuf>),
    Picture(Image),
}

/// Text wins: apps such as spreadsheets offer a picture next to the text.
pub(super) fn classify(item: ClipboardItem) -> Option<Paste> {
    // Files copied in the explorer sidebar travel as `file://` lines.
    let from_explorer = item
        .metadata()
        .is_some_and(|metadata| metadata.starts_with("ms-terminal/explorer-"));
    let mut text = String::new();
    let mut files = Vec::new();
    let mut picture = None;
    for entry in item.entries {
        match entry {
            ClipboardEntry::String(entry) => text.push_str(&entry.text),
            ClipboardEntry::ExternalPaths(paths) => files.extend_from_slice(paths.paths()),
            ClipboardEntry::Image(image) => {
                picture.get_or_insert(image);
            }
        }
    }
    if from_explorer {
        files = text
            .lines()
            .filter_map(|line| Url::parse(line).ok()?.to_file_path().ok())
            .collect();
        text.clear();
    }
    if !text.is_empty() {
        Some(Paste::Text(text))
    } else if !files.is_empty() {
        Some(Paste::Files(files))
    } else {
        picture.map(Paste::Picture)
    }
}

/// `paths` as shell words, each followed by a space so that a second drop does
/// not run into the first. `None` if no path can be typed.
pub(super) fn shell_words(paths: &[PathBuf], windows: bool) -> Option<String> {
    let words: String = paths
        .iter()
        .filter_map(|path| quote(path.to_str()?, windows))
        .map(|word| word + " ")
        .collect();
    (!words.is_empty()).then_some(words)
}

/// One path as a single shell word. A control character could run the line, so
/// such a path is refused.
fn quote(path: &str, windows: bool) -> Option<String> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let safe = if windows { "\\/:._-~+" } else { "/:._-+," };
    if path
        .chars()
        .all(|c| c.is_alphanumeric() || safe.contains(c))
    {
        return Some(path.to_string());
    }
    if !windows {
        return Some(format!("'{}'", path.replace('\'', r"'\''")));
    }
    // Double quotes are what Windows tools expect, but PowerShell expands `$`
    // and backticks inside them, and reads curly quotes as quotes.
    if !path.contains(['$', '`', '\u{201c}', '\u{201d}', '\u{201e}']) {
        return Some(format!("\"{path}\""));
    }
    let mut word = String::from("'");
    for c in path.chars() {
        // PowerShell escapes a single quote, straight or curly, by doubling it.
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            word.push(c);
        }
        word.push(c);
    }
    word.push('\'');
    Some(word)
}

/// Write `picture` under `dir` in a format chat tools read, and drop the ones
/// saved more than a day ago.
pub(super) fn save_picture(picture: &Image, dir: &Path) -> io::Result<PathBuf> {
    let (extension, bytes) = match picture.format {
        ImageFormat::Png => ("png", Cow::Borrowed(&picture.bytes)),
        ImageFormat::Jpeg => ("jpg", Cow::Borrowed(&picture.bytes)),
        ImageFormat::Gif => ("gif", Cow::Borrowed(&picture.bytes)),
        ImageFormat::Webp => ("webp", Cow::Borrowed(&picture.bytes)),
        ImageFormat::Svg => ("svg", Cow::Borrowed(&picture.bytes)),
        // Windows screenshots arrive as BMP.
        _ => ("png", Cow::Owned(to_png(&picture.bytes)?)),
    };
    create_private_dir(dir)?;
    prune(dir, SystemTime::now());
    let path = dir.join(format!("{PREFIX}{:016x}.{extension}", picture.id));
    fs::write(&path, bytes.as_slice())?;
    Ok(path)
}

fn to_png(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let decoded = image::load_from_memory(bytes).map_err(io::Error::other)?;
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok(png.into_inner())
}

/// A screenshot is nobody else's business: on Unix only the owner gets in.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn prune(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(PREFIX);
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > KEEP));
        if ours && old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: ImageFormat, bytes: Vec<u8>) -> Image {
        Image {
            format,
            bytes,
            id: 7,
        }
    }

    #[test]
    fn windows_paths_are_quoted_only_when_needed() {
        let q = |path| quote(path, true).unwrap();
        assert_eq!(q(r"C:\Users\u\shot.png"), r"C:\Users\u\shot.png");
        assert_eq!(
            q(r"C:\My Pictures\a (1).png"),
            r#""C:\My Pictures\a (1).png""#
        );
        assert_eq!(q(r"C:\$(calc)'s.png"), r"'C:\$(calc)''s.png'");
    }

    #[test]
    fn unix_paths_use_single_quotes() {
        let q = |path| quote(path, false).unwrap();
        assert_eq!(q("/home/u/shot.png"), "/home/u/shot.png");
        assert_eq!(q("/tmp/a b.png"), "'/tmp/a b.png'");
        assert_eq!(q("/tmp/it's $HOME.png"), r"'/tmp/it'\''s $HOME.png'");
    }

    #[test]
    fn several_paths_stay_apart_and_control_characters_are_refused() {
        let paths = [PathBuf::from("/a.png"), PathBuf::from("/bad\nname")];
        assert_eq!(shell_words(&paths, false).unwrap(), "/a.png ");
        assert_eq!(shell_words(&paths[1..], false), None);
        let two = [PathBuf::from("/a.png"), PathBuf::from("/b.png")];
        assert_eq!(shell_words(&two, false).unwrap(), "/a.png /b.png ");
    }

    #[test]
    fn text_wins_over_a_picture() {
        let mut item = ClipboardItem::new_string("cell".into());
        item.entries
            .push(ClipboardEntry::Image(picture(ImageFormat::Png, vec![1])));
        assert!(matches!(classify(item), Some(Paste::Text(text)) if text == "cell"));
    }

    #[test]
    fn explorer_copies_paste_as_paths() {
        let path = std::env::temp_dir().join("an example.png");
        let url = Url::from_file_path(&path).unwrap();
        let item = ClipboardItem::new_string_with_metadata(
            url.to_string(),
            "ms-terminal/explorer-copy".into(),
        );
        assert!(matches!(classify(item), Some(Paste::Files(files)) if files == [path]));
    }

    #[test]
    fn a_bitmap_is_saved_as_png() {
        let mut bmp = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 3)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = save_picture(&picture(ImageFormat::Bmp, bmp.into_inner()), dir.path()).unwrap();
        assert_eq!(path.extension().unwrap(), "png");
        let saved = image::load_from_memory(&fs::read(path).unwrap()).unwrap();
        assert_eq!((saved.width(), saved.height()), (2, 3));
    }

    #[test]
    fn only_old_pictures_of_ours_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let ours = dir.path().join("paste-1.png");
        let other = dir.path().join("notes.txt");
        fs::write(&ours, "x").unwrap();
        fs::write(&other, "x").unwrap();
        prune(dir.path(), SystemTime::now());
        assert!(ours.exists());
        prune(dir.path(), SystemTime::now() + KEEP + KEEP);
        assert!(!ours.exists());
        assert!(other.exists());
    }
}
