# Kedge and the Agent Host Protocol

The host speaks [AHP](https://microsoft.github.io/agent-host-protocol/) 1.1, and also 1.0 and 0.9 with older clients. `kedge`, the desktop app and every other client use the same protocol.

## Connections

| Connection | Who can use it |
|---|---|
| Named pipe (Windows) or Unix socket | Programs of the current user. Both sides check who the other one is. Every message is a line of JSON |
| WebSocket | Programs on this machine that have the key. Off by default |

**To turn on the WebSocket,** put `{ "websocket_port": 4242 }` into `settings.json` in Kedge's folder and restart the host. The key is in `websocket-key` next to it. Clients send it as `Authorization: Bearer <key>`. The host only listens on 127.0.0.1 and refuses every request that comes from a web page.

The key stays the same until you delete its file. On a computer that several people use, keep the WebSocket off: while your host isn't running, someone else could listen on its port, and a client that connects then would tell them the key.

Kedge's folder is `%LOCALAPPDATA%\Kedge` on Windows, `~/.local/share/kedge` on Linux and `~/Library/Application Support/Kedge` on macOS. `KEDGE_FOLDER` and `KEDGE_PIPE` move it, for example for tests. Kedge creates its folder so that only you can open it. If you choose one that exists already, make sure that this is true for it, too. On Linux and macOS, the host doesn't start otherwise.

## What Kedge adds

Everything has a name that starts with `x-kedge`, or is under `kedge` in a `_meta` object. Clients that don't know it can still use all the rest.

| Addition | Why AHP isn't enough |
|---|---|
| Who the host is, in the results of `initialize` and `reconnect` | Nothing says that a host was restarted, and that the reply it was writing is gone |
| How many turns a client wants and which host it knew, in `reconnect` | A restarted host would send whole chats, with thousands of turns. And it can't know what the client has missed |
| `x-kedge/dispatchAction` | `dispatchAction` has no answer, so after a lost connection nobody knows whether a prompt arrived. This one can be repeated until there is an answer, and still counts once |
| `x-kedge/useModel` | AHP has a model for each message, but none for an agent that's already working |
| `x-kedge/moveSession` | AHP only lets clients change folders if a session can have several. All clients then get its `session/workingDirectoryReplaced` |
| `x-kedge/import` | Kedge looks for [sessions of GitHub Copilot](design.md#importing-copilot-sessions) by itself. With this, a client can ask for it, and hears what couldn't be read |
| The channel `x-kedge-extensions://`, and one for each open panel that starts with `x-kedge-panel:/` | [Extensions](#extensions): which there are, what they show, and what the user does with them |
| The channel `x-kedge-host://` | Signing in, trusted folders, the model for new sessions, and how many sessions are still being imported |
| Details of sessions, prompts, calls, notifications and costs | Whether a folder is trusted, where a session comes from and whether its model or folder is gone, whether a command was lost, what a notification is about, and what a turn costs |

`crates/kedge-link/src/extension.rs` has the details, and `crates/kedge-link/src/client.rs` is a client that uses them.

### Extensions

The code of [extensions](design.md#extensions) only runs in the host. Clients draw what they get and send back what the user has done, so the same extension works on every device.

| Channel, action or request | What it does |
|---|---|
| `x-kedge-extensions://`, `x-kedge/extensionsChanged` | All extensions with their commands, panels, themes and problems. After each change, the whole list comes again |
| `x-kedge/extensionSuggested` | An agent wants to show a panel or a theme to the user. It's an action without a place in the state, so a client that connects later doesn't get it |
| `x-kedge-panel:/{extension}/{panel}/{session}`, `x-kedge/panelChanged` | A panel for a session, as a tree of building blocks. It's only drawn while a client has subscribed to it. After each change, the whole tree comes again |
| `x-kedge/showRows` | Which rows of a list the user can see. Without this, a list has its first 100 |
| `x-kedge/panelEvent` | A click, a changed field, something that was sent, or the wish to see what's new. Whatever has changed in the panel arrives before the answer |
| `x-kedge/runCommand`, `x-kedge/render` | A command of an extension, and a block of code that one can draw |
| `x-kedge/publishExtension`, `x-kedge/changeExtension`, `x-kedge/setSecret` | What `kedge extension` does: adding a version, going back, switching on and off, removing, and entering a secret |
| `x-kedge/extensionVersions`, `x-kedge/extensionSource`, `x-kedge/extensionLog` | Everything about one of them |

- **Requests that change something have an ID** and happen once, also if a client repeats them after a lost connection. That ends with the host: if it was restarted in the meantime, nobody knows, and the client has to say so instead of asking again.
- **A question about privileges is a tool call like any other** that waits for approval. `question` in its details has each privilege with the author's reason, and what they add up to. For a new version of an extension, it also says what's different, with a diff of the code. Clients that don't know it show the same as text. Names that the author has chosen are between backticks there, because a folder could be called like a sentence of Kedge.
- **Something needs a yes first?** Then the answer to `x-kedge/panelEvent` and `x-kedge/runCommand` is an error, and its `data` has the question and the version that asks it. Once the user has said yes, the client sends the same again with a new ID and that in `confirmed`. If there's another version or another question by then, the user is asked once more.
- **A prompt from an extension** has the origin `tool`, and its details say which one it was. Notes of extensions for the agent and news about extensions are system notifications of their own kinds.

`crates/kedge-link/src/extensions.rs` has the types.

## What works differently

- **A model has up to two settings** in its `configSchema`: `thinkingLevel`, and `contextTier` if it costs more in a long conversation. The state of a session always has the current values. A choice that says nothing about `contextTier` leaves it as it is, also with another model.
- **A turn has the ID of its prompt.** Sending the same prompt again with the same ID changes nothing, and another text with that ID is an error. Only `chat/pendingMessageSet` changes a waiting prompt.
- **Everything arrives in the order in which it happened,** over all channels. So the number of the last action that a client has got is enough to continue after a lost connection.
- **A prompt that can't be saved,** for example because the disk is full, isn't refused, because it runs as soon as it's saved. The answer comes then. If that takes more than ten seconds, the client gets an error that says so. Until it's saved, the session takes nothing new, except a wish to stop, and the activity of the chat says why.
- **If something crashes** while a client waits for its answer, the host closes the connection instead of guessing. The client comes back and asks again.
- **`fetchTurns` wants the newest cursor** that the client has got. With an older one, there would be a hole, so it's a conflict.
- **`customizations`** has the folders with instructions and skills. If one is disabled, the user doesn't trust it. If one is degraded, something in it can't be used, and the message says why.
- **A steering message ends the running turn** after its current step and starts the next one, which goes on with the same work. AHP can only call the first one complete. So its last part is a system notification that says so, with the kind `steered`. Whoever waits for the end of the work should then wait for the next turn, as `kedge` does.
- **If the agent isn't working, a steering message starts a turn at once.** AHP says to keep it until there's another turn. But then a message that arrives a moment after the end of a turn would wait until the user writes something else.
- **A session has one chat with its agent.** Its title is always "Chat", because AHP has no action that changes the title of a chat. The session has the real title.
- **Imported sessions can have more chats,** which can only be read. Their names have `/x-kedge-branch/` in them. Some sessions have hundreds, so the list of sessions leaves them out. The state of the session has them.
- **An imported session may not be complete yet** when somebody opens it. Then `import.isComing` is set in its details, and the chat has its newest turns. Whatever a client wants gets its answer when the rest is there. Usually, nothing of what the client has changes then. If it does, for example because the last turn went on, the host sends `chat/truncated` and `chat/turnsLoaded`.
- **A turn from another program can be unfinished,** mostly because that program is still at work on it. Nothing has failed, and nobody has stopped it, but AHP can only call it cancelled. So its last part is a system notification that says so, with the kind `unfinished`. A call that was still running then has the `end` `unfinished`.
- **Large contents are left out** of the state: outputs of more than 2 KB, images and long arguments. Clients read them with `resourceRead` when somebody wants to see them.
- **A client that asks for no limit** gets up to 64 MB of a chat, and the rest in pages.
- **A reply that broke off** disappears by sending `chat/turnStarted` again, followed by everything that's still true.

## Conformance

[Microsoft's suite](https://github.com/microsoft/agent-host-protocol-samples/tree/main/tools/ahp-conformance) covers AHP 1.0. Of its 460 tests, 220 pass, 166 are skipped because they are about optional features, and 74 fail. All failures are on purpose:

| Failures | Tests | Why |
|---|---|---|
| 60 | `resources/*`, except reading | They change and watch files through the protocol. In Kedge, only agents do that, and clients read what agents have produced |
| 4 | `chats/pending-message-*` with a steering message in an idle chat | It starts a turn, see above |
| 4 | `tools/client-tools/*` | Agents only use the tools of the host. Extensions will add more |
| 3 | `chats/truncated/*` | Kedge never removes a part of a conversation |
| 3 | `chats/attachments/*` | A chat can't be attached to a prompt yet |

What the suite doesn't cover is in Kedge's own tests in `crates/kedge-tests`: the pages of AHP 1.1, the additions above, restarts of the host, and what happens when anything is killed at any moment.

**To run it,** start a host with a scripted model and an open WebSocket:

```sh
cargo build -p kedge-tests
export KEDGE_FOLDER=/tmp/kedge-conformance
mkdir -p -m 700 $KEDGE_FOLDER && echo '{ "websocket_port": 18999 }' > $KEDGE_FOLDER/settings.json
target/debug/kedge-test-host &
cd agent-host-protocol-samples/tools/ahp-conformance && npm install
export KEY="Bearer $(cat $KEDGE_FOLDER/websocket-key)"
node src/cli.ts kedge.yml --reporter cli --proposed
```

with this `kedge.yml`:

```yaml
target:
  url: ws://127.0.0.1:18999/
  headers:
    Authorization: { env: KEY }
model:
  deterministic: true
```
