# MS Terminal

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/branding/ms-terminal-wordmark-dark.svg">
  <img alt="MS Terminal" width="285" src="assets/branding/ms-terminal-wordmark-light.svg">
</picture>

MS Terminal is an open-source terminal emulator and lightweight code editor built in Rust. It brings shell sessions, project files, and Git changes into one workspace.

## Download and install

Download Linux and macOS packages from [GitHub Releases](https://github.com/maxisanchezp/ms-terminal/releases). Each release includes a `SHA256SUMS` file.

### Linux

#### Debian and Ubuntu

Download the [`.deb` for x64](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.0/ms-terminal-linux-amd64.deb) and install it from your downloads folder.

```sh
sudo apt install ./ms-terminal-linux-amd64.deb
```

#### Arch

The AUR has temporarily paused new account registration, so publication is pending. Install from the [package recipe](packaging/aur/ms-terminal-bin/PKGBUILD) in this repository.

```sh
sudo pacman -S --needed base-devel git
git clone https://github.com/maxisanchezp/ms-terminal.git
cd ms-terminal/packaging/aur/ms-terminal-bin
makepkg -si
```

#### Other distributions

Download the [Linux tarball for x64](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.0/ms-terminal-linux-x86_64.tar.gz), extract it, and run `usr/bin/ms-terminal` from the extracted folder.

### macOS

1. Download the ZIP for [Apple Silicon](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.0/ms-terminal-macos-arm64.zip) or [Intel](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.0/ms-terminal-macos-x86_64.zip).
2. Unzip it, move `MS Terminal.app` to **Applications**, and open it from Finder.
3. If Gatekeeper blocks the first launch, verify the download and follow [Apple's first-launch instructions](https://support.apple.com/en-us/102445).

### Windows preview

Sign in to GitHub and [download the Windows x64 preview](https://github.com/maxisanchezp/ms-terminal/actions/runs/49288153581/artifacts/16752925544). The download contains the installer and a portable ZIP. If the link expires, open a successful run from [Windows builds](https://github.com/maxisanchezp/ms-terminal/actions/workflows/native-preflight.yml?query=branch%3Arelease%2Fwindows-pty) and download `windows-x86_64-preview`.

- **Installer.** Run `ms-terminal-windows-x86_64-setup.exe`.
- **Portable ZIP.** Extract it and run `ms-terminal.exe`. If Windows reports a missing runtime, install the [Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe).

## Update MS Terminal

Updates are manual. Close MS Terminal and use the same installation method as before.

- **Debian and Ubuntu.** Download the new `.deb` from [GitHub Releases](https://github.com/maxisanchezp/ms-terminal/releases) and run `sudo apt install ./ms-terminal-linux-amd64.deb`.
- **Arch.** In the existing repository checkout, run `git pull --ff-only`, then run `makepkg -si` from `packaging/aur/ms-terminal-bin`.
- **macOS.** Download the new ZIP and replace `MS Terminal.app` in **Applications**.
- **Windows.** Download a newer preview and run the installer again. If you use the portable ZIP, extract the new build into a fresh folder.
- **Linux tarball.** Download the new archive and extract it into a fresh folder.

## Open a file from the terminal

With MS Terminal running, use `mst path/to/file` to open a file in the editor. If you downloaded an archive, add the folder containing `mst` to your `PATH`.

## Features

- Multiple terminal and editor tabs, with split panes.
- Project file explorer and search across files.
- Editor with syntax highlighting, soft wrapping, multi-cursor editing, and automatic saving options.
- Tree-sitter syntax diagnostics and Git change markers in the editor.
- Git panel for reviewing changes and working with repositories.
- Customizable themes, including bundled themes and user themes.
- Command palette, file finder, and configurable keyboard shortcuts.
- Recovery backups for unsaved editor buffers.

## Building from source

The repository pins its Rust toolchain in `rust-toolchain.toml`.

```sh
git clone https://github.com/maxisanchezp/ms-terminal.git
cd ms-terminal
cargo run --release --locked -p ms-app --bin ms-terminal
```

On Linux, `./scripts/install-launcher` builds and installs the app, desktop launcher, and `mst`.

## Configuration

Use **Settings** or the command palette to customize the app. Add user themes in the `themes` subdirectory of the configuration folder.

## Feedback

- [Report a bug](https://github.com/maxisanchezp/ms-terminal/issues/new?template=bug_report.yml)
- [Suggest an improvement](https://github.com/maxisanchezp/ms-terminal/issues/new?template=feature_request.yml)

## License

MS Terminal is distributed under the MIT License. See [LICENSE](LICENSE).

## Contributing

For a high-level description of the codebase, see [Project overview](docs/project-overview.md).
