//! How this copy was installed, which decides how it can be updated, and the
//! steps that do it.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest as _, Sha256};

use super::release::Asset;

const RELEASES_API: &str =
    "https://api.github.com/repos/maxisanchezp/ms-terminal/releases?per_page=20";
/// For Arch, whose package is built from the recipe in the repository. Run
/// through bash so that it works from any shell.
const ARCH_COMMAND: &str = "bash -c 'cd \"$(mktemp -d)\" && \
     git clone --depth 1 https://github.com/maxisanchezp/ms-terminal.git . && \
     cd packaging/aur/ms-terminal-bin && makepkg -si'";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInstaller,
    WindowsPortable,
    Debian,
    Arch,
    /// The tarball or a build from source.
    Linux,
    MacOs,
}

impl InstallKind {
    pub fn detect() -> Self {
        let program = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .unwrap_or_default();
        if cfg!(target_os = "windows") {
            // Only the installer leaves its uninstaller beside the program.
            if program.with_file_name("uninstall.exe").is_file() {
                Self::WindowsInstaller
            } else {
                Self::WindowsPortable
            }
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            linux_kind(&program, Path::new("/var/lib"))
        }
    }

    /// The download for this kind of copy.
    pub fn asset_name(self) -> Option<&'static str> {
        match self {
            Self::WindowsInstaller => Some("ms-terminal-windows-x86_64-setup.exe"),
            Self::WindowsPortable => Some("ms-terminal-windows-x86_64.zip"),
            Self::Debian => Some("ms-terminal-linux-amd64.deb"),
            Self::Arch => None,
            Self::Linux => Some("ms-terminal-linux-x86_64.tar.gz"),
            Self::MacOs if cfg!(target_arch = "aarch64") => Some("ms-terminal-macos-arm64.zip"),
            Self::MacOs => Some("ms-terminal-macos-x86_64.zip"),
        }
    }

    /// Whether the app can carry the update through itself.
    pub fn installs(self) -> bool {
        matches!(self, Self::WindowsInstaller | Self::Debian | Self::Arch)
    }

    pub fn instructions(self) -> &'static str {
        match self {
            Self::WindowsInstaller => {
                "Update Now downloads the installer, checks it and starts it. Windows asks \
                 for permission, and MS Terminal closes so it can be replaced."
            }
            Self::WindowsPortable => {
                "This is the portable copy. Download the new ZIP, close MS Terminal and \
                 extract it into a new folder."
            }
            Self::Debian => {
                "Update Now downloads the package, checks it and writes the install command \
                 in a new tab. Press Enter, type your password, then reopen MS Terminal."
            }
            Self::Arch => {
                "Update Now writes the commands that build the new package in a new tab. \
                 Press Enter, then reopen MS Terminal."
            }
            Self::Linux => {
                "Download the new tarball and extract it into a new folder. If you built \
                 from source, run git pull and ./scripts/install-launcher instead."
            }
            Self::MacOs => {
                "Download the new ZIP, close MS Terminal and replace MS Terminal.app in \
                 Applications."
            }
        }
    }
}

/// `database` holds the package managers' records.
fn linux_kind(program: &Path, database: &Path) -> InstallKind {
    if program != Path::new("/usr/bin/ms-terminal") || !cfg!(target_arch = "x86_64") {
        return InstallKind::Linux;
    }
    if database.join("dpkg/info/ms-terminal.list").is_file() {
        return InstallKind::Debian;
    }
    let owned_by_pacman = std::fs::read_dir(database.join("pacman/local"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("ms-terminal-"))
        });
    if owned_by_pacman {
        InstallKind::Arch
    } else {
        InstallKind::Linux
    }
}

fn curl() -> Command {
    let mut command = Command::new("curl");
    // `-q` first: a user's .curlrc must not change these requests.
    command.args([
        "-q",
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
    ]);
    command.args(["-A", "ms-terminal"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let output = command.output().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "curl was not found".to_owned(),
        _ => error.to_string(),
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let said = String::from_utf8_lossy(&output.stderr);
    Err(match said.trim() {
        "" => "The request to GitHub failed".to_owned(),
        said => said.to_owned(),
    })
}

/// GitHub's list of releases. Blocks.
pub fn fetch_releases() -> Result<String, String> {
    let mut command = curl();
    command.args([
        "--max-time",
        "30",
        "-H",
        "Accept: application/vnd.github+json",
    ]);
    let listing = run(command.arg(RELEASES_API))?;
    String::from_utf8(listing).map_err(|_| "GitHub sent text that is not UTF-8".to_owned())
}

/// A downloaded file whose contents matched the release. On Windows it stays
/// open so that nothing can replace it before it runs.
pub struct Download {
    pub path: PathBuf,
    _held: File,
}

/// Download `asset` into a new folder and check it. Blocks.
pub fn download(asset: &Asset) -> Result<Download, String> {
    let expected = asset
        .sha256
        .as_deref()
        .ok_or("The release has no checksum for this file, so it was not downloaded")?;
    let path = new_folder()
        .map_err(|error| format!("Could not create a folder for the download: {error}"))?
        .join(&asset.name);
    let mut command = curl();
    command.args(["--max-time", "600", "-o"]).arg(&path);
    run(command.arg(&asset.url))?;
    checked(path, expected)
}

fn checked(path: PathBuf, expected: &str) -> Result<Download, String> {
    let failed = |error: io::Error| format!("Could not read the download: {error}");
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(&path).map_err(failed)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(failed)?;
    let found: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if found != expected {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err("The download does not match the release, so it was deleted".into());
    }
    Ok(Download { path, _held: file })
}

/// A folder of our own in the temporary directory.
fn new_folder() -> io::Result<PathBuf> {
    use std::hash::BuildHasher as _;
    let random = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    let folder = std::env::temp_dir().join(format!("ms-terminal-update-{random:016x}"));
    std::fs::create_dir(&folder)?;
    Ok(folder)
}

/// The command typed into a new tab to finish the update.
pub fn terminal_command(kind: InstallKind, download: Option<&Path>) -> Option<String> {
    match kind {
        InstallKind::Arch => Some(ARCH_COMMAND.to_owned()),
        InstallKind::Debian => {
            let path = download?.to_str()?.replace('\'', "'\\''");
            Some(format!("sudo apt install '{path}'"))
        }
        _ => None,
    }
}

/// Start the Windows installer, which asks for permission itself.
#[cfg(windows)]
pub fn start_installer(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain(Some(0)).collect() };
    let file = wide(path.as_os_str());
    // SAFETY: both strings are NUL-terminated and outlive the call.
    let started = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open".as_ref()).as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values up to 32 are errors.
    if started as usize > 32 {
        Ok(())
    } else {
        Err("The installer was not started".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn linux_packages_are_told_apart_by_their_records() {
        let database = tempfile::tempdir().unwrap();
        let installed = Path::new("/usr/bin/ms-terminal");
        let kind = |program: &Path| linux_kind(program, database.path());
        assert_eq!(kind(installed), InstallKind::Linux);
        std::fs::create_dir_all(database.path().join("pacman/local/ms-terminal-bin-0.1.2-1"))
            .unwrap();
        assert_eq!(kind(installed), InstallKind::Arch);
        std::fs::create_dir_all(database.path().join("dpkg/info")).unwrap();
        std::fs::write(database.path().join("dpkg/info/ms-terminal.list"), "").unwrap();
        assert_eq!(kind(installed), InstallKind::Debian);
        assert_eq!(kind(Path::new("/home/ana/ms-terminal")), InstallKind::Linux);
    }

    #[test]
    fn a_download_that_does_not_match_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("setup.exe");
        std::fs::write(&path, b"abc").unwrap();
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let good = checked(path.clone(), ABC).unwrap();
        // Held open: Windows refuses to overwrite it.
        #[cfg(windows)]
        assert!(std::fs::write(&path, b"other").is_err());
        drop(good);
        assert!(checked(path.clone(), "00").is_err());
        assert!(!path.exists());
    }

    #[test]
    fn linux_commands_are_quoted() {
        let command = |path: &str| terminal_command(InstallKind::Debian, Some(Path::new(path)));
        assert_eq!(
            command("/tmp/a b/x.deb").unwrap(),
            "sudo apt install '/tmp/a b/x.deb'"
        );
        assert_eq!(
            command("/tmp/it's/x.deb").unwrap(),
            r"sudo apt install '/tmp/it'\''s/x.deb'"
        );
        assert!(
            terminal_command(InstallKind::Arch, None)
                .unwrap()
                .contains("makepkg -si")
        );
        assert_eq!(terminal_command(InstallKind::MacOs, None), None);
    }
}
