# Kedge

A native, open-source agent harness that can extend itself while it runs.

> **Status: pre-alpha.** There is nothing to install yet. The riskiest assumptions have been [tested](docs/gates.md), and the core is being built.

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

You need [rustup](https://rustup.rs), which installs the right Rust version by itself. On Windows you also need the Visual Studio C++ build tools with a Windows SDK.

```sh
cargo build
cargo test
```

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT), at your option.

Unless you state otherwise, any contribution you intentionally submit for inclusion in Kedge is dual licensed as above, without any additional terms or conditions. There is no contributor agreement.
