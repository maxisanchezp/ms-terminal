use std::path::PathBuf;

use gpui_kit::{ClipboardEntry, ClipboardItem};
use url::Url;

const CUT: &str = "ms-terminal/explorer-cut";
const COPY: &str = "ms-terminal/explorer-copy";

pub(super) struct Files {
    pub paths: Vec<PathBuf>,
    pub moving: bool,
}

pub(super) fn item(paths: &[PathBuf], moving: bool) -> Option<ClipboardItem> {
    if paths.is_empty() {
        return None;
    }
    let urls = paths
        .iter()
        .map(|path| Url::from_file_path(path).map(String::from))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let uri = urls.join("\n");
    let metadata = if moving { CUT } else { COPY };
    Some(ClipboardItem::new_string_with_metadata(
        uri,
        metadata.into(),
    ))
}

fn from_item(item: ClipboardItem) -> Option<Files> {
    let moving = item.metadata().is_some_and(|metadata| metadata == CUT);
    for entry in item.entries {
        let paths = match entry {
            ClipboardEntry::ExternalPaths(paths) => paths.paths().to_vec(),
            ClipboardEntry::String(entry) => uri_paths(&entry.text),
            ClipboardEntry::Image(_) => continue,
        };
        if !paths.is_empty() {
            return Some(Files { paths, moving });
        }
    }
    None
}

fn uri_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| Url::parse(line.trim()).ok())
        .filter_map(|url| url.to_file_path().ok())
        .filter(|path| path.is_absolute())
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn gnome_files(text: &str) -> Option<Files> {
    let (action, uris) = text.split_once('\n')?;
    let moving = match action.trim_end() {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let paths = uri_paths(uris);
    (!paths.is_empty()).then_some(Files { paths, moving })
}

pub(super) fn read(item: Option<ClipboardItem>) -> Option<Files> {
    if item
        .as_ref()
        .and_then(ClipboardItem::metadata)
        .is_some_and(|metadata| matches!(metadata.as_str(), CUT | COPY))
    {
        return item.and_then(from_item);
    }
    #[cfg(target_os = "linux")]
    if let Some(files) = linux_files() {
        return Some(files);
    }
    item.and_then(from_item)
}

#[cfg(target_os = "linux")]
fn linux_files() -> Option<Files> {
    use std::io::Read as _;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};

    // GNOME and compatible managers put their copy/cut marker in a separate
    // MIME format. KDE offers the standard URI list and its own cut marker.
    let payload = |mime| {
        let (pipe, _) = get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific(mime),
        )
        .ok()?;
        let mut text = String::new();
        pipe.take(1024 * 1024).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Some(files) =
            payload("x-special/gnome-copied-files").and_then(|text| gnome_files(&text))
        {
            return Some(files);
        }
        if let Some(text) = payload("text/uri-list") {
            let paths = uri_paths(&text);
            if !paths.is_empty() {
                let moving = payload("application/x-kde-cutselection")
                    .is_some_and(|value| value.trim() == "1");
                return Some(Files { paths, moving });
            }
        }
    }

    let paths = arboard::Clipboard::new().ok()?.get().file_list().ok()?;
    (!paths.is_empty()).then_some(Files {
        paths,
        moving: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn local_cut_round_trips_without_becoming_text_paste() {
        let path = std::env::temp_dir().join("an example #.txt");
        let files = from_item(item(std::slice::from_ref(&path), true).unwrap()).unwrap();
        assert!(files.moving);
        assert_eq!(files.paths, [path]);
    }

    #[test]
    fn preserves_every_path_in_a_multi_file_copy() {
        let dir = std::env::temp_dir();
        let paths = [dir.join("second #.txt"), dir.join("first.py")];
        let files = from_item(item(&paths, false).unwrap()).unwrap();
        assert_eq!(files.paths, paths);
        assert!(!files.moving);
    }

    #[test]
    fn uri_lists_skip_non_file_urls_and_decode_path_bytes() {
        let path = std::env::temp_dir().join("with space.txt");
        let url = Url::from_file_path(&path).unwrap();
        let files = gnome_files(&format!(
            "cut\r\n# comment\r\n{url}\r\nhttps://example.com/ignored"
        ))
        .unwrap();
        assert_eq!(files.paths, [path]);
        assert!(files.moving);
        assert!(from_item(ClipboardItem::new_string("Plain text".into())).is_none());
    }
}
