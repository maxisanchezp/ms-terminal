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

## Current boundaries

The editor provides syntax highlighting and Tree-sitter syntax diagnostics for supported languages. Language-server integration is not currently included. Linux packaging is being prepared for x86_64. Other operating systems require separate build and runtime validation.

## Development

Use the Rust toolchain specified by `rust-toolchain.toml`. Build the application from the repository root with:

```sh
cargo build --release --locked -p ms-app
```

See the root [README](../README.md) for user-facing feature and installation information.
