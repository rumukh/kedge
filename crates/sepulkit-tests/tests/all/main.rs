//! Tests of the whole of Sepulkit. Every test starts a real host, see `rig`.

mod allow_all;
mod android;
mod asking;
mod automations;
mod autostart;
mod background;
mod beyond;
mod boards;
mod browser;
mod chain;
mod changes;
mod chats;
mod choices;
mod cli;
mod cli_automations;
mod companies;
mod connections;
#[allow(dead_code)]
#[path = "../../../sepulkit-import/tests/import/copilot.rs"]
mod copilot;
mod extension_commands;
mod extension_kills;
mod extensions;
mod find;
mod imports;
mod keys;
mod kills;
mod leaks;
#[cfg(windows)]
#[path = "../../../sepulkit-supervisor/tests/support/lists.rs"]
mod lists;
mod lockout;
#[cfg(windows)]
mod locks;
#[cfg(target_os = "linux")]
mod network;
mod notices;
mod outbox;
mod outcome;
mod pair;
mod phone;
#[path = "../../../sepulkit-extensions/tests/all/programs.rs"]
mod programs;
mod published;
mod raw;
mod real;
mod releases;
mod remote;
mod rig;
mod said;
mod saved;
mod servers;
#[cfg(unix)]
mod service;
mod sessions;
#[path = "../../../sepulkit-cli/src/web/page/tests/site.rs"]
mod site;
mod sources;
mod speed;
mod terminal;
mod undo;
mod updates;
mod versions;
mod web;
