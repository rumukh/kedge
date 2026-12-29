use std::{env, error::Error, path::PathBuf};

/// Where the examples keep the Copilot runtime and a sign-in of Sepulkit's own: in `SEPULKIT_FOLDER`,
/// or else in a folder for local data.
pub fn folder() -> Result<PathBuf, Box<dyn Error>> {
    if let Some(folder) = env::var_os("SEPULKIT_FOLDER") {
        return Ok(folder.into());
    }
    let data = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env::home_dir().map(|home| home.join(".local/share"))
    };
    Ok(data
        .ok_or("there's no home folder")?
        .join("sepulkit/copilot"))
}
