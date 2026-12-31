//! Gives the program its picture and its name, which Windows shows in the taskbar, in the Task
//! Manager and in notifications.
//!
//! `sepulkit.ico` has the picture of `sepulkit.svg` in all sizes. In the smallest ones, the lines are
//! thicker and the tips of the anchor are missing.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/sepulkit.ico");
    #[cfg(windows)]
    windows::describe();
}

#[cfg(windows)]
mod windows {
    use std::{env, fs, path::Path};

    pub fn describe() {
        let variable = |name: &str| env::var(name).unwrap();
        let version = variable("CARGO_PKG_VERSION");
        let part = |name: &str| variable(&format!("CARGO_PKG_VERSION_{name}"));
        let numbers = [part("MAJOR"), part("MINOR"), part("PATCH"), "0".into()].join(",");
        let icon = Path::new(&variable("CARGO_MANIFEST_DIR")).join("assets/sepulkit.ico");
        let icon = icon.to_str().unwrap().replace('\\', "/");
        let description = format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Sepulkit"
      VALUE "ProductName", "Sepulkit"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "sepulkit-desktop.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        );
        let file = Path::new(&variable("OUT_DIR")).join("sepulkit.rc");
        fs::write(&file, description).unwrap();
        let made = embed_resource::compile_for(file, ["sepulkit-desktop"], embed_resource::NONE);
        made.manifest_optional().unwrap();
    }
}
