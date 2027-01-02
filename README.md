# Sepulkit

A native, open-source agent harness that can extend itself while it runs.

<!-- crates/sepulkit-tests/tests/desktop/demo.rs says how to record this again. -->
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/pictures/demo-still.png">
  <source media="(prefers-color-scheme: dark)" srcset="docs/pictures/demo-dark.webp">
  <img src="docs/pictures/demo-light.webp" width="868" alt="An agent runs the 240 tests of a small shop, which takes minutes. Meanwhile, somebody asks for a panel with a small square for each test, and it's there without a restart. The panel's next version is all red and hangs, and a few seconds later, the one before is back by itself. The tests went on all the time, and in the end, all of them have passed.">
</picture>

<sub>The app, the agent (GPT-6 Luna) and its extension are real. The tea shop is made up, and a script does the typing. All of it took almost four minutes. Where you'd only wait, time runs faster or is cut, as the clock shows.</sub>

> **Status: pre-alpha.** The desktop app works on Windows, with previews for Linux and macOS, and the command line works everywhere. It's new, so expect rough edges, and tell us about them in the [issues](https://github.com/rumukh/sepulkit/issues).

The name comes from the [sepulki](https://en.wikipedia.org/wiki/Sepulka) in Stanisław Lem's *The Star Diaries*. The encyclopedia there only says *see Sepulkaria*, which says *see Sepuling*, which says *see Sepulka*. An app that builds itself seemed to belong in that circle.

## What it is

- **Native and fast.** One Rust codebase, drawn on the GPU with [GPUI](https://github.com/zed-industries/gpui). No Electron and no browser engine.
- **Self-extending.** The agent can add tools, panels, commands and themes to the running app. Broken extensions roll back on their own.
- **Reliable.** Agents run in a background host that saves every step before acting on it. Closing or crashing the window doesn't stop them.
- **Remote.** The desktop app and your phone can control sessions on your other machines over the open [Agent Host Protocol](https://microsoft.github.io/agent-host-protocol/).
- **Small.** Four agent tools: shell, read, edit and write.

It uses the models of GitHub Copilot, and with a key of your own also those of Anthropic and OpenRouter. It can import sessions from the Copilot app and CLI. Others come later.

The full design is in [docs/design.md](docs/design.md).

Sepulkit is an independent project. It isn't affiliated with or endorsed by GitHub or Microsoft.

## Getting it

**Windows 10 and 11:** run [the installer](https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-windows-x86_64-setup.exe). It needs no administrator, and adds Sepulkit to the Start menu and `sepulkit` to your terminals. It isn't signed yet, so Windows asks whether you want to run it: *More info*, then *Run anyway*.

**Linux,** for agents on a computer without a screen. [docs/server.md](docs/server.md) says how it goes on.

```sh
curl -fsSLO https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-linux-x86_64.tar.gz
tar -xzf sepulkit-linux-x86_64.tar.gz
./sepulkit-linux-x86_64/sepulkit install
```

**Android 10 and later,** to see and answer your agents from your phone: [the app](https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-android.apk). [docs/android.md](docs/android.md) says how to pair it with a computer.

- **A later release** comes with `sepulkit update`, or with a button in the settings of the window. Your agents go on in it. Sepulkit only looks for one when you ask it to. For another device, it's `sepulkit --on NAME update`, or the button next to it under "Other devices".
- **Back** to the last version, it's `sepulkit versions back` in any terminal, even if the window doesn't open any more.
- **After a restart of Windows,** nothing of Sepulkit runs until you open it. With "Start with Windows" in the settings, or `sepulkit autostart on`, it works in the background once you've signed in. Then your agents go on, and your phone reaches the computer.
- **To remove Sepulkit,** use the list of apps in the settings of Windows, or `sepulkit uninstall`. Your sessions and settings stay, unless you want them to go.
- **To see that a file really comes from here,** run `gh attestation verify FILE --repo rumukh/sepulkit`. Each release also has the SHA-256 of all its files.

### From the code

You need [rustup](https://rustup.rs), which installs the right Rust version by itself. On Windows you also need the Visual Studio C++ build tools with a Windows SDK. On Debian and Ubuntu, the desktop app needs `libfontconfig-dev` and `libxkbcommon-x11-dev`, and a driver for Vulkan to run.

```sh
git clone https://github.com/rumukh/sepulkit
cd sepulkit
cargo run --profile handover --locked -p sepulkit-cli -- handover
```

This builds everything and installs it for you alone, in `%LOCALAPPDATA%\Sepulkit` or `~/.local/share/sepulkit`. The programs in the folder `bin` there always start the version that counts, such as `sepulkit-desktop.exe`. After a change to the code, `sepulkit handover` changes the running Sepulkit to it, and agents can do that themselves.

The tests are `cargo test`. They also build what extensions need, and download [ripgrep](https://github.com/BurntSushi/ripgrep) once, which Sepulkit ships. [AGENTS.md](AGENTS.md) has everything else for whoever works on Sepulkit.

## The desktop app

It's made for Windows. On Linux and macOS, it's a preview that nobody has worked with yet, and you only get it [from the code](#from-the-code), with `handover --desktop`. Your agents work in a program of their own, so they go on when you close the window.

- **Your Copilot sessions are already in the list,** and you can go on with them. Sepulkit makes a copy of each that you open, and never changes Copilot's files.
- **Two things are up to you,** because they cost something while you do nothing: copying all of Copilot's sessions at once, which needs disk space, and keeping long conversations ready while you're away, which takes a few credits but saves many more when you come back. The first start asks for both and says what they cost. Until you answer, both are off. The settings (**Ctrl+,**) have them, too.
- **Ctrl+N** starts a session, **Ctrl+T** a chat without a folder, for whatever isn't about a project, **Ctrl+K** finds one by its title or by what was said in it, **Ctrl+F** finds a text in the open one, and **F1** shows all commands and their shortcuts.
- **What an agent has started** is below its own session in the list. If you don't need some of that any more, select it with **Ctrl** or **Shift** and a click, and delete or archive all of it at once.
- **Your other devices:** **Ctrl+Shift+D** pairs them with this one. Then their sessions are in the same list, **Ctrl+K** also finds what was said there, and **Ctrl+Shift+N** starts one there.
- **While an agent works,** Enter gives it your prompt before its next step, and Alt+Enter after it's done. Escape, twice, stops it.
- **Images** are in the conversation: yours, and those that an agent has made or shows in its answer. A click shows one large, and from there you can copy it, save it or open it in another program.
- **Recordings:** if you add one, such as a song or a voice, the agent can hear it, if its model can. Of Copilot's models, that's GPT-6.3 Astra for now. All others can ask that one. You hear each recording in the conversation with a click: yours, and those that an agent has made or shows in its answer.
- **Models of other companies:** the settings (**Ctrl+,**) take a key of your own for Anthropic or OpenRouter, on this computer or on another of your devices. The list of models then says whose each one is, what its tokens cost, and whether your conversation would go to somebody else.
- **Trust:** Sepulkit asks for each new folder whether the agent may work there without asking. Even then, it asks before things that can't be undone.
- **Allow all:** if you're tired of saying yes, **Alt+A** or the button in a question lets the agent do everything in this session without asking, also what can't be undone. If an automation has started it, that's for all of its runs. The settings have a switch for all sessions. As long as it's on, the line below the prompt says so, and a click there changes it.
- **What has come of it:** each turn ends with a line such as "2 files changed +31 −6 · then `cargo test` passed". A click shows every change, every check, and what has changed since then, also by others. It only says what Sepulkit really knows. In a folder without Git, that's the agent's own edits and the checks.
- **Taking something back:** in that list, "Take back" next to a change or a file undoes what the agent has done there. What was there before stays, and so does what you've changed since. "Put back" brings it back.
- **Deleted files come back:** if an agent deletes or replaces a file that nobody has anywhere else, Sepulkit saves it for 14 days. Ask the agent to bring it back, or run `sepulkit saved`.
- **Extensions:** ask an agent for what you miss, such as "Add a panel with all TODO comments", "Draw CSV in your answers as a chart", "Give Sepulkit a dark green theme" or "Add the MCP server of Microsoft Learn". It's there a moment later, without a restart. **Ctrl+Shift+E** shows all of them, with their versions and a way back.
- **Automations** are prompts that start by themselves. Tell an agent what should happen, and when, such as "Look at the new issues every weekday at 9". If it repeats, you're asked once. **Ctrl+Shift+R** shows all of them, on all your devices: when each comes next, what its last run has found, and what it has cost. There you can also run, pause, change and remove them.
- **Closing it is safe.** Drafts, sessions and your place in them are there again the next time.

## The command line

`sepulkit` can do everything with sessions that the app can.

```sh
sepulkit                          # talk to an agent in this folder
sepulkit new "Fix the tests"      # start a session, print the answer
sepulkit prompt last "And now?"   # go on with it
sepulkit chat "How do I …?"       # ask something that isn't about a project
sepulkit changes last             # what it has changed, and which tests passed
sepulkit list                     # also has the sessions of GitHub Copilot
sepulkit find "rate limit"        # in which of them something was said, and when
sepulkit web "What's new in Go?"  # search the web, or print a page as text
sepulkit ask --attach a.ogg "…"   # ask a model about a recording, an image or a text
sepulkit automation               # what starts by itself, and what has come of it
sepulkit source add anthropic     # use models of another company, with a key of your own
sepulkit pair                     # let another device work with the sessions here
sepulkit --on server list         # do the same with the sessions on another device
sepulkit --help
```

- **The agents run in the background,** in `sepulkit-host`. They go on when `sepulkit` ends, and also when the host was restarted.
- **Scripts** get JSON with `--json` and can tell from the exit code how it ended. With `--id`, a command can be repeated and the prompt still runs only once.
- **Sessions of the Copilot app and CLI** are there, too, and you can go on with them. Sepulkit makes a copy of each that you open, and never changes Copilot's files.
- **What costs something is up to you:** copying all of Copilot's sessions, and keeping long conversations ready while you're away. The first time that you talk to an agent, `sepulkit` asks for both, one after the other, or you just write your prompt. `sepulkit settings` shows what they cost and changes them. Until you say yes, both are off.
- **On other devices:** `sepulkit pair` shows a command to run on your PC or laptop, and a code to enter there. From then on, each command there also works with `--on NAME`, and `sepulkit find --everywhere` looks for what was said on all of them at once. The first time, Windows asks whether others may connect to Sepulkit. Everything is encrypted. If the network is down, what you've asked for waits, and then happens once. [docs/server.md](docs/server.md) explains how to have your agents on a server.
- **Signing in** isn't necessary if you use the Copilot CLI or the GitHub CLI. Otherwise `sepulkit sign-in` shows a code to enter on any device.
- **Models of other companies:** `sepulkit source add anthropic` or `openrouter` asks for a key that you've made there. Then their models are in every list, next to those of Copilot or instead of them, and the window has them, too. You pay that company for what you use, so say there what the key may cost at most. `sepulkit source` shows what you have, `sepulkit models` says what their tokens cost, and with `--all`, it has all the models of OpenRouter. An agent stays with the company that you've chosen for it, and asks before it uses another one. Nobody gets the key back from Sepulkit, and if a command prints it, neither you nor the agent sees it.
- **Trust:** an agent asks before it changes anything, until you say `sepulkit trust` in the folder. Then it only asks before things that can't be undone, and it follows the project's own instructions, such as `AGENTS.md` or `CLAUDE.md`. That also counts for an agent that's already at work.
- **Allow all:** if you're tired of saying yes, `sepulkit --allow-all` or `/allow-all` lets the agent do everything in this session without asking, also what can't be undone. `sepulkit allow-all on` does that for all sessions, with the name of an automation for all of its runs, and `off` takes it back. No agent can switch it on.
- **What has come of it:** `sepulkit changes SESSION` says what the last turn has changed, which tests, lints and builds have run, and what has changed since then. `--diff` shows the changes themselves, and `--all` those of the whole session. `--undo FILE` takes back what the agent has changed in it. What was there before stays, and so does what you've changed since. `--redo FILE` puts it back. With `FILE:LINE`, both are only about the change with this line. Agents use all of this, too, for example to look through the work of another one.
- **Deleted files come back:** if an agent deletes or replaces a file that nobody has anywhere else, Sepulkit saves it for 14 days. `sepulkit saved` lists all of that, and `sepulkit saved --restore ID` brings it back.
- **Chats** have an empty folder of their own, in which their agent may do everything without asking. It's deleted together with the chat, and `sepulkit delete` says before that what's in there. If one turns into work on a project, `sepulkit move SESSION FOLDER` takes it there.
- **Extensions:** ask an agent for what you miss, such as "Add a panel with all TODO comments". It's there a moment later, and it stays. While you talk to an agent, `/panel` shows one, `/extensions` all of them, and `/back` returns to an earlier version. `sepulkit extension --help` has everything else.
- **Automations:** tell an agent what you want, such as "Look at the new issues every weekday at 9" or "Go on as soon as the build is through". It sets that up with `sepulkit automation`, and asks you first if it repeats. A command can look first, so nothing costs anything as long as there's nothing to do. Each has a limit for a day, 200 credits unless you change it. If a model costs dollars, each of them counts as 100 credits. An agent with nothing to report doesn't disturb you.
- **Servers and long jobs** go on in the background when an agent starts them, also after it's done or was stopped, and while Sepulkit changes to another version. So does a command that takes longer than expected, as long as it's still at work. The window and the phone show them above the prompt, with what they print and a button that stops them. `sepulkit running` lists those of all sessions, and with `--stop ID`, it ends one. What .NET, Gradle, Kotlin and Bazel leave running so that the next build is fast stays, too, until nobody has built anything for a while or the session is over.
- **Images:** `sepulkit show` names each one in a conversation, and `sepulkit image` saves it as a file.
- **Files go along** with `--attach`, in `new`, `prompt` and `ask`. `ask` only answers one question: there's no session afterwards, and the model has no tools.
- **Outputs:** `sepulkit output SESSION` prints the last call and everything that it has returned to the agent. With `--list`, it shows all calls and their IDs, and with an ID, it prints that one. With `--call`, it's only the call, such as a long command that you want to have as a file. `sepulkit said SESSION` lists everything that somebody has told it, and with an ID, it prints that word for word.
- **The web:** `sepulkit web "What's new in Go?"` lists what GitHub's search finds, and `sepulkit web https://go.dev/blog` prints a page as Markdown. No sign-in, no cookie and nothing else about you goes to a site. Copilot Free doesn't have the search, and with other plans, you may have to [switch it on](https://github.com/settings/copilot/features) first.
- **A browser for agents:** an agent can try out what it has built, or use a page for you. It clicks and types there, and shows you pictures. It takes your Chrome or Edge, but without a window and without anything of yours: no sign-in and no history. That needs [Node.js](https://nodejs.org) 20 or later, and the first time, it downloads [Playwright](https://playwright.dev) (4 MB). Just say "Try it out in a browser". If a site wants you to sign in, a window opens in which you do that yourself. The sign-in is gone when the agent's browser closes, unless you want to keep it. `sepulkit browser` shows what the agent can do there.
- **Agents can use `sepulkit`, too.** They search the web, look up what isn't in their conversation any more, or start another agent that checks their work with fresh eyes. It then has a session of its own, which `sepulkit list` shows below this one. With `-r`, `sepulkit delete` and `sepulkit archive` also take everything below a session. For an agent, `sepulkit --help` has a page about that. What only you may decide, such as approving something, it refuses.
- **Questions:** in a terminal, `sepulkit` asks you. Everywhere else, it prints what the agent wants to do and the command that allows it. `sepulkit question SESSION` shows all of it, however long it is.

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT), at your option.

Unless you state otherwise, any contribution you intentionally submit for inclusion in Sepulkit is dual licensed as above, without any additional terms or conditions. There is no contributor agreement.
