# Kedge design

Status: pre-alpha. This describes what v1 should be, not what exists.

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
| Model access | Official Copilot SDK in a separate process, used only to get the endpoint and short-lived credentials | Supported source of access. A crash in the closed-source runtime can't take Kedge down |
| UI | One Rust codebase on GPUI, compiled per platform | GPU-drawn, no browser engine, Apache-2.0 |
| Extensions | TypeScript, compiled inside the app, run in QuickJS in a separate process | Users need no toolchain, reloads are quick, the UI can't freeze |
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
- **Extension code runs only in the extension process.** The host can kill and restart it without losing a session.
- **A small supervisor** starts the host and swaps versions. It runs outside the host and outside any shell command, so an agent can update the app it's running in.
- **The loop is a pure state machine:** events in, actions out. Tests replay it with a fake model, a fake clock and injected failures.

## Rules the code must keep

1. **Save before acting.** A prompt is saved before it's acknowledged, a tool call before it runs, and a result before it's shown.
2. **Never re-run a command automatically.** If the host died while one was running, the model is told "outcome unknown, check before repeating".
3. **A prompt is accepted exactly once.** Clients give each prompt an ID, and the host rejects repeats in the same transaction that saves it.
4. **What was sent to the model stays frozen** within a stretch: system prompt, tools and earlier messages. This keeps the prompt cache valid, and newer Claude models reject edits.
5. **The UI thread does no blocking work** and never waits for the host or an extension.
6. **The Copilot runtime is never loaded into a Kedge process** and never shipped with Kedge. It has its own proprietary licence.

## Model access

The Copilot SDK runs the official runtime as a separate process and returns the endpoint, headers and credentials (`session.provider.getEndpoint`, marked experimental). Kedge then streams from that endpoint directly, using whichever API and transport it reports for the model, and renews credentials before they expire or when they're rejected.

Models come from the live catalogue, never from a hard-coded list. Providers and credential sources are separate interfaces, so later providers don't touch the loop. Kedge identifies itself honestly and never imitates another client.

## Agent tools

`shell`, `read`, `edit` and `write`, plus `ext`, a fixed entry point for tools that extensions add. Changing the tool list during a session would throw away the prompt cache on some models, so the list never changes.

- `edit` replaces text that must match exactly once. `edit` and `write` replace the file in one step.
- `shell` limits its output and saves the full text to a file. Stopping a command also stops everything it started, using Job Objects on Windows and the equivalent on Linux.
- Kedge also loads `AGENTS.md`, user instructions and skills. Skill contents are read only when needed.

## Context

The default budget is 200k tokens per session. When a session outgrows it, Kedge starts a fresh stretch in one go: it clears old bulky tool output first and summarises only if that isn't enough. Extension hooks can add to a request but never rewrite what was already sent.

## Extensions

Extensions can add agent tools, loop hooks, commands, panels, transcript renderers, themes and keybindings.

1. The agent saves a TypeScript file, which becomes an immutable version.
2. Kedge compiles and type-checks it, then loads it in a throwaway process and runs its tests. It has no file, network or process access except what was granted, both here and once live.
3. If it wants new privileges, the user is asked once. The approval applies only to that exact version.
4. It goes live: UI changes at once, tools and hooks at the next step of the loop. Calls already running finish on the old version.
5. If it crashes, hangs or exceeds its limits, Kedge returns to the last good version and tells the agent why.

**UI as data.** Extensions describe their UI with native building blocks (text, lists, inputs, tables, code, diffs, images) and a free-drawing surface. The app draws it, so typing and scrolling never wait for extension code. The same panels work against a remote host.

Built-in panels use the same slots and can be replaced. Approval and trust prompts can't. The native versions always remain as a safe mode.

This protects against mistakes and bad code. It doesn't contain a malicious agent, because the agent also has an unsandboxed shell.

## Handover to a new version

1. The agent builds and tests a new version in its own folder, then runs `kedge handover`. The command only records the request and returns.
2. When the step ends, the supervisor pauses the host and gives other running commands up to 60 seconds. After that the user chooses to wait or interrupt.
3. The new host opens the sessions and passes a health check. The UI restarts itself with the same window, drafts and scroll position.
4. If the check fails, the old version comes back. Storage changes only ever add, so the old version can still read everything.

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
| Key press to screen while a reply streams | p99 within 2 frames (33 ms), no gap of more than 3 frames (50 ms) in a 10-minute run |
| Switching between open sessions | p95 ≤ 50 ms |
| Opening a converted session, including an 800 MB one | p95 ≤ 150 ms |
| Opening a session that isn't converted yet | ≤ 1 s to its most recent part |
| App start to typing, host already running | p95 ≤ 500 ms |
| Delay Kedge adds before a request leaves | p95 ≤ 20 ms |
| Typical panel extension from save to live | p95 ≤ 2 s |
| Controls usable after a host restart or network return | p95 ≤ 2 s |
| Idle memory of UI, host and extension process | ≤ 250 MB, with Copilot runtime and GPU memory reported separately |
| Accepted prompts lost or run twice | 0 in 10,000 runs with injected failures |

## Not in v1

Other model providers, other import sources, OS sandbox, direct connections without a private network, MCP, sub-agents, mobile app, worktree management and signed installers.

The OS sandbox comes first after v1. Until then, the check for irreversible commands is a seat belt, not a security boundary: a script can get around it.

## Phases

0. **Foundation** and the go/no-go tests in [gates.md](gates.md).
1. **Core without a UI:** storage, loop, tools, provider, protocol host and a small command-line client.
2. **Desktop app.**
3. **Extensions, import and remote control,** in parallel.
4. **Hardening:** handover, installer, soak runs, security tests and docs.
