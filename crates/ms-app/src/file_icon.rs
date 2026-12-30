//! The Material Icon Theme manifest maps paths to shared, embedded images.

use std::borrow::Cow;
use std::path::Path;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

include!("../../../assets/material-icons/index.rs");
const IMAGES: &[u8] = include_bytes!("../../../assets/material-icons/icons.bin");
const LICENSE: &[u8] = include_bytes!("../../../assets/material-icons/LICENSE");
const AGENT_ASSETS: [(&str, &[u8]); 3] = [
    (
        "agent-icons/LICENSE",
        include_bytes!("../../../assets/agent-icons/LICENSE"),
    ),
    (
        "agent-icons/antigravity.png",
        include_bytes!("../../../assets/agent-icons/antigravity.png"),
    ),
    (
        "agent-icons/codex.png",
        include_bytes!("../../../assets/agent-icons/codex.png"),
    ),
];

pub fn path_tooltip(path: std::path::PathBuf) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        gpui_kit::component::tooltip::Tooltip::new(path.display().to_string()).build(window, cx)
    }
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "material-icons/LICENSE" {
            return Ok(Some(Cow::Borrowed(LICENSE)));
        }
        if let Some((_, bytes)) = AGENT_ASSETS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(stem) = path
            .strip_suffix(".png")
            .filter(|path| path.starts_with("material-icons/"))
        {
            let found =
                ASSETS.binary_search_by(|(name, _, _)| name.trim_end_matches(".png").cmp(stem));
            return Ok(found.ok().map(|index| {
                let (_, offset, len) = ASSETS[index];
                Cow::Borrowed(&IMAGES[offset..offset + len])
            }));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        let mut assets = gpui_kit::assets::AllAssets.list(prefix)?;
        assets.extend(
            ASSETS
                .iter()
                .filter(|(path, _, _)| path.starts_with(prefix))
                .map(|(path, _, _)| (*path).into()),
        );
        if "material-icons/LICENSE".starts_with(prefix) {
            assets.push("material-icons/LICENSE".into());
        }
        assets.extend(
            AGENT_ASSETS
                .iter()
                .filter(|(path, _)| path.starts_with(prefix))
                .map(|(path, _)| (*path).into()),
        );
        Ok(assets)
    }
}

fn lookup(table: &[(&str, u16, u16)], name: &[u8], light: bool) -> Option<u16> {
    let index = table
        .binary_search_by(|(key, _, _)| key.bytes().cmp(name.iter().map(u8::to_ascii_lowercase)))
        .ok()?;
    let (_, dark_id, light_id) = table[index];
    Some(if light { light_id } else { dark_id })
}

fn file_id(path: &Path, light: bool) -> u16 {
    let name = path
        .file_name()
        .map_or(&[][..], |name| name.as_encoded_bytes());
    lookup(FILE_NAMES, name, light)
        .or_else(|| {
            name.iter()
                .enumerate()
                .filter_map(|(i, &byte)| (byte == b'.').then_some(&name[i + 1..]))
                .find_map(|extension| lookup(EXTENSIONS, extension, light))
        })
        .unwrap_or(FILE)
}

fn icon(id: u16, muted: bool) -> Img {
    let path: SharedString = ASSETS[usize::from(id)].0.into();
    img(ImageSource::Resource(Resource::Embedded(path)))
        .size(px(16.))
        .flex_shrink_0()
        .opacity(if muted { 0.56 } else { 1.0 })
}

pub fn file(path: &Path, muted: bool, cx: &App) -> Img {
    icon(file_id(path, !cx.theme().is_dark()), muted)
}

pub fn folder(path: &Path, expanded: bool, muted: bool, cx: &App) -> Img {
    let name = path
        .file_name()
        .map_or(&[][..], |name| name.as_encoded_bytes());
    let (table, fallback) = if expanded {
        (OPEN_FOLDERS, OPEN_FOLDER)
    } else {
        (FOLDERS, FOLDER)
    };
    icon(
        lookup(table, name, !cx.theme().is_dark()).unwrap_or(fallback),
        muted,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn official_mapping_distinguishes_file_types_and_compound_extensions() {
        for (file, expected) in [
            ("message.TS", "typescript"),
            ("Component.TsX", "react_ts"),
            ("Component.jsx", "react"),
            ("backend.go", "go"),
            ("schema.graphql", "graphql"),
            ("Dockerfile", "docker"),
            ("archive.tar.gz", "zip"),
            ("file.unrecognized-extension", "file"),
        ] {
            let id = file_id(Path::new(file), false);
            assert_eq!(
                ASSETS[usize::from(id)].0,
                format!("material-icons/{expected}.png")
            );
        }
        assert_ne!(
            file_id(Path::new("types.d.ts"), false),
            file_id(Path::new("types.ts"), false)
        );
    }

    #[test]
    fn every_path_resolves_to_its_embedded_png() {
        for &(path, offset, length) in ASSETS {
            let image = Assets.load(path).unwrap().unwrap();
            assert_eq!(&*image, &IMAGES[offset..offset + length]);
            assert!(image.starts_with(b"\x89PNG\r\n\x1a\n"));
        }
    }
}
