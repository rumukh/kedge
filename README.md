# Kedge

A native, open-source agent harness that can extend itself while it runs.

> **Status: pre-alpha.** The desktop app works on Windows, with previews for Linux and macOS, and the command line works everywhere. There is no installer yet.

A kedge is a small anchor a boat uses to pull itself forward.

## What it will be

- **Native and fast.** One Rust codebase, drawn on the GPU with [GPUI](https://github.com/zed-industries/gpui). No Electron and no browser engine.
- **Self-extending.** The agent can add tools, panels, commands and themes to the running app. Broken extensions roll back on their own.
- **Reliable.** Agents run in a background host that saves every step before acting on it. Closing or crashing the window doesn't stop them.
- **Remote.** The desktop app can control sessions on your other machines over the open [Agent Host Protocol](https://microsoft.github.io/agent-host-protocol/).
- **Small.** Four agent tools: shell, read, edit and write.

The first version uses GitHub Copilot as its model provider and can import sessions from the Copilot app and CLI. Other providers and import sources come later.

The full design is in [docs/design.md](docs/design.md).

Kedge is an independent project. It isn't affiliated with or endorsed by GitHub or Microsoft.

## Building

You need [rustup](https://rustup.rs), which installs the right Rust version by itself. On Windows you also need the Visual Studio C++ build tools with a Windows SDK. On Debian and Ubuntu, the desktop app needs `libfontconfig-dev` and `libxkbcommon-x11-dev`, and a driver for Vulkan to run.

```sh
cargo build
cargo test
```

The program that checks and compiles extensions has a workspace of its own. `cargo test` builds it when it needs it. To build it yourself, run `cargo build` in `crates/kedge-builder`. The tests also download [ripgrep](https://github.com/BurntSushi/ripgrep) once, which Kedge ships.

## The desktop app

It's made for Windows. On Linux and macOS, it's a preview that nobody has worked with yet.

```sh
cargo build --release
target\release\kedge-desktop
```

Keep `kedge-desktop`, `kedge-host` and `kedge-engine` in the same folder, and put `kedge-builder` from `crates/kedge-builder/target/release` there, too. `cargo run --release -p kedge-package -- tools` adds ripgrep, because agents like to search with it. The app starts the host by itself, and the host goes on when you close the window, so your agents do, too.

- **Your Copilot sessions are already in the list,** and you can go on with them. Kedge makes a copy in the background and never changes Copilot's files.
- **Ctrl+N** starts a session, **Ctrl+K** finds one, and **F1** shows all commands and their keys.
- **Your other devices:** **Ctrl+Shift+D** pairs them with this one. Then their sessions are in the same list, and **Ctrl+Shift+N** starts one there.
- **While an agent works,** Enter gives it your prompt at its next step, and Alt+Enter after it's done. Escape, twice, stops it.
- **Trust:** Kedge asks for each new folder whether the agent may work there without asking. Even then, it asks before things that can't be undone.
- **Extensions:** ask an agent for what you miss, such as "Add a panel with all TODO comments", "Draw CSV as a chart" or "I'd like a dark green theme". It's there a moment later, without a restart. **Ctrl+Shift+E** shows all of them, with their versions and a way back.
- **Closing it is safe.** Drafts, sessions and your place in them are there again the next time.

## The command line

`kedge` can do everything with sessions that the app can. Put it into the same folder as the others.

```sh
kedge                          # talk to an agent in this folder
kedge new "Fix the tests"      # start a session, print the answer
kedge prompt last "And now?"   # go on with it
kedge list                     # also has the sessions of GitHub Copilot
kedge pair                     # let another device work with the sessions here
kedge --on server list         # do the same with the sessions on another device
kedge --help
```

- **The agents run in the background,** in `kedge-host`. They go on when `kedge` ends, and also when the host was restarted.
- **Scripts** get JSON with `--json` and can tell from the exit code how it ended. With `--id`, a command can be repeated and the prompt still runs only once.
- **Sessions of the Copilot app and CLI** are there, too, and you can go on with them. Kedge makes a copy in the background and never changes Copilot's files. If you don't want a copy of everything, `kedge import --help` says how to turn that off.
- **On other devices:** `kedge pair` shows a command to run on your PC or laptop, and a code to enter there. From then on, each command there also works with `--on NAME`. Everything is encrypted. If the network is down, what you've asked for waits, and then happens once. [docs/server.md](docs/server.md) explains how to have your agents on a server.
- **Signing in** isn't necessary if you use the Copilot CLI or the GitHub CLI. Otherwise `kedge sign-in` shows a code to enter on any device.
- **Trust:** an agent asks before it changes anything, until you say `kedge trust` in the folder. Then it only asks before things that can't be undone, and it follows the project's own instructions, such as `AGENTS.md`. Best do that before the first prompt.
- **Extensions:** ask an agent for what you miss, such as "Add a panel with all TODO comments". It's there a moment later, and it stays. While you talk to an agent, `/panel` shows one, `/extensions` all of them, and `/back` returns to an earlier version. `kedge extension --help` has everything else.
- **Questions:** in a terminal, `kedge` asks you. Everywhere else, it prints what the agent wants to do and the command that allows it. `kedge question SESSION` shows all of it, however long it is.

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT), at your option.

Unless you state otherwise, any contribution you intentionally submit for inclusion in Kedge is dual licensed as above, without any additional terms or conditions. There is no contributor agreement.
