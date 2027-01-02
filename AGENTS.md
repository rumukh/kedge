# Working on Sepulkit

Read [docs/design.md](docs/design.md) first. [docs/gates.md](docs/gates.md) lists the go/no-go tests.

## Commands

- Format: `cargo fmt --all`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings`
- Test: `cargo test --workspace`
- Licences and advisories: `cargo deny --target <target> check`, once for each target in `deny.toml`
- Debugger: set `CARGO_PROFILE_DEV_DEBUG=full` to see the values of variables. Otherwise builds don't have them, because their folders would be twice as large.
- `crates/sepulkit-builder` is a workspace of its own. After a change to it or to `crates/sepulkit-extensions/api`, run all of these there, too.
- The app for Android: [docs/android.md](docs/android.md)
- Use it: `sepulkit handover`. The Sepulkit that you may be running in changes to this code. Read the skill `change-sepulkit` before that.
- Publish it for everybody: read the skill `release-sepulkit`. It has scripts for the rehearsal, for waiting for GitHub, and for what has failed there.

If `cargo` isn't found on Windows, prepend `$env:USERPROFILE\.cargo\bin` to `PATH` in the same command.

## Rules

- **Licences.** Only permissive dependencies, as listed in `deny.toml`. Don't read, copy or adapt source code from GPL, AGPL or source-available projects. That includes Waku, Crush and the GPL crates in the Zed repository, such as `editor`. GPUI and gpui-kit are Apache-2.0 and fine to read.
- **Private data.** This repo is public. Never commit real session logs, credentials, account names or machine-specific paths. Test data is synthetic. Never print a credential, not even part of one.
- **Copilot runtime.** Always a separate process. Never load or link it into a Sepulkit process, and never add it to the repo or a release.
- **UI thread.** No file, process, network or database work, and no waiting for the host or an extension.
- **The user's desktop is in use.** Tests never open a window on it, take the focus, or read or change the real clipboard. Look at rendered pictures instead, on a virtual display or in CI. If something needs the real screen, ask first.
- **Other people's processes.** Whatever ends a process only does that to one that it has started itself, known by its number and start time, never by its name. Experiments that kill programs run in CI. On Windows, killing one that's just starting the PowerShell from the Store can end all others of that kind, also those of the user.
- **Save before acting,** and never re-run a command automatically. See "Rules the code must keep" in the design.
- **Unsafe code** is denied by default. Allow it only in small platform modules, with a comment on why it's sound.
- **Experiments** live in `spikes/<name>` as their own Cargo workspace, so their dependencies stay out of the product.
