//! Stands in for the Copilot CLI: `sepulkit-test-copilot <folder of Copilot> <session> <more sessions>`.
//!
//! It begins a session, or goes on with one that's there, and has that open for as long as there's a file called
//! `hold` in Copilot's folder. If there are more, its agent starts the same program with those.

use std::{env, fs, io, path::PathBuf, process::Command, thread, time::Duration};

use serde_json::json;

fn main() -> io::Result<()> {
    let mut arguments = env::args().skip(1);
    let home = PathBuf::from(arguments.next().expect("a folder"));
    let name = arguments.next().expect("a session");
    let folder = home.join("session-state").join(&name);
    let is_new = !folder.exists();
    fs::create_dir_all(&folder)?;
    let process = std::process::id();
    let lock = folder.join(format!("inuse.{process}.lock"));
    fs::write(&lock, format!("{process}\n"))?;
    if is_new {
        let (now, place) = (jiff::Timestamp::now(), env::current_dir()?);
        let about = format!(
            "id: {name}\ncwd: {}\nclient_name: github/cli\ncreated_at: {now:.3}\n",
            place.display()
        );
        fs::write(folder.join("workspace.yaml"), about)?;
        let prompt = json!({
            "type": "user.message",
            "data": { "content": "Hi", "attachments": [] },
            "id": name,
            "timestamp": format!("{now:.3}"),
            "parentId": null,
        });
        fs::write(folder.join("events.jsonl"), format!("{prompt}\n"))?;
    }

    let others: Vec<String> = arguments.collect();
    if !others.is_empty() {
        let mut other = Command::new(env::current_exe()?);
        other.arg(&home).args(others);
        other.env("COPILOT_AGENT_SESSION_ID", &name).status()?;
    }
    while home.join("hold").exists() {
        thread::sleep(Duration::from_millis(10));
    }
    fs::remove_file(lock)
}
