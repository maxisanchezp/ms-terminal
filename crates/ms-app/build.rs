//! Windows takes the icon of the Start menu entry, the taskbar and Explorer
//! from resources inside the executable. GPUI loads icon number 1 for windows.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let icon = "../../assets/branding/ms-terminal.ico";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={icon}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo"));
    // The resource compiler reads backslashes as escapes.
    let icon = manifest.join(icon).display().to_string().replace('\\', "/");
    let part = |name| env::var(name).expect("set by Cargo");
    let version = part("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH"),
    );
    let script = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
{{
  BLOCK "StringFileInfo"
  {{
    BLOCK "040904B0"
    {{
      VALUE "FileDescription", "MS Terminal"
      VALUE "ProductName", "MS Terminal"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    }}
  }}
  BLOCK "VarFileInfo"
  {{
    VALUE "Translation", 0x409, 1200
  }}
}}
"#
    );
    let path = out.join("ms-terminal.rc");
    fs::write(&path, script).expect("write the resource script");
    embed_resource::compile(path, embed_resource::NONE)
        .manifest_required()
        .expect("compile the Windows resources");
}
