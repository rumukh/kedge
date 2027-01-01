//! A small drive of its own. That needs the rights of an administrator, and on somebody's desk, it could
//! open a window. So it only happens on GitHub's machines.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

pub struct Drive {
    folder: TempDir,
}

impl Drive {
    /// `None` if this is somebody's computer.
    pub fn new(megabytes: usize) -> Option<Self> {
        env::var("CI").ok().filter(|it| !it.is_empty())?;
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("drive")).unwrap();
        mount(folder.path(), megabytes);
        Some(Self { folder })
    }

    /// Where the drive is.
    pub fn path(&self) -> PathBuf {
        self.folder.path().join("drive")
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        unmount(self.folder.path());
    }
}

#[cfg(target_os = "linux")]
fn mount(folder: &Path, megabytes: usize) {
    use std::os::unix::fs::MetadataExt;
    let about = fs::metadata(folder).unwrap();
    let (user, group) = (about.uid(), about.gid());
    let options = format!("size={megabytes}m,uid={user},gid={group},mode=700");
    let mount = ["-n", "mount", "-t", "tmpfs", "-o", &options, "tmpfs"];
    run("sudo", &mount, &[&folder.join("drive")]);
}

#[cfg(target_os = "linux")]
fn unmount(folder: &Path) {
    run("sudo", &["-n", "umount", "-l"], &[&folder.join("drive")]);
}

#[cfg(target_os = "macos")]
fn mount(folder: &Path, megabytes: usize) {
    let (image, size) = (folder.join("image.dmg"), format!("{megabytes}m"));
    let create = [
        "create", "-quiet", "-size", &size, "-fs", "HFS+", "-volname", "a",
    ];
    run("hdiutil", &create, &[&image]);
    let attach = [
        "attach",
        "-quiet",
        "-nobrowse",
        "-owners",
        "on",
        "-mountpoint",
    ];
    run("hdiutil", &attach, &[&folder.join("drive"), &image]);
}

#[cfg(target_os = "macos")]
fn unmount(folder: &Path) {
    let detach = ["detach", "-quiet", "-force"];
    run("hdiutil", &detach, &[&folder.join("drive")]);
}

#[cfg(windows)]
fn mount(folder: &Path, megabytes: usize) {
    let (image, drive) = (folder.join("image.vhdx"), folder.join("drive"));
    let script = format!(
        "create vdisk file=\"{}\" maximum={megabytes} type=expandable\nattach vdisk\n\
         create partition primary\nformat fs=ntfs quick\nassign mount=\"{}\"\n",
        image.display(),
        drive.display()
    );
    run_diskpart(folder, &script);
}

#[cfg(windows)]
fn unmount(folder: &Path) {
    let image = folder.join("image.vhdx");
    // Sometimes, Windows has already done that.
    let script = format!(
        "select vdisk file=\"{}\"\ndetach vdisk noerr\n",
        image.display()
    );
    run_diskpart(folder, &script);
}

#[cfg(windows)]
fn run_diskpart(folder: &Path, script: &str) {
    let file = folder.join("script.txt");
    fs::write(&file, script).unwrap();
    run("diskpart", &["/s"], &[&file]);
}

fn run(program: &str, arguments: &[&str], paths: &[&Path]) {
    let done = Command::new(program).args(arguments).args(paths).output();
    let done = done.unwrap();
    let said = String::from_utf8_lossy(&done.stdout) + String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{program} {arguments:?}: {said}");
}
