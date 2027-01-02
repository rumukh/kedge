# Sepulkit and the Agent Host Protocol

The host speaks [AHP](https://microsoft.github.io/agent-host-protocol/) 1.1, and also 1.0 and 0.9 with older clients. `sepulkit`, the desktop app and every other client use the same protocol.

## Connections

| Connection | Who can use it |
|---|---|
| Named pipe (Windows) or Unix socket | Programs of the current user. Both sides check who the other one is. Every message is a line of JSON |
| TLS, on port 7373 | The user's other devices, once they're paired. Off until then, see [Remote control](design.md#remote-control). The messages are the same lines of JSON |
| WebSocket | Programs on this machine that have the key. Off by default |

**To turn on the WebSocket,** put `{ "websocket_port": 4242 }` into `settings.json` in Sepulkit's folder and restart the host. The key is in `websocket-key` next to it. Clients send it as `Authorization: Bearer <key>`, or as `tkn` or `key` in the address: `ws://127.0.0.1:4242?tkn=<key>`. The host only listens on 127.0.0.1 and refuses every request that comes from a web page. VS Code's own window is one as well, but it comes from the installation, and no website can claim that.

**VS Code** can work with Sepulkit's sessions in its Agents window (`code --agents`). It connects by itself with these settings:

```json
"chat.remoteAgentHosts": [
    { "address": "127.0.0.1:4242", "name": "Sepulkit", "connectionToken": "<key>" }
],
"chat.agentHost.allowSignedOutWhenUsable": true
```

Without the last one, it insists on its own sign-in to GitHub. That was tried with VS Code 1.143. When its terminal panel is open, it asks every host for a terminal and shows an error, because Sepulkit has none. AHP can't say so in advance.

The key stays the same until you delete its file. On a computer that several people use, keep the WebSocket off: while your host isn't running, someone else could listen on its port, and a client that connects then would tell them the key.

Sepulkit's folder is `%LOCALAPPDATA%\Sepulkit` on Windows, `~/.local/share/sepulkit` on Linux and `~/Library/Application Support/Sepulkit` on macOS. `SEPULKIT_FOLDER` and `SEPULKIT_PIPE` move it, for example for tests. A Sepulkit that's installed somewhere else finds its folder by itself. Sepulkit creates its folder so that only you can open it. If you choose one that exists already, make sure that this is true for it, too. On Linux and macOS, the host doesn't start otherwise.

## What Sepulkit adds

Everything has a name that starts with `x-sepulkit`, or is under `sepulkit` in a `_meta` object. Clients that don't know it can still use all the rest.

| Addition | Why AHP isn't enough |
|---|---|
| Who the host is, in the results of `initialize` and `reconnect` | Nothing says that a host was restarted, and that the reply it was writing is gone |
| What the client may do there, the user's home folder and how paths look, in the same place | AHP has no rights, and it says the rest only to new clients, not to one that comes back |
| How many turns a client wants and which host it knew, in `reconnect` | A restarted host would send whole chats, with thousands of turns. And it can't know what the client has missed |
| `x-sepulkit/dispatchAction` | `dispatchAction` has no answer, so after a lost connection nobody knows whether a prompt arrived. This one can be repeated until there is an answer, and still counts once |
| `undecided` and `asked` in the message of a `chat/pendingMessageSet` | Mostly, people just send a prompt and don't say when the agent should get it. That depends on what the agent does when it arrives, and only the host knows that. So with `undecided`, it decides: before the agent's next step, or after this turn if that belongs to an automation. `asked` is the ID of the call that needed the user's permission when they wrote this. If it still does, the prompt takes the place of their answer, also in a run. An older host goes by `kind` |
| `x-sepulkit/useModel` | AHP has a model for each message, but none for an agent that's already working. It also says whether another agent wants that, because then, it says nothing about [new sessions](design.md#other-sources-beside-copilot) |
| `x-sepulkit/moveSession` | AHP only lets clients change folders if a session can have several. All clients then get its `session/workingDirectoryReplaced`. Without a folder, it's a [chat](design.md#chats) from then on |
| `x-sepulkit/goesAlong` | What would be deleted together with these sessions, because it's in the folders of chats: where that is, the names of the latest files, and how many there are. It changes nothing. AHP doesn't know anything like that, and the user should hear it before. Whoever deletes the sessions then names these folders in the `_meta` of `disposeSession`, as `withFolders`. All others stay, unless they're empty |
| Whether some sessions are still missing, in the answer to `listSessions` | Sepulkit doesn't wait long for its first look for sessions of GitHub Copilot, and AHP can't say that a list isn't complete yet. The rest arrives as `root/sessionAdded` |
| `x-sepulkit/allowAll` | Whether [nothing asks the user](design.md#agent-tools) before a call any more, in a session or in all of them. The details of a session only have what the user has said about it. If there's nothing, it goes by the state of the host. A new session that an agent wants gets the same as the one of that agent. If it's the answer to a question, the request says to which one, and the host refuses it as soon as that isn't open any more. If an automation has a new session for each run, there's one choice for all of them. The details of these sessions say so, and the request can also be about the automation itself. `forAllRuns` means that the client has told the user that it's for all runs. Without it, for example from an older client, it only counts for the run of that session. If an automation only runs once, that's where clients find what counts once it has begun, and the details of the automation say which session that is |
| `x-sepulkit/choose` | Whether the host may do [what costs something](design.md#what-costs-something-needs-a-yes) by itself: copy all sessions of GitHub Copilot, and keep conversations in the model's cache. What the user has said so far, and what it would cost, is in the state of the host |
| `x-sepulkit/import` | Sepulkit looks for [sessions of GitHub Copilot](design.md#importing-copilot-sessions) by itself. With this, a client can ask for it, and hears what couldn't be read |
| `x-sepulkit/giveWork`, and in `createSession` which agent wants the session | An agent can start others or send them prompts, and those can do the same. Its host has to say yes first, and says what else to do if [that has gone too far](design.md#agents-that-give-work-to-each-other). The session then says who has started it, and AHP only has an origin for those of automations. The host also has to know it because [an agent can't vouch](design.md#what-an-agent-knows-first) for the instructions in the folder that it has chosen. A prompt from an agent has AHP's origin `agent`, because every other one counts as a word from the user. If the agent works for an automation, the prompt also says for which run, because that has to pay for it. It also says in which session the user has asked for it, because that one says what everybody has used for it. And the request says from which of the agent's calls it comes, because whoever has set that going [has to answer for it](design.md#in-the-background), and whether the other agent is on another device. The answer also says where the agent's model is from, because what it starts [stays there](design.md#other-sources-beside-copilot) |
| `x-sepulkit/findFiles` | The files for `@` in a prompt. AHP's `completions` can't say that there's more to come |
| `x-sepulkit/findText` | [What was said](design.md#finding-what-was-said) in all conversations, or in one. For each session, the answer has the newest places and how many there are. Each place has the text around the words, who has said it and when, and its chat and turn, so that a client can go there. AHP has no search. The answer comes within a moment, and says if the host hasn't read everything yet. Then a client asks again, as long as the user wants to know. Each host puts its sessions into the same order, so a client can join those of several ones |
| `x-sepulkit/addFile` | A file from the user's device for an agent on another one. With `resourceWrite`, a client would have to know a good place for it, and a large file would hold up everything else |
| `x-sepulkit/findCalls` | A call by the end of its ID, or all calls of a chat in pages, the latest first, each with the addresses of its arguments and its output. In AHP, a client only knows the calls of the turns that it has loaded, and a session can have thousands of turns |
| `x-sepulkit/findPrompts` | [Everything that somebody has told the agent of a chat](design.md#what-the-user-has-said), word for word as it got that: prompts, and what the user has said to a call. Each has the ID of its turn as the agent knows it. It can be about all of them or about some turns, by the ends of their IDs, and comes in pages, the oldest first. In AHP, a client only knows the turns that it has loaded, and only what people see of a prompt |
| `x-sepulkit/stopBackground` and `x-sepulkit/readBackground` | [What goes on in the background](design.md#in-the-background). In AHP, a chat only lists it. With these, a client can stop a command, or all of them, and read the latest lines that one has written. The same goes for a program that an extension keeps running. If one has ended, does nothing any more or goes on for much too long, it also gets what the agent is going to hear about that |
| `x-sepulkit/buildServers` | The [servers of build tools](design.md#agent-tools) that have stayed after the commands of a session, or of all: the name of each, its process and since when it's there. They aren't in any list of what goes on, because nobody has to look after them. With `end`, they end |
| `x-sepulkit/readImage` | An image of a conversation with as many pixels as the client can use, always as PNG, JPEG or WebP. `resourceRead` has all of it, and a screenshot can take seconds on a slow line |
| The channel `x-sepulkit-extensions://`, and one for each open panel that starts with `x-sepulkit-panel:/` | [Extensions](#extensions): which there are, what they show, and what the user does with them |
| The channel `x-sepulkit-host://` | Signing in, [where models come from](design.md#other-sources-beside-copilot) beside GitHub Copilot, trusted folders, whether commands are [locked in](design.md#locked-in) in others, the model for new sessions, how many sessions are still being imported, what the host may do by itself, whether nothing asks the user before a call, which version of Sepulkit runs, whether the host has [chats](design.md#chats), and restarting it |
| `x-sepulkit/changeVersion` and `x-sepulkit/decideChange` | [Changing Sepulkit to another version](design.md#handover-to-a-new-version), and what to do about commands that are still running. If another version has come in since the client looked, nothing happens, and the answer says which one. How it goes on is in the state of the host, and clients connect again to the next one |
| `x-sepulkit/lookForUpdate` and `x-sepulkit/update` | Whether there's a later release of Sepulkit for the host's computer, and changing to it. The host downloads it itself. The answer to `x-sepulkit/update` only comes when everything is over, and by then, another host is usually there. So the client asks that one again, as after every lost connection, and the ID says which update it was |
| `x-sepulkit/searchWeb` | What [the search of the web](design.md#the-web) finds. Only the host has the sign-in for it |
| `x-sepulkit/openPage` | A page of the web as text, the way the host's computer gets it, for example at its `localhost`. It's for other devices. On the host's computer, clients do that without the host |
| `x-sepulkit/addSource`, `x-sepulkit/removeSource` and `x-sepulkit/trySource` | [Companies with a key](design.md#other-sources-beside-copilot): adding one or giving it another key, removing it, and finding out whether an agent could work with it. AHP doesn't care where models come from. Which ones there are and which ones the user could add is in the state of the host. A key only goes to the host: no state, no answer and no error ever has one |
| `x-sepulkit/findModels` | Models by words in their name. If a company has more than 20, AHP's list for all clients only has those that somebody has used |
| `x-sepulkit/ask` | [A single question](design.md#a-single-question) to a model, with files but without a session. AHP only has chats. An agent says from which of its calls it asks, because what the answer costs belongs to its turn |
| `supportsAudio` in the details of a model | Whether it can hear [recordings](design.md#recordings). AHP only says whether a model can see images |
| `x-sepulkit/windowWorks` | That the desktop app shows a chat. A new version has to prove that if there was a window before |
| The channel `x-sepulkit-devices://`, with `x-sepulkit/pair`, `stopPairing`, `changeDevice` and `removeDevice` | Which other devices may connect, and what they may do. When one of them loses rights, the answer says what it had set going, because that ends then |
| `x-sepulkit/addressesChanged`, for other devices | Where the host can be reached from now on |
| `x-sepulkit/listening`, from both sides between two devices | That a long message is still arriving, and so the other side hasn't gone |
| The channel `x-sepulkit-attention://` | What needs the user: open questions, then failures and answers that nobody has seen, 20 at most. The list of sessions says it, too, but it changes with everything that an agent does, and each message wakes a phone up |
| `rests` in `initialize` and `reconnect` | That a client may say nothing for an hour, because its device sleeps. The host says `silence` then, in seconds. Each device has only one such connection, and the last one counts |
| `x-sepulkit/changeAutomation` | AHP only has actions that add, change and remove [automations](design.md#automations), so nobody hears whether it has worked. The answer also has what a new command has printed that looks first. If an agent asks for it, it says in which session it is, because whoever it works for has to answer for it, for which run it works, because that one [has to pay for it](design.md#automations), and from which call it comes. The same is in the details of a `runAutomation` |
| Details of automations and their runs | AHP can't wake a session that's there already, let a command look first, or limit what a day costs. It also can't say why an automation has stopped, where the session was that it has lost, what was left out, whether nothing asks in its runs, which other one pays for it, what a run waits for, and in one line what has come of it. And its cron knows no years, so a single time is there as well |
| `changes` in the last note of a turn | What the turn has changed and what was checked since then, in one line that the note says, too. It also has the address of the list behind that, and `resourceRead` returns it. At any time, `x-sepulkit-content:/latest-changes/ID/turn` has the one of the last turn of a session, and with `session` instead of `turn`, the one of all turns. AHP's changesets only know files |
| `x-sepulkit/undo` | [Taking back what an agent has done in a file](design.md#taking-something-back), or putting it back again: all of it, or the part that somebody has chosen in the list. The answer has the address of the new list. If it isn't certain that all of it was the agent, it's a question, and the same request with `isSure` is the user's yes |
| The action `x-sepulkit/summaryChanged` in the channel of a chat | The new line of a turn in which something was taken back. In AHP, a turn that has ended never changes, so nobody else would hear of it |
| `timeZone` in `initialize` and `reconnect`, and `x-sepulkit/timeZoneChanged` | The user's 9:00 may not be the host's, and they can travel while a client stays connected. The details of a session have the one of its last prompt |
| Details of sessions, prompts, calls, notifications and costs | Whether a folder is trusted, whether nothing asks in a session, whether it only has what has come of a run and what that was, where it comes from and whether its model or folder is gone, whether it's a chat and which folder was made for it, whether only other agents wait for its end, what everybody has used for what the user has said in it, whether a command was lost, which images a call shows to the user, where in an answer an image belongs and how large it is, what a notification is about, what a turn costs and how much of that in dollars, and whether it has helped to keep a conversation in the model's cache |

`crates/sepulkit-link/src/extension.rs`, `ask.rs`, `extensions.rs`, `automations.rs`, `changes.rs`, `choices.rs`, `devices.rs`, `sources.rs`, `versions.rs` and `web.rs` have the details, and `crates/sepulkit-link/src/client.rs` is a client that uses them.

### Extensions

The code of [extensions](design.md#extensions) only runs in the host. Clients draw what they get and send back what the user has done, so the same extension works on every device.

| Channel, action or request | What it does |
|---|---|
| `x-sepulkit-extensions://`, `x-sepulkit/extensionsChanged` | All extensions with their commands, panels, themes and problems. After each change, the whole list comes again |
| `x-sepulkit/extensionSuggested` | An agent wants to show a panel or a theme to the user. It's an action without a place in the state, so a client that connects later doesn't get it |
| `x-sepulkit-panel:/{extension}/{panel}/{session}`, `x-sepulkit/panelChanged` | A panel for a session, as a tree of building blocks. It's only drawn while a client has subscribed to it. After each change, the whole tree comes again |
| `x-sepulkit/showRows` | Which rows of a list the user can see. Without this, a list has its first 100 |
| `x-sepulkit/panelEvent` | A click, a changed field, a key, something that was sent, or the wish to see what's new. Whatever has changed in the panel arrives before the answer |
| `x-sepulkit/runCommand`, `x-sepulkit/render` | A command of an extension, and a block of code that one can draw. Without a tree in the answer, the code stays as it is |
| `x-sepulkit/publishExtension`, `x-sepulkit/changeExtension`, `x-sepulkit/setSecret` | What `sepulkit extension` does: adding a version, going back, switching on and off, removing, and entering a secret |
| `x-sepulkit/extensionVersions`, `x-sepulkit/extensionSource`, `x-sepulkit/extensionLog` | Everything about one of them |

- **Requests that change something have an ID** and happen once, also if a client repeats them after a lost connection. That ends with the host: if it was restarted in the meantime, nobody knows, and the client has to say so instead of asking again.
- **A question about privileges is a tool call like any other** that waits for approval. `question` in its details has each privilege with the author's reason, and what they add up to. For a new version of an extension, it also says what's different, with a diff of the code. Clients that don't know it show the same as text. Names that the author has chosen are between backticks there, because a folder could be called like a sentence of Sepulkit.
- **Something needs a yes first?** Then the answer to `x-sepulkit/panelEvent` and `x-sepulkit/runCommand` is an error, and its `data` has the question and the version that asks it. Once the user has said yes, the client sends the same again with a new ID and that in `confirmed`. If there's another version or another question by then, the user is asked once more.
- **A board** is one part with all of its cells. Going to a cell is a change of the board like a new text in a field. A click on it comes after that as an event of its own. If only the extension moves the cursor, the board says so.
- **Keys** are only for panels that say so in their state. A client keeps Tab, Escape and everything with Ctrl or Alt for itself. The arrows, Enter and the space bar belong to a board first. With several of them, it's the one that wants to hear where its cursor is, then the one whose cursor the extension moves, and otherwise the one that the user has touched last. So a click on a row of digits doesn't take the arrows from a sudoku.
- **What the user decides is about what they've seen.** `seen` in `x-sepulkit/changeExtension` is the version that counted then, and `server` in `x-sepulkit/setSecret` is the only one that gets the secret. If one of them is different by now, nothing happens, and the answer says so.
- **What a tool has for the user** is `view` in the details of its call, next to the names of the extension and the tool. It's a tree of the same building blocks as a panel, but nothing in it can be clicked except for links. A large one has to be read like all large contents. Clients that don't know it show the text for the agent.
- **A device that may only watch** gets the list, but no panels and no blocks of code that an extension draws. For those, the host would have to run its code.
- **A prompt from an extension** has the origin `tool`, and its details say which one it was. Notes of extensions for the agent and news about extensions are system notifications of their own kinds.

`crates/sepulkit-link/src/extensions.rs` has the types.

## What works differently

- **A model has up to two settings** in its `configSchema`: `thinkingLevel`, and `contextTier` if it costs more in a long conversation. The state of a session always has the current values. A choice that says nothing about `contextTier` leaves it as it is, also with another model.
- **A turn has the ID of its prompt.** Sending the same prompt again with the same ID changes nothing, and another text with that ID is an error. Only `chat/pendingMessageSet` changes a waiting prompt.
- **Everything arrives in the order in which it happened,** over all channels. So the number of the last action that a client has got is enough to continue after a lost connection.
- **`reconnect` doesn't repeat all `automation/set` actions.** Each of them has the whole automation, so only the last one about it comes. Otherwise, a device that was asleep would have to load hundreds of them first.
- **A prompt that can't be saved,** for example because the disk is full, isn't refused, because it runs as soon as it's saved. The answer comes then. If that takes more than ten seconds, the client gets an error that says so. Until it's saved, the session takes nothing new, except a wish to stop, and the activity of the chat says why.
- **Requests can be repeated with the same ID** after a lost connection, if the client comes back with the same `clientId`. If the host has done it before, the answer is the old one. A host that was restarted only knows that for prompts, approvals, files and updates, because they have IDs of their own. The rest says how something should be, so doing it again only matters if somebody else has changed it in between. If it gives somebody more rights, better ask the user again.
- **If something crashes** while a client waits for its answer, the host closes the connection instead of guessing. The client comes back and asks again.
- **When the host ends,** it closes its side of the connection after the last answer, and waits for a second at most until the client has closed it, too. So a client should read to the end, and then close it at once.
- **`fetchTurns` wants the newest cursor** that the client has got. With an older one, there would be a hole, so it's a conflict.
- **`customizations`** has the folders with instructions and skills. If one is disabled, the user doesn't trust it, or [an agent has chosen it](design.md#what-an-agent-knows-first) and can't vouch for what's in there. If one is degraded, something in it can't be used, and the message says why.
- **A steering message ends the running turn** as soon as nothing runs any more and the model has finished the thought, the text or the call that it's writing. Then the next one starts, which goes on with the same work. Calls that haven't begun are cancelled with the reason `skipped`, and one that waits for an approval at once. AHP can only call the first turn complete. So its last part is a system notification that says so, with the kind `steered`. Whoever waits for the end of the work should then wait for the next turn, as `sepulkit` does.
- **If the agent isn't working, a steering message starts a turn at once.** AHP says to keep it until there's another turn. But then a message that arrives a moment after the end of a turn would wait until the user writes something else.
- **A turn can run while prompts wait for the user.** After a stop or a failure, what they've written before only goes on when they want that. But an automation can be at work in the same session, and its turn changes nothing about these. Then `held` in the details of the session has the IDs of those that wait for a word from the user.
- **`backgroundWork` has no terminals,** because Sepulkit has none. What a command writes is in a file, and `x-sepulkit/readBackground` returns the latest lines of it. The details of a session, under `sepulkit` in its `_meta`, say more about each command: whether the agent waits for its end, how it has ended if the agent doesn't know that yet, and which extension has started it if it wasn't the agent. Lists of sessions have the same. As long as `awaited` is set there, the agent will go on by itself, so whoever waits for the end of the work should wait for that, too. If a command does nothing for a long time, the agent hears that once. Then `silent` is set, and nobody waits for it any more.
- **A session has one chat with its agent.** Its title is always "Chat", because AHP has no action that changes the title of a chat. The session has the real title.
- **A session that's created without a folder is a [chat](design.md#chats),** if `hasChats` is set in the state of the host. It gets an empty one and has no `project`. In `root/sessionSummaryChanged`, a project can't go, so `isChat` in its details says when a session has become a chat. An older host takes the user's home folder instead, so clients don't ask that one.
- **Imported sessions can have more chats,** which can only be read. Their names have `/x-sepulkit-branch/` in them. Some sessions have hundreds, so the list of sessions leaves them out. The state of the session has them.
- **`startedBy` names the session whose agent has started this one,** in its details. In an imported session, it can come, change or go at any time. The other one doesn't have to be there: it may have been deleted, or Copilot doesn't have it any more. So a list that shows one below the other has to do without some of them.
- **An imported session may not be complete yet** when somebody opens it. Then `import.isComing` is set in its details, and the chat has its newest turns. Whatever a client wants gets its answer when the rest is there. Usually, nothing of what the client has changes then. If it does, for example because the last turn went on, the host sends `chat/truncated` and `chat/turnsLoaded`.
- **A turn from another program can be unfinished,** mostly because that program is still at work on it. Nothing has failed, and nobody has stopped it, but AHP can only call it cancelled. So its last part is a system notification that says so, with the kind `unfinished`. A call that was still running then has the `end` `unfinished`.
- **Automations start at times and nothing else,** so `listAutomationTriggerDefinitions` is always empty. For everything else, a command can look first.
- **An automation that's only for once is gone after its run.** Its session stays. But if the run couldn't begin or has failed, the automation stays and says why, until somebody lets it go on, writes something else in its session, or removes it.
- **A run that has failed can go on,** after an outage, with a higher limit, or because somebody resumes its turn. Then its `lifecycle` is `running` again, with the same turn in the same session.
- **A run can have several turns,** because its agent can leave something [in the background](design.md#in-the-background) and go on when that has ended. The `turn` in its details is the first one. Until the last one has ended, the `lifecycle` is `running`, and the details say what it waits for.
- **Nobody can cancel a run,** but its turn can be stopped like any other. If its automation is removed or paused, it goes on to its end, and the limit still counts. The state has the last 20 runs of each automation, and there's nothing older. The list of sessions still has those that had a result.
- **Files:** `resourceList`, `resourceResolve` and `resourceRead` work for everything that the user can open, except for Sepulkit's own folder. A device that may only watch gets nothing but the contents of sessions. Changing files is up to the agents. `x-sepulkit/addFile` only makes new ones, in the session's scratch folder.
- **Images and recordings divide an answer.** If it names one that's a file, as in `![A chart](out/chart.png)`, a `contentRef` with a copy comes right after that paragraph, and the text goes on in another part. So every client shows it where it belongs. AHP has no place for what else a client has to know, so it's in the address, behind a `?`: what the text calls it, and how large the image or how long the recording is. With that, a client can show it instead of its name in the text.
- **Every recording says how long it is,** also in a prompt and in the result of a call: its address ends with `?millis=156000`. Without that, a client would have to load it first. Reading a recording in parts works with `position` and `length`, so a song doesn't hold up anything else.
- **An image can be missing for good.** Then its address is `x-sepulkit-content:/missing` or `x-sepulkit-content:/not-found`, and reading it says why. A client that knows that needs less space for it.
- **Large contents are left out** of the state: outputs of more than 2 KB, images and long arguments. Clients read them with `resourceRead` when somebody wants to see them.
- **A client that asks for no limit** gets up to 64 MB of a chat, and the rest in pages. On another device, it only gets a page of at most 20 turns.
- **Limits for other devices:** at most 500 channels for each connection, and 64 chats in one answer. Whatever is missing in it can be subscribed to one by one.
- **A reply that broke off** disappears by sending `chat/turnStarted` again, followed by everything that's still true.

## Conformance

[Microsoft's suite](https://github.com/microsoft/agent-host-protocol-samples/tree/main/tools/ahp-conformance) covers AHP 1.0. Of its 460 tests, 231 pass, 162 are skipped because they are about optional features, and 67 fail. All failures are on purpose:

| Failures | Tests | Why |
|---|---|---|
| 53 | `resources/*`, except reading and listing | They change and watch files through the protocol. In Sepulkit, only agents do that, and clients read what agents have produced |
| 4 | `chats/pending-message-*` with a steering message in an idle chat | It starts a turn, see above |
| 4 | `tools/client-tools/*` | Agents only use the tools of the host. Extensions will add more |
| 3 | `chats/truncated/*` | Sepulkit never removes a part of a conversation |
| 3 | `chats/attachments/*` | A chat can't be attached to a prompt yet |

What the suite doesn't cover is in Sepulkit's own tests in `crates/sepulkit-tests`: the pages of AHP 1.1, the additions above, restarts of the host, and what happens when anything is killed at any moment.

**To run it,** start a host with a scripted model and an open WebSocket:

```sh
cargo build -p sepulkit-tests
export SEPULKIT_FOLDER=/tmp/sepulkit-conformance
mkdir -p -m 700 $SEPULKIT_FOLDER && echo '{ "websocket_port": 18999 }' > $SEPULKIT_FOLDER/settings.json
target/debug/sepulkit-test-host &
cd agent-host-protocol-samples/tools/ahp-conformance && npm install
export KEY="Bearer $(cat $SEPULKIT_FOLDER/websocket-key)"
node src/cli.ts sepulkit.yml --reporter cli --proposed
```

with this `sepulkit.yml`:

```yaml
target:
  url: ws://127.0.0.1:18999/
  headers:
    Authorization: { env: KEY }
model:
  deterministic: true
```
