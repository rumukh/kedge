//! Gives the programs Sepulkit's picture and name, which Windows shows in menus and in the taskbar.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../sepulkit-desktop/assets/sepulkit.ico");
    #[cfg(windows)]
    windows::describe();
}

#[cfg(windows)]
mod windows {
    use std::{env, fs, path::Path};

    pub fn describe() {
        let variable = |name: &str| env::var(name).unwrap();
        let version = variable("CARGO_PKG_VERSION");
        let folder = variable("CARGO_MANIFEST_DIR");
        let icon = Path::new(&folder).join("../sepulkit-desktop/assets/sepulkit.ico");
        let icon = icon.to_str().unwrap().replace('\\', "/");
        let description = format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Sepulkit"
      VALUE "ProductName", "Sepulkit"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        );
        let file = Path::new(&variable("OUT_DIR")).join("launcher.rc");
        fs::write(&file, description).unwrap();
        let made = embed_resource::compile(file, embed_resource::NONE);
        made.manifest_optional().unwrap();
    }
}
