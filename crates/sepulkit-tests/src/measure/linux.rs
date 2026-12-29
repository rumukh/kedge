use std::{fs, io, path::PathBuf, time::Duration};

use rustix::process::{getpid, set_child_subreaper};

use super::Used;

pub fn used(process: u32) -> io::Result<Used> {
    let folder = PathBuf::from(format!("/proc/{process}"));
    let stat = fs::read_to_string(folder.join("stat"))?;
    // The name of the program comes second and can have anything in it, so count from its closing
    // bracket.
    let fields = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
    let fields: Vec<&str> = fields.split(' ').collect();
    let field = |at: usize| -> u64 { fields.get(at).and_then(|it| it.parse().ok()).unwrap_or(0) };
    let ticks = field(11) + field(12);
    let per_second = rustix::param::clock_ticks_per_second().max(1);
    let status = fs::read_to_string(folder.join("status"))?;
    let kilobytes = |name: &str| number_after(&status, name).unwrap_or(0) << 10;
    let written = fs::read_to_string(folder.join("io")).ok();
    Ok(Used {
        memory: kilobytes("RssAnon:") + kilobytes("VmSwap:"),
        handles: fs::read_dir(folder.join("fd"))
            .ok()
            .map(|files| files.count() as u64),
        threads: number_after(&status, "Threads:").unwrap_or(0),
        cpu: Duration::from_millis(ticks * 1_000 / per_second),
        written: written.and_then(|it| number_after(&it, "write_bytes:")),
    })
}

/// The number in the line that starts with this name.
fn number_after(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines().filter_map(|line| line.strip_prefix(name));
    lines.next()?.split_whitespace().next()?.parse().ok()
}

pub fn adopt_orphans() {
    set_child_subreaper(Some(getpid())).expect("every process may do this");
}
