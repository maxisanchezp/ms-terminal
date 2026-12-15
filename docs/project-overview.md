# Project overview

MS Terminal is a Rust desktop application that brings terminal sessions, code editing, project navigation, and Git workflows into one workspace. The desktop interface is built with GPUI and gpui-kit.

## Workspace layout

- `crates/ms-app` contains the desktop application, workspace, terminal and editor views, project explorer, Git interface, command palette, and preferences.
- `crates/ms-term-core` contains terminal session and emulator logic.
- `crates/ms-files` provides file loading, saving, language detection, and recovery support.
- `crates/ms-git` contains Git repository operations used by the application.
- `crates/ms-search` implements project search.
- `crates/ms-config` handles settings paths and configuration.
- `crates/ms-keymap` provides keyboard shortcut configuration.
- `crates/ms-theme` defines bundled and user themes.
- `crates/ms-usage` reads supported local AI coding tool usage data for the usage view.

The crates are members of the root Cargo workspace. The executable is named `ms-terminal`.

## Editor support

The editor provides syntax highlighting and Tree-sitter syntax diagnostics for supported languages. Language-server integration is outside the current feature set.

## Distribution

[GitHub Releases](https://github.com/maxisanchezp/ms-terminal/releases) hosts prereleases and a `SHA256SUMS` file for verifying the downloads.

| Platform | Packages |
| --- | --- |
| Linux x86_64 | Debian package for Debian and Ubuntu, plus a tarball for other distributions |
| macOS Apple Silicon and Intel | Separate ZIP archives containing the app and the `mst` launcher |
| Windows x64 | Installer and portable ZIP |

Arch Linux x86_64 users can build and install the package from the [repository recipe](../packaging/aur/ms-terminal-bin/PKGBUILD) while AUR publication is pending. See the [installation instructions](../README.md#download-and-install) for each platform.

## Development

Use the Rust toolchain specified by `rust-toolchain.toml`. Build the application from the repository root with:

```sh
cargo build --release --locked -p ms-app
```

See the root [README](../README.md) for user-facing feature and installation information.
