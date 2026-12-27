# Kedge design

Status: pre-alpha. This describes what v1 should be, not what exists. It includes what the [go/no-go tests](gates.md) taught us.

## Goal

A native agent harness that can extend itself while it runs, including its own UI. v1 is done when Kedge can be developed day to day from inside Kedge.

## Priorities

1. **Reliability.** An accepted prompt or a saved result is never lost.
2. **Latency.** The UI never waits for the network, the disk, an agent or an extension.
3. Everything else.

## Decisions

| Topic | Choice | Why |
|---|---|---|
| Agent loop | Our own, in Rust | Full control. The app can change its own core |
| Model access | Official Copilot runtime in a separate process, used only to sign in and to get the endpoint and the user's GitHub token | A crash in the closed-source runtime can't take Kedge down. It needs a setting GitHub doesn't document, see [Model access](#model-access) |
| UI | One Rust codebase on GPUI and gpui-kit, compiled per platform | GPU-drawn, no browser engine, Apache-2.0 |
| Extensions | TypeScript, checked and compiled inside the app, run in QuickJS, one process per extension | Users need no toolchain, reloads are quick, the UI can't freeze |
| Protocol | Agent Host Protocol (AHP) 1.1, local and remote | Open standard with other clients |
| Storage | One SQLite file per session, large content stored separately by hash | Proven crash safety. Damage stays inside one session |
| Permissions | Runs without asking in trusted folders, asks for irreversible commands | Fits unattended work |
| Self-extension | Goes live after automatic checks, asks only for new privileges | Extending the app should feel instant |
| Platforms for v1 | Windows desktop and headless Linux host. macOS and Linux desktops are untested previews | What can be tested today |
| Licence | MIT OR Apache-2.0, no contributor agreement, no telemetry | Simple and open |

## Processes

```
 This machine                                        Another machine
+---------------------+   AHP over a local pipe     +----------------------+
| kedge (desktop UI)  |--------------+              | kedge-host           |
| draws, takes input  |              |              | (same program, no UI)|
+---------+-----------+              v              +----------+-----------+
          |                 +------------------+               ^
          |                 | kedge-host       |               |
          |                 | sessions, loop,  |               |
          |                 | tools, storage   |               |
          |                 +--+-----+------+--+               |
          |                    |     |      |                  |
          |       extension <--+     |      +--> Copilot runtime
          |       process            v                         |
          |                    shell commands                  |
          +---------------- AHP over WebSocket ----------------+
```

- **The UI is only a client.** It uses the same protocol for this machine and for others. Closing or crashing it never stops an agent.
- **The host owns** sessions, the agent loop, tools and storage. There is one host per user per machine.
- **Extension code runs only in its own process,** one per extension. The host can kill and restart it without losing a session.
- **A small supervisor** starts the host and swaps versions. It runs outside the host and outside any shell command, so an agent can update the app it's running in.
- **The loop is a pure state machine:** events in, actions out. Tests replay it with a fake model, a fake clock and injected failures.

## Crates

| Crate | What it does |
|---|---|
| `kedge-core` | Types that all parts share, and the agent loop. No I/O |
| `kedge-store` | Sessions and large content on disk |
| `kedge-models` | Copilot sign-in, the model catalogue and the three model APIs |
| `kedge-tools` | The agent tools and the check for irreversible commands |
| `kedge-host` | The host program: runs the loop and serves clients over AHP |
| `kedge-cli` | A small command-line client |

The desktop app, the extension processes and the supervisor get their own crates later.

## Rules the code must keep

1. **Save before acting.** A prompt is saved before it's acknowledged, a tool call before it runs, and a result before it's shown.
2. **Never re-run a command automatically.** If the host died while one was running, the model is told "outcome unknown, check before repeating".
3. **A prompt is accepted exactly once.** Clients give each prompt an ID, and the host rejects repeats in the same transaction that saves it.
4. **What was sent to the model stays frozen** within a stretch: system prompt, tools and earlier messages. This keeps the prompt cache valid. If anything before it changes, the newest Claude models also lose their earlier thinking, without an error.
5. **The UI thread does no blocking work** and never waits for the host or an extension.
6. **The Copilot runtime is never loaded into a Kedge process** and never shipped with Kedge. It has its own proprietary licence. Kedge only starts `copilot-runtime`, never the `copilot` program, which would pass Kedge off as the official CLI.
7. **The GitHub token stays in memory.** It never goes into a log, a file, an error message or an extension.

## Model access

Kedge starts the official runtime as a separate process, asks it for the endpoint, headers and token of a model (`session.provider.getEndpoint`), and stops it again. It then streams from that endpoint directly, using the API reported for the model.

**Two facts the owner has accepted:**

- The call is experimental and only works with `COPILOT_ALLOW_GET_PROVIDER_ENDPOINT=true`, which GitHub doesn't document. If GitHub removes it, Kedge needs its own GitHub sign-in.
- Kedge gets the user's normal GitHub token. It stays valid until it's revoked or unused for a year, and it opens more than the models.

**How it works:**

- **APIs.** Claude uses `/v1/messages`, GPT, Grok and MAI use `/responses`, Gemini uses `/chat/completions`. All stream over HTTP. WebSocket for GPT saves about 0.1 s per request and comes later.
- **History.** Each reply is kept exactly as it came and sent back like that to every model with the same API. Models with another API get only the text and the tool calls.
- **Refused token.** Kedge asks the runtime once more, then asks the user to sign in.
- **Runtime.** Each Kedge release pins one version. It's downloaded from GitHub on first use, checked against a known hash and started with its telemetry turned off.
- **Machines without a keyring,** such as a headless server. The runtime saves the token as plain text there and can't sign out. It gets its own folder, which Kedge deletes on sign-out.

Models come from the live catalogue, never from a hard-coded list. Providers and credential sources are separate interfaces, so later providers don't touch the loop. Kedge identifies itself honestly and never imitates another client.

## Agent tools

`shell`, `read`, `edit` and `write`, plus `ext`, a fixed entry point for tools that extensions add. Changing the tool list during a session would throw away the prompt cache on some models, so the list never changes.

- `edit` replaces text that must match exactly once. `edit` and `write` replace the file in one step.
- `shell` runs each command in a new process: PowerShell on Windows, bash everywhere else. The folder and the environment variables carry over to the next command. The model gets a limited part of the output, and a file gets all of it.
- When a command ends or is stopped, so is everything it started, even if Kedge itself is killed. Windows uses Job Objects for this, and Linux a small guardian process. Out of reach is what other services start on request, such as scheduled tasks, containers and WSL. On macOS, a process that leaves the group of its command gets away, too.
- Programs from the Microsoft Store leave a Job Object, and PowerShell and Python often come from there. Kedge looks for them every second and when a command ends, recognises them by their parents, and puts them into jobs of their own. One that was started less than two seconds before Kedge itself is killed may stay. To see whether Windows is done with starting one, and whether a process that has lost its parent is one of them, Kedge reads a little of that process's memory. Virus scanners watch for that. Defender with everything switched on didn't mind in two days of test runs, and it finds nothing in the programs. Other scanners weren't tested. If one forbids it, the two seconds become ten, and a program whose parent was gone within a second may stay, too.
- PowerShell takes about half a second to start, and several seconds on a busy PC. So two of them are kept ready while an agent works, and one that a command waits for goes ahead of other programs. Each still runs only one command.
- Kedge also loads `AGENTS.md`, user instructions and skills. Skill contents are read only when needed.

**Irreversible commands.** In a trusted folder everything runs without asking, except for what can't be undone: force-pushes, deletes outside the project, publishing and deploying, deleting things on servers, and changes to Kedge's own permissions or to the user's instructions and skills. The check takes a command apart like its shell would, and follows it with its folder and variables through pipes, loops, functions and nested shells, also on other computers. If a script is too long for that, it leads to a question. What only running the command would tell doesn't lead to a question. Neither do temporary folders, nor replacing a file outside the project that's less than a day old, because that's mostly the agent's own work. Of 25,647 commands that agents had really run, 1.4% would have led to a question.

In other folders, everything except reading needs approval.

## Context

The default budget is 200k tokens per session. When a session outgrows it, Kedge starts a fresh stretch in one go: it clears old bulky tool output first and summarises only if that isn't enough. Extension hooks can add to a request but never rewrite what was already sent.

## Extensions

Extensions can add agent tools, loop hooks, commands, panels, transcript renderers, themes and keybindings.

1. The agent saves a TypeScript file, which becomes an immutable version.
2. Kedge type-checks and compiles it in a contained process, then loads it in a throwaway process and runs its tests. It has no file, network or process access except what was granted, both here and once live.
3. If it wants new privileges, the user is asked once. The approval applies only to that exact version.
4. It goes live: UI changes at once, tools and hooks at the next step of the loop. Calls already running finish on the old version.
5. If it crashes, hangs or exceeds its limits, Kedge returns to the last good version and the state from before the swap. It tells the agent why, and the user that their last clicks were undone.

`tsrs` checks and compiles the TypeScript. Microsoft's compiler is the fallback, and tests compare the two. Limits count CPU time, so that a busy machine doesn't stop good extensions, and the drawing time of a panel. Large changes are drawn in steps.

**UI as data.** Extensions describe their UI with native building blocks (text, lists, inputs, tables, code, diffs, images) and a free-drawing surface. The app draws it, so typing and scrolling never wait for extension code. The same panels work against a remote host.

Built-in panels use the same slots and can be replaced. Approval and trust prompts can't. The native versions always remain as a safe mode.

This protects against mistakes and bad code. It doesn't contain a malicious agent, because the agent also has an unsandboxed shell.

## Handover to a new version

1. The agent builds and tests a new version in its own folder, then runs `kedge handover`. The command only records the request and returns.
2. The supervisor starts the new version on standby while the old one keeps working. A version that can't start is dropped here.
3. When the step ends, the host starts nothing new and gives running commands up to 60 seconds. After that the user chooses to wait or interrupt. If nobody answers, the other sessions carry on, and Kedge tries again when the command has ended.
4. The new host opens the sessions with unfinished work and passes a health check. The UI restarts itself with the same window, drafts and scroll position.
5. If the new version fails, the old one comes back. That also happens later, if it fails three times within ten minutes.

- **Storage changes only ever add,** so the old version can still read everything. New storage features stay unused until the new version has proven itself.
- **Slow isn't stuck.** The host answers the supervisor from a thread of its own and says what its main loop is doing. Simple pings killed healthy hosts on a busy machine.
- **One damaged session file isn't a broken version.** It's set aside, and everything else opens.
- **The supervisor needs someone to start it.** That's the client on a desktop, and a system service on a headless machine.

## Desktop app

The typing test showed what GPUI needs on Windows to stay fast:

- Ask Windows for a paint after every change. GPUI alone can stop showing frames while keys arrive ([gpui#126](https://github.com/zed-industries/gpui/issues/126)).
- Run the UI process above normal priority.
- Update the transcript about once per screen refresh, split long replies into several rows and reuse rows that didn't change.
- Put extension panels next to the transcript, not around it.

## Importing Copilot sessions

Kedge reads sessions from the Copilot desktop app and CLI. The originals are only ever read. Importing makes a copy, and importing again adds only new events. Sessions are listed immediately and converted in the background. Opening one that isn't converted yet shows its most recent part first.

Real histories branch, contain unfinished tool calls and embed images, so the importer must handle all three.

## Remote control

- Pairing uses a one-time code. Each device then has its own key, set to full control or view only, which can be revoked.
- AHP doesn't cover host restarts, duplicate requests, device permissions or efficient loading of huge histories. Kedge adds these as clearly named protocol extensions.
- Network listening is off by default, always needs a key and rejects browser pages.
- v1 connects over a private network such as Tailscale or a LAN. LAN traffic is encrypted with a key pinned during pairing.

## Speed budgets

Measured with release builds on a 60 Hz display.

| Budget | Target |
|---|---|
| Key press to screen while a reply streams | p99 within 2 frames (33 ms) is the goal, 3 frames (50 ms) the limit |
| Gaps between frames | None of more than 3 frames (50 ms) in a 10-minute run |
| Switching between open sessions | p95 ≤ 50 ms |
| Opening a converted session, including an 800 MB one | p95 ≤ 150 ms |
| Opening a session that isn't converted yet | ≤ 1 s to its most recent part |
| App start to typing, host already running | p95 ≤ 500 ms. At risk: in the test, the window alone took 630 ms on a busy machine |
| Delay Kedge adds before a request leaves | p95 ≤ 20 ms |
| Typical panel extension from save to live | p95 ≤ 2 s |
| Controls usable after a host restart or network return | p95 ≤ 2 s |
| Idle memory of UI, host and extension process | ≤ 250 MB, with Copilot runtime and GPU memory reported separately |
| Accepted prompts lost or run twice | 0 in 10,000 runs with injected failures |

## Not in v1

Other model providers, other import sources, OS sandbox, direct connections without a private network, MCP, sub-agents, mobile app, worktree management and signed installers.

The OS sandbox comes first after v1. Until then, the check for irreversible commands is a seat belt, not a security boundary: a script can get around it.

## Phases

0. **Foundation** and the go/no-go tests in [gates.md](gates.md). Done.
1. **Core without a UI:** storage, loop, tools, provider, protocol host and a small command-line client.
2. **Desktop app.**
3. **Extensions, import and remote control,** in parallel.
4. **Hardening:** handover, installer, soak runs, security tests and docs.
