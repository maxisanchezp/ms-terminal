# MS Terminal

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/branding/ms-terminal-wordmark-dark.svg">
  <img alt="MS Terminal" width="285" src="assets/branding/ms-terminal-wordmark-light.svg">
</picture>

MS Terminal is an open-source terminal emulator and lightweight code editor built in Rust. It brings shell sessions, project files, and Git changes into one workspace.

## Download and install

Download packages for Linux, macOS, and Windows from [GitHub Releases](https://github.com/maxisanchezp/ms-terminal/releases). Each release includes a `SHA256SUMS` file.

### Linux

#### Debian and Ubuntu

Download the [`.deb` for x64](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-linux-amd64.deb) and install it from your downloads folder.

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

Download the [Linux tarball for x64](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-linux-x86_64.tar.gz), extract it, and run `usr/bin/ms-terminal` from the extracted folder.

### macOS

1. Download the ZIP for [Apple Silicon](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-macos-arm64.zip) or [Intel](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-macos-x86_64.zip).
2. Unzip it, move `MS Terminal.app` to **Applications**, and open it from Finder.
3. If Gatekeeper blocks the first launch, verify the download and follow [Apple's first-launch instructions](https://support.apple.com/en-us/102445).

### Windows x64

- **Installer.** Download and run the [Windows x64 installer](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-windows-x86_64-setup.exe).
- **Portable ZIP.** Download the [Windows x64 ZIP](https://github.com/maxisanchezp/ms-terminal/releases/download/v0.1.4/ms-terminal-windows-x86_64.zip), extract it, and run `ms-terminal.exe`. If Windows reports a missing runtime, install the [Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe).

## Update MS Terminal

MS Terminal looks for a newer release on GitHub once a day and tells you when there is one. Open **Settings → Updates**, or pick **Check for Updates** in the command palette, to look now or to turn the automatic check off. The request goes to GitHub's public API and carries no information about you beyond what any download does.

- **Windows installer.** **Update Now** downloads the installer, checks its SHA-256 and starts it. MS Terminal asks about unsaved files and closes.
- **Debian, Ubuntu and Arch.** **Update Now** writes the command in a new tab; press Enter and type your password, then reopen MS Terminal.
- **Portable ZIP, Linux tarball and macOS.** The page links to the download. Close MS Terminal and replace your copy with it.

To update by hand, use the same installation method as before:

- **Debian and Ubuntu.** Download the new `.deb` from [GitHub Releases](https://github.com/maxisanchezp/ms-terminal/releases) and run `sudo apt install ./ms-terminal-linux-amd64.deb`.
- **Arch.** In the existing repository checkout, run `git pull --ff-only`, then run `makepkg -si` from `packaging/aur/ms-terminal-bin`.
- **macOS.** Download the new ZIP and replace `MS Terminal.app` in **Applications**.
- **Windows.** Download the new installer and run it again. If you use the portable ZIP, extract the new build into a fresh folder.
- **Linux tarball.** Download the new archive and extract it into a fresh folder.

### Update the Linux app launcher from source

From the repository root, fetch the latest changes on `main` and rebuild the installed app.

```sh
git switch main
git pull --ff-only origin main
./scripts/install-launcher
```

Close MS Terminal and reopen it from your application menu to use the new build. To compile without updating the launcher, run `cargo build --release --locked -p ms-app --bin ms-terminal`. The binary is at `target/release/ms-terminal` by default.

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

## Working with files

Drop files on a terminal to type their paths. Pasting copied files does the same, and pasting a copied picture saves it and types its path, which Claude Code and Codex attach as an image. The paste shortcut is `Ctrl+Shift+V`; on Windows, `Ctrl+V` also works for files and pictures. Saved pictures are deleted after a day, the next time you paste one.

## SSH

Run `ssh` in a tab, or pick **Connect via SSH** in the command palette, and the Explorer shows the server's files. It follows the folder of the remote shell (bash, zsh and fish).

On Linux and macOS the Explorer shares the terminal's connection. Windows OpenSSH cannot share one, so there the Explorer opens its own: with a key or `ssh-agent` this needs nothing; otherwise press **Sign In** in the Explorer and type the password or passphrase. On Windows, typing `ssh` is picked up in PowerShell tabs.

## Notifications

When something finishes in a terminal tab you are not looking at, MS Terminal marks the tab and sends a system notification; clicking it brings you to the tab. It notifies when:

- a command that ran for 10 seconds or more ends (bash, zsh, fish and Windows PowerShell);
- a program sends a notification (`OSC 9` or `OSC 777`) or rings the bell;
- a program reports that it finished or needs input through the Program Status Protocol (`OSC 7501`).

Claude Code reports its status by itself on Linux and macOS. On Windows the system console answers its query before the terminal can, so use **Settings → Notifications → Claude Code notifications → Set up** once. It adds two hooks to Claude Code's `settings.json` that only act inside MS Terminal. Codex notifies through the bell or `OSC 9` when its tab is unfocused, without configuration.

Each notification plays the system's notification sound. Under **Settings → Notifications** you can turn off the sound, everything, or each kind (long commands, the bell, messages from programs), and change how long a command must run.

| Shortcut | Action |
| --- | --- |
| `Ctrl+P` | Find a file under the directory shown at the bottom of the picker. Opening it selects it in the explorer. |
| `Ctrl+Shift+O` | Reopen the most recently closed editor file. Repeat to step back through this window’s history. |
| `Ctrl+/` | Toggle comments on the current line or selected lines in the editor. |
| `Ctrl+Shift+T` | Open a new terminal. |

Hover over an editor tab, explorer entry, file picker result, search file header or Git file name to see its full path.

The picker follows the active terminal directory. From an editor, it uses the project directory. If the file is outside that directory or the directory is your home or filesystem root, the picker starts in the file’s parent folder.

The editor detects languages by filename, extension and script interpreter. Supported formats include JSX, TSX, Vue, Svelte, Astro, C#, Java, Kotlin, Swift, Python, Go, Rust, SQL and GraphQL. Configuration files include Dockerfiles, Makefiles, CMake, Terraform, YAML, TOML, JSONC, INI, Git ignore files and systemd units. Some formats share a parser, including `.env` with properties files and JSONC with JSON5. Unknown formats open as plain text.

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

### Publish new downloads for Linux, macOS, and Windows

Pushing to `main` updates the source. Pushing a version tag starts the [release workflow](.github/workflows/release.yml), which builds, tests, and publishes the platform packages and `SHA256SUMS` on GitHub.

Start from an up-to-date `main`. For example, to prepare `v0.1.3`, set the package versions in `crates/*/Cargo.toml` and `pkgver` in `packaging/linux/PKGBUILD` to `0.1.3`. Update the version in the README download links as part of the release commit. Run Cargo once without `--locked` to refresh `Cargo.lock`, then test and push the commit and tag.

```sh
cargo check --workspace
cargo test --workspace --locked
git add Cargo.lock crates/*/Cargo.toml packaging/linux/PKGBUILD README.md
git commit -m "chore(release): bump version to 0.1.3"
git tag -a v0.1.3 -m "MS Terminal v0.1.3"
git push --atomic origin main v0.1.3
```

Check the workflow and confirm the release after it finishes.

```sh
gh run list --workflow release.yml --branch v0.1.3
gh release view v0.1.3
```

Once the Linux tarball is published, update `pkgver` and reset `pkgrel` to `1` in `packaging/aur/ms-terminal-bin/PKGBUILD`. Run the following commands on Arch from the repository root.

```sh
cd packaging/aur/ms-terminal-bin
makepkg -g
```

Replace the recipe's `sha256sums` array with the generated values and confirm that the tarball hash matches the release's `SHA256SUMS`. Regenerate the package metadata and verify the recipe before committing both files to `main`.

```sh
makepkg --printsrcinfo > .SRCINFO
makepkg --verifysource
```
