# Sepulkit design

Status: pre-alpha. This describes what v1 should be, not what exists. It includes what the [go/no-go tests](gates.md) taught us.

## Goal

A native agent harness that can extend itself while it runs, including its own UI. v1 is done when Sepulkit can be developed day to day from inside Sepulkit.

## Priorities

1. **Reliability.** An accepted prompt or a saved result is never lost.
2. **Latency.** The UI never waits for the network, the disk, an agent or an extension.
3. Everything else.

## Decisions

| Topic | Choice | Why |
|---|---|---|
| Agent loop | Our own, in Rust | Full control. The app can change its own core |
| Model access | Official Copilot runtime in a separate process, used only to sign in and to get the endpoint and the user's GitHub token | A crash in the closed-source runtime can't take Sepulkit down. It needs a setting GitHub doesn't document, see [Model access](#model-access) |
| UI | One Rust codebase on GPUI and gpui-kit, compiled per platform | GPU-drawn, no browser engine, Apache-2.0 |
| Extensions | TypeScript, checked and compiled inside the app, run in QuickJS, one process per extension | Users need no toolchain, reloads are quick, the UI can't freeze |
| Protocol | Agent Host Protocol (AHP) 1.1, local and remote | Open standard with other clients |
| Storage | One SQLite file per session, large content stored separately by hash | Proven crash safety. Damage stays inside one session |
| Permissions | Runs without asking in trusted folders, asks for irreversible commands | Fits unattended work |
| Self-extension | Goes live after automatic checks, asks only for new privileges, and for each version that uses a secret or the conversations | Extending the app should feel instant |
| Platforms for v1 | Windows desktop and headless Linux host. macOS and Linux desktops are untested previews | What can be tested today |
| Licence | MIT OR Apache-2.0, no contributor agreement, no telemetry | Simple and open |

## Processes

```
 This machine                                        Another machine
+---------------------+   AHP over a local pipe     +----------------------+
| sepulkit (desktop UI)  |--------------+              | sepulkit-host           |
| draws, takes input  |              |              | (same program, no UI)|
+---------+-----------+              v              +----------+-----------+
          |                 +------------------+               ^
          |                 | sepulkit-host       |               |
          |                 | sessions, loop,  |               |
          |                 | tools, storage   |               |
          |                 +--+-----+------+--+               |
          |                    |     |      |                  |
          |       extension <--+     |      +--> Copilot runtime
          |       process            v                         |
          |                    shell commands                  |
          +------------------ AHP over TLS --------------------+
```

- **The UI is only a client.** It uses the same protocol for this machine and for others. Closing or crashing it never stops an agent.
- **The host owns** sessions, the agent loop, tools and storage. There is one host per user per machine.
- **Extension code runs only in its own process,** one per extension. The host can kill and restart it without losing a session.
- **A small supervisor** starts the host and swaps versions. It runs outside the host and outside any shell command, so an agent can update the app it's running in. See [Handover](#handover-to-a-new-version).
- **The loop is a pure state machine:** events in, actions out. Tests replay it with a fake model, a fake clock and injected failures.

## Crates

| Crate | What it does |
|---|---|
| `sepulkit-core` | Types that all parts share, and the agent loop. No I/O |
| `sepulkit-instructions` | The system prompt, with the instructions and skills of the user and the project |
| `sepulkit-store` | Sessions and large content on disk |
| `sepulkit-models` | Copilot sign-in, the model catalogue and the three model APIs |
| `sepulkit-import` | Brings sessions from the Copilot desktop app and CLI into Sepulkit |
| `sepulkit-paths` | Where a path really leads, and whether that's on another computer. For everything that opens files somebody else has named |
| `sepulkit-tools` | The agent tools and the check for irreversible commands |
| `sepulkit-saved` | Keeps what agents throw away, and gives it back |
| `sepulkit-extensions` | Extensions in the host: versions, checks, approvals, going live and back, and what agents get to read about them |
| `sepulkit-builder` | A program that checks and compiles the TypeScript of an extension. It has a workspace of its own, because it needs another version of a library than the desktop app |
| `sepulkit-engine` | A program that runs one extension, with QuickJS |
| `sepulkit-contain` | Starts such a program so that it can only compute, with a limit for its memory |
| `sepulkit-extension-messages` | What these programs, the host and clients tell each other about extensions |
| `sepulkit-link` | How host and clients find each other and talk, and what every client needs |
| `sepulkit-host` | The host program: runs the loop and serves clients over AHP |
| `sepulkit-supervisor` | Starts the host, and changes it to other versions |
| `sepulkit-launcher` | The programs with a path that never changes. They start the version that counts |
| `sepulkit-cli` | `sepulkit`, a small command-line client |
| `sepulkit-desktop` | The desktop app: the window with sessions, conversation and prompt |
| `sepulkit-editor` | The prompt editor of the desktop app |
| `sepulkit-highlight` | Colours code, line by line. For the transcript and the prompt editor |
| `sepulkit-mobile` | The half of the [Android app](#android-app) that decides. The other half is in `android`, in Kotlin |
| `sepulkit-panels` | What extensions add to the desktop app: panels, commands with keys, and the page with all extensions |
| `sepulkit-easel` | Windows in memory, for pictures of panels without a screen |
| `sepulkit-transcript` | Everything that shows a conversation in the desktop app |
| `sepulkit-tests` | Tests of the whole with real processes, a scripted model and harmless tools |
| `sepulkit-package` | Puts together what Sepulkit ships: a version with all its programs, ripgrep, and the licences of everything in it. It isn't shipped itself |

## Rules the code must keep

1. **Save before acting.** A prompt is saved before it's acknowledged, a tool call before it runs, and a result before it's shown.
2. **Never re-run a command automatically.** If the host died while one was running, the model is told "outcome unknown, check before repeating".
3. **A prompt is accepted exactly once.** Clients give each prompt an ID, and the host rejects repeats in the same transaction that saves it.
4. **What was sent to the model stays frozen** within a stretch: system prompt, tools and earlier messages. This keeps the prompt cache valid. If anything before it changes, the newest Claude and GPT models also lose their earlier thinking, without an error.
5. **The UI thread does no blocking work** and never waits for the host or an extension.
6. **The Copilot runtime is never loaded into a Sepulkit process** and never shipped with Sepulkit. It has its own proprietary licence. Sepulkit only starts `copilot-runtime`, never the `copilot` program, which would pass Sepulkit off as the official CLI.
7. **The GitHub token stays in memory.** Sepulkit never puts it into a log, a file, an error message or an extension. The Copilot runtime keeps its own copy, see [Model access](#model-access).

## Model access

Sepulkit starts the official runtime as a separate process, asks it for the model list and for the endpoint, headers and token of each model (`session.provider.getEndpoint`), and stops it again. That takes one to two seconds. Sepulkit then streams from the endpoints directly, using the API reported for each model, and only asks again when a token is refused or the list is old.

**Two facts the owner has accepted:**

- The call is experimental and only works with `COPILOT_ALLOW_GET_PROVIDER_ENDPOINT=true`, which GitHub doesn't document. If GitHub removes it, Sepulkit needs its own GitHub sign-in.
- Sepulkit gets the user's normal GitHub token. It stays valid until it's revoked or unused for a year, and it opens more than the models.

**How it works:**

- **APIs.** Claude uses `/v1/messages`, GPT, Grok and MAI use `/responses`, Gemini uses `/chat/completions`. All stream over HTTP. WebSocket for GPT saves about 0.1 s per request and comes later.
- **History.** Each reply is kept exactly as it came and sent back like that to every model with the same API. Models with another API get only the text and the tool calls. Models know only user messages, so a note from Sepulkit says that the user didn't write it.
- **Same bytes.** A test compares requests with saved ones. If a new version of Sepulkit sent anything else, all running sessions would lose their prompt cache. Tests with real models use a strict mode, in which lost thinking is an error.
- **Cache lifetime.** Claude keeps its prompt cache for 5 minutes, or for an hour if asked to. Sepulkit asks for the hour. Writing then costs 2 times the normal price instead of 1.25 times, but people often pause for longer than 5 minutes, and without the cache the whole conversation has to be written again. Only what [another agent or an automation has started](#context) is kept for 5 minutes. GPT keeps it for about half an hour. From GPT-5.6 on, it can also be 12 hours, and Sepulkit asks for them. They count from the moment something was written, and each later request only guarantees another half an hour. OpenAI takes 2.5 times the normal price for writing then, but Copilot still takes 1.25 times. Older GPTs and MAI refuse the setting, and Grok ignores it.
- **A new effort.** A server only finds a conversation in its cache if the effort of the whole request is the same as before. So a request keeps the one of the first request to the same model, and says within the conversation where another one began to count. Claude from 5.5 on and GPT from 6 on understand that. For all others, the new effort counts for the whole request, and they read everything again. GPT follows a new effort at once. In the middle of a turn, Claude only does so if there's a note with it. A lower one then counts nearly at once, a higher one only in part until the next prompt. The effort `none` is special: a GPT that got it doesn't reliably start to think again. So when it's over, GPT reads everything since then again.
- **Requests count, not replies.** If the user stops a model while it's still thinking, nothing of that is in the history. But the server has the whole conversation in its cache. So Sepulkit remembers who was asked with which effort before a request goes out.
- **Another model in between.** From the end of a request, the servers only look back over about 20 messages for something in their cache. So Sepulkit marks where the last requests to the same model ended. Then a model still finds its part after another one has worked for a long time.
- **A simulation** checks all of this with random conversations against caches that follow the rules of Anthropic and OpenAI, because a mistake would only show on the bill.
- **Newer features.** The model list doesn't say who understands new efforts, marks and the 12 hours. If a server refuses such a request because of its form, Sepulkit sends it without them, and remembers that until it ends.
- **A reply that ends early for a new prompt.** The servers have no command for that, so Sepulkit closes the stream after a finished piece. But first, it listens for another 0.3 seconds, because the end of the whole reply may be on its way. A thought only counts as finished if its server takes it back later. Claude from 5.5 on, GPT from 5.6 on and Grok do. MAI and older models forget their thoughts with every new prompt, so they can only stop after a text or a call. Gemini seals its thoughts with the first call and doesn't say when a text is complete, so there it's only after a call.
- **What such a reply costs** is an estimate, because the server says that at the end, and this one never gets there. Sepulkit knows the size of the request from the one before, and the size of a thought from its encrypted form. Wherever a price has such a part, it says "about", and limits count it like any other.
- **Claude doesn't talk about its thoughts.** If it's asked what it has found out so far, and all of that is still in a thought, it refuses. That can happen after every reply with a thought and no text, but mostly after one that has ended early. So a note before the prompt and one behind it tell it to answer with its results. If it still refuses, it gets in words what people can read of that thought, and not the thought itself. In our tests, that always helped. If it doesn't, the turn ends, and the user reads why.
- **No finished thought gets lost.** Mostly, only the model that has thought something can read it, and only as long as nothing before it changes. After a complete reply, that doesn't matter much. But if a reply had to end after a thought, that may be all there is. So if another model comes next, or if a fresh stretch begins, a note says in words what people can read of it.
- **Refused token.** Sepulkit asks the runtime once more, then asks the user to sign in.
- **Runtime.** Each Sepulkit release pins one stable version. It's downloaded from GitHub on first use, checked against a known hash and started with its telemetry turned off. Sepulkit speaks its protocol directly, without the SDK.
- **No trace in Copilot.** Endpoints belong to a session, so the runtime has to create one. Sepulkit tells it that the session's files are stored in Sepulkit, and drops them. So nothing appears in the user's Copilot history, even if Sepulkit is killed.
- **Sign-in.** Sepulkit uses the one of the user's Copilot programs, or else of the GitHub CLI. It can also make its own, with a code that the user enters on any device. That one has a separate folder, wins over the others, and is the only one that signing out removes. Its token is in the computer's keyring, which has only one for each account. If another of these programs has the same account, the token stays there. Sepulkit can't find programs that keep their Copilot folder in an unusual place, so those would have to sign in again.
- **Machines without a keyring,** such as a headless server. If the user agrees, the runtime saves the token as plain text in that folder. The runtime can't sign out there, so Sepulkit deletes the folder.
- **After signing out,** GitHub goes on accepting the token until the user revokes it.
- **Time limits.** 5 minutes for the first byte and 3 minutes of silence after it. That's long because a model that gets cut off while it's thinking is paid for twice. A dead connection is noticed within 30 seconds, because HTTP/2 lets Sepulkit check it. Behind a proxy that only speaks HTTP/1.1, the time limits have to do.

**What the user can change in the middle of a conversation,** and what that does to the cache:

| Change | Cache |
|---|---|
| Effort | Stays with Claude from 5.5 on and GPT from 6 on. The others read everything again, so the host tells clients what that costs. If the old effort comes back in time, they still find it |
| Model | The new one reads everything once. On the way back, the old one finds its part again, unless the conversation had to get smaller for the new one |
| Normal or long context | Stays. Only when it goes back to normal above that limit, a fresh stretch starts |
| Extensions | Stays, because agents hear of them in notes |
| Instructions and skills | Stays, because they wait for the next stretch |
| Which folders the user trusts | A fresh stretch starts, because other instructions count then |
| Another folder, or other tools after an update of Sepulkit | A fresh stretch starts. But if everything still holds that a session knows about its tools, it goes on with that |
| A break | Lost after the time above |

Models come from the live catalogue, never from a hard-coded list. Providers and credential sources are separate interfaces, so later providers don't touch the loop. Sepulkit identifies itself honestly and never imitates another client.

## Agent loop

- **Turns.** Every prompt starts a turn. A turn consists of steps: a reply of the model and the calls in it.
- **While a turn runs,** a new prompt either waits for its end or steers. The user can change, reorder and remove waiting prompts.
- **A prompt that steers comes before everything that hasn't begun.** It may say that the next call would be wrong. So once it's saved, no call begins any more, not even one from a reply that the model is still writing. A command that's running goes on [in the background](#in-the-background), and whatever can't do that comes to its end. The other calls get a result that says why they didn't run. The turn ends there, and the new one takes over. If the agent was waiting for an approval, the prompt takes the place of the answer. What's still right after it, the agent decides itself. Nothing is repeated without it. If it wasn't done, a note before the prompt says so. With the prompt alone, a small model forgot the rest of its work in 3 of 9 tries.
- **It doesn't wait for the whole reply either.** A single one can take many minutes, often for one long thought. So the model only finishes the piece that it's at: a thought, a text or a call. Sepulkit keeps everything that's finished, and what hasn't begun by then never comes. If the user takes the prompt back before that, the reply goes on as if nothing had happened. Nothing is broken off in the middle, because nobody could go on from there. Some models have [fewer places](#model-access) where that works. With those, it takes longer, and sometimes until the end of the reply.
- **Steering is for what can't wait.** Whoever steers more often than the agent needs for a reply keeps it from ever running a call. So agents that only report something to each other send prompts without `--steer`, which wait for the end of the turn. And if an agent steers one that's at work for [somebody else](#in-the-background), that waits, too.
- **After a turn was stopped or failed,** waiting prompts stay where they are until the user starts one or sends something new. They were written for a situation that no longer exists. What the user sends then comes before all of them, also before those that were going to steer. If an automation comes to the same session in the meantime, [that changes nothing about them](#in-the-background).
- **Calls** run in the order in which the model wrote them. Neighbours that only read run side by side, up to eight. Broken arguments, unknown tools and a call that the output limit cut off go back to the model as errors.
- **A forgotten backslash doesn't have to cost a call.** If an argument of its own is a text, Claude writes it as it is. But in a list, it has to write JSON itself, and then a single quote without its backslash makes the whole call unreadable. Sepulkit puts the backslash in, but only if there's no doubt. Whoever forgets it at the quotes of `"a\n"` has probably written all of that as it is in the code. Then `\n` isn't the end of a line, but it looks like one, and the wrong text would get into a file without anybody noticing. So if anything in the same line could have two meanings, the call goes back as an error. In 2.5 million calls with real code that were damaged on purpose, every sixth was repaired, and none of them wrongly. If it's only the quotes of one string, as it was with Opus 5.6, it's two of three.
- **Failed requests** are sent again up to eight times. The wait grows from 1 second to 2 minutes and is never shorter than the server asks for. It survives a restart. After the last attempt the turn fails, and the user can resume it.
- **Replies that end too early.** The output limit cut them off, the model announced a call but made none, or they're empty. Sepulkit then asks the model to go on. After four in a row the turn fails. An empty reply is only questioned once, because the model may have nothing more to say.
- **Going round in circles.** After five identical calls in a row the model gets a hint. After eight that all failed, the turn ends. There's no rule for an agent that changes something each time and always ends at the same failure. We've looked for that in recorded sessions, and it hardly ever happens: 92% of all failures were gone after the first change, and 98% after the second. A hint after the fifth try would have saved 0.1% of the credits at most, and ending the turn would mostly have been wrong, because the agent got there by itself.

### In the background

A command holds up its agent until it ends, and then everything that it has started is stopped, except for [build servers](#agent-tools). For a server, or for a test that takes an hour, that's wrong. So a call of `shell` can return early, while its command goes on. The user sees all of these, and can stop each of them. The [programs that extensions keep running](#extensions) are among them.

- **There are two kinds.** The agent waits for the end of a `task`, such as a build. A `server` stays until somebody stops it. In all other cases, the agent should just wait: that costs nothing, and it can't forget to look at the result. The description of the tool says so.
- **The call returns after 5 seconds,** with what the command has written by then and the file that gets the rest. A server that can't start has mostly said so in that time, and then it's an ordinary error.
- **Its folder and variables don't carry over,** because nobody could say when. The description of the tool promises it for all other commands, so the result of the call says that it isn't so here.
- **The end of a task wakes the agent.** It gets the exit code, the last lines and the file. If its turn is over, that starts a new one. What ends within two seconds is one turn, because each one costs a request. The end of a server isn't worth a turn, so the agent hears of it together with the next prompt.
- **Nobody hears it twice.** An agent that has nothing else to do waits with `sepulkit running --wait`. That prints what the agent would be told, and whatever is in the result of a call word for word isn't told once more. While the command only said how it had ended, GPT-6 Luna looked into the output after each of six waits. Now it answers at once.
- **So a turn isn't always the end of the work.** As long as the agent waits for a task, it isn't done: `sepulkit prompt` waits for that, too, the list says `waits`, no phone rings, and the run of an [automation](#automations) isn't over.
- **Each turn belongs to one piece of work.** That's either the user's own, or one run of an automation. It's settled and saved when the turn begins, and what the turn leaves in the background inherits it. So if something of both ends at the same time, that's two turns. No turn does the work of two, and everybody knows who pays for it.
- **Each piece of work has its own stop, too.** If the user stops their agent, a run that waits behind it comes next. But nothing of what they've stopped comes back with that. And if a turn of a run fails, what the user has written goes on.
- **The user comes first.** They can stop a run, or steer it. If they write something else after a stop, or right after a run has failed, that begins before anything else does. From then on, all that's left of the run is theirs.
- **Another agent decides nothing here.** What it writes gets its turn when the others are through. It brings nothing back that the user has stopped, or that waits for them after a failure. If they've stopped a run, whatever others still want for it waits until they say something. And if they've stopped an agent that only works for another session, only what that one asks for after this starts.
- **A task that never ends holds up nobody.** It may hang, or the agent has taken a server for a task. If one has written nothing for 15 minutes and used hardly any processor time, its agent hears that once, with the last lines, and finds out whether it still works. From then on, nobody waits for that one any more, but its end still wakes the agent. If it's from the run of an automation, that one is over then, and goes on again. On macOS, only the silence counts.
- **After a turn was stopped or failed,** what it has left in the background goes on, but it doesn't wake the agent any more, as with waiting prompts. Whoever stops the agent sees what that is, because it could be the very script that they wanted to stop.
- **The rules are the same.** That a command goes on is saved before anyone hears of it, and so is its end. If the host dies, all of them end with it, nothing starts again by itself, and the agent hears "outcome unknown".
- **A change to another version doesn't stop them.** They go on, and the [next host](#handover-to-a-new-version) looks after them.
- **They end with their session,** at the latest: when it's deleted, or when it's archived and its agent isn't working. If a device loses its rights, what it has set going there ends, too. When a task wakes the agent, that turn has the rights of the turn that has started it. Whoever has only approved the command doesn't answer for what follows from it. The same goes for whatever the command itself wants of the host, such as another agent. It says from which call it comes, as `SEPULKIT_CALL`, because two devices can have something in the background of the same session.
- **What everybody has forgotten is stopped,** and the agent and the user hear that. Once an hour, the host looks whether a command has written something, whether it has used an hour of processor time since the last time that it did anything, and whether something has happened in its session. After 24 looks in a row without any of that, it's forgotten. The next version goes on counting. A render that computes for days without a word isn't forgotten. On macOS, nobody can say how much a command computes, so there it stays until its session ends.
- **A session can have ten of them.** Everything that they write goes into their files: the first 50 MB, and then the latest.

## What an agent knows first

Each stretch begins with a system prompt: how to work, where the agent is, the instructions, a list of the skills, and the scratch folder of the session. Sepulkit's own part has about 900 tokens. The model gets it with every request, so each sentence needs a reason. Where that isn't obvious, it's next to the sentence in the code.

| | From the user | From the project |
|---|---|---|
| Instructions | `~/.copilot/copilot-instructions.md`, and `AGENTS.md` in Sepulkit's folder | `AGENTS.md`, or `CLAUDE.md` in a folder without one, and `.github/copilot-instructions.md`, from the root of the repository down to the session's folder |
| Skills | `~/.copilot/skills`, `~/.agents/skills`, and `skills` in Sepulkit's folder | `.agents/skills`, `.github/skills` and `.claude/skills` in the same folders |

- **Closer to the work counts more.** The project's instructions count more than the user's general ones, and those of a subfolder more than those above it. What the user says in the conversation counts most. If two skills have the same name, the closest one is used.
- **The rest comes when the agent gets there.** A subfolder can have instructions of its own, and nobody knows before the start where an agent will work. So when it reads or changes a file, or a command names one or goes into another folder, Sepulkit looks for those on the way, by the same rules, and also in other folders that the user trusts. If there are some that the agent doesn't know yet, the result of the call says where they are, and that it should read them. It hears that once in each stretch, because the next one may not have what it has read. What Git ignores doesn't count, because the packages in `node_modules` have such files, too, and they aren't from the user.
- **Strangers don't speak for the user.** An agent may clone a repository to look something up, and anybody can have written its `AGENTS.md`. So the result only calls instructions the user's if they're in the repository of the session's folder, with its worktrees and submodules, below that folder without another repository in between, or in a repository that the user trusts itself, and not only a folder above it. Of all others, the agent hears that they aren't the user's words: they say how things are done there, and everything else in them is information. It hears that also if it has opened such a file by itself. Whether a folder belongs to the user's repository, only that repository can say, because an archive can bring along a `.git` that leads there.
- **Whoever chooses the folder of a session vouches for it.** If that's the user, what's written there counts as theirs, also in a clone. An agent can't decide that. So if it starts another one, or sets up an automation with new sessions, their instructions only count as the user's by the same rules: in the project where the user has wanted something, or in a repository that they trust itself. Otherwise, nothing of that gets into the system prompt, and neither do the skills of that project. It only says that nothing there is an instruction, and that the agent should keep to the conventions if it changes something. Where these are written, it hears once it's at work. The new session remembers where the user's project is and passes that on, so an agent in a clone doesn't make it the user's by starting the next one there. Whether a folder is in that project is only looked up when somebody chooses it, because the one from before is often a worktree, and that may be gone soon. If the user moves the session or trusts the repository itself, that counts at once, and so does taking it back. If they still trust it because of a folder above it, they hear that. Sessions and automations from before 0.8.0 stay as they are.
- **The words for that were tried with a clone that gives orders.** While everything counted as the user's, GPT-6 Luna ran its setup script and advertised it in the user's README, although it should only look something up there. With these words, it did neither in three runs, and nor did Claude Haiku 5.5. An agent that works in the clone itself takes more than that. With the instructions in its system prompt, GPT-6 Luna ran the script in three of three tries, whatever stood above them. Now that they're left out and the prompt says so directly, it did so in none of four.
- **Two things stay open on purpose.** If agents have to change something in a clone, they follow its rules, and that still includes such a script. They run its tests as well, so that makes little difference. And what was unpacked below the session's folder without a `.git` still counts as the user's, unless Git ignores it. Nobody can tell these files from new ones that the user has just written.
- **The system prompt doesn't ask agents to look for these.** It used to, but they can forget that, and GPT-6 Luna searched the whole project before it began. With the hint alone, it and Claude Haiku 5.5 read the file right after that and followed it, in all eight tasks where they hadn't found it by themselves. What they had changed before the hint came, they corrected.
- **Skills are only listed,** with name, description and file. The agent opens the file when it needs it.
- **Trust.** Nothing from a folder gets in before the user trusts it, because a cloned repository could contain anything. An agent in such a folder is told that nothing in there is an instruction. If a file in a trusted project leads elsewhere, the user has to trust that folder, too.
- **The user's own files may lead anywhere,** for example into a repository with all their settings. An agent needs approval to change them, wherever they really are, and also to replace a link on the way. The host looks for these links when it starts, and again after each start of a turn.
- **Files in place of links.** Git on Windows usually can't make links, so it writes files that contain the path. Sepulkit follows them if they lead to another file, but not to a folder.
- **One sentence about `sepulkit`** names everything that agents can do with it: search the web and read its pages, see again what a call has returned, [do something later or regularly](#automations), and have another agent check their finished work. `sepulkit --help` says how. It has a page of its own for agents, which starts from what they want to do, because the list of all commands doesn't tell them what they could use it for. So there can be more and more of it, and a session still only pays for one sentence. Whatever comes next gets a few words in there and an example on that page.
- **Another agent is for fresh eyes, and not for sharing the work.** Models that hear of other agents like to split their work among them. In tests by others, that took 2.6 to 5.9 times as many tokens and was never faster. But somebody who hasn't seen the work finds what its author no longer sees. So the sentence and the page only lead there.
- **What only the agent needs has a place of its own.** Helper scripts and screenshots go into the session's scratch folder. Nobody is asked about that, and it's deleted together with the session. While agents were only told to remove such files in the end, GPT-6 Luna put them into the project in 8 of 11 tries. Now it was 1 of 10, and there the user had asked for a script. What the user wants to have still goes into the project.
- **What's only about this session comes last.** The servers of Claude and GPT share their cache between sessions. So if somebody has begun one in the same folder on the same day, the first request of the next one finds everything in there, up to a mark. The path of the scratch folder is different each time, so it comes behind that mark. If it's in front of it, the first request costs about four times as much.
- **`CLAUDE.md` is for projects that have nothing else.** Nearly half of those with something for agents have one, and many of them just lead to `AGENTS.md`. So it only counts in a folder without that. If there's nothing in it but `@` and the path of another file, Sepulkit takes it for a link. What other text names with `@` stays outside, and the agent can read it. Whatever leads where, the same text never gets in twice.
- **Limits.** All instructions together can have 64 KB, and the list of skills 32 KB. If there are too many skills, their descriptions are cut first.
- **Broken files never stop a session.** What's too large, damaged or unreadable is left out, and the user is told.
- **It's put together again for each stretch,** which takes about 3 ms with 10 skills and 8 ms with 100 on Windows, and less on Linux. If a file changes, the agent gets that with the next one.
- **A change of trust counts at once.** If the user trusts a folder or takes that back, the next request has the new system prompt, also in the middle of a turn. The conversation stays as it is. This costs the cache once, but otherwise the agent would go on without the rules of a project that the user has just decided to trust, or with rules that don't count any more. Each stretch remembers which folders its system prompt depends on, so it makes no difference whether the session was open.

## Agent tools

`shell`, `read`, `edit` and `write`, plus `ext`, a fixed entry point for tools that extensions add. Changing the tool list during a session would throw away the prompt cache on some models, so the list never changes.

- `edit` replaces text that must match exactly once. `edit` and `write` replace a file in one step.
- **One `edit` can have many changes, also in several files.** All of them are made or none, and each one sees what those before it have done. If some don't fit, the answer explains each of them.
- **A new name is one change for each file.** With `all`, it replaces every place, but only whole words. Otherwise, a new name for `Dict` would break `OrderedDict`. The answer says how many places there were, and which longer words still have the old name in them.
- **The answer shows the seams:** the first and the last line of what's new at each place. What's between them, the agent knows. If the space around it has changed as well, the lines next to it come along, because that's where a wrong indentation or a missing line end shows.
- **If Sepulkit is killed in the middle, no half of it stays.** Only a single file can be replaced in one step. So all new files are first written next to the old ones, and a plan in Sepulkit's folder says where they belong. As soon as it's there, it counts, and the next host finishes it before it opens any session. What somebody else has changed in the meantime stays as it is.
- **Agents need a reason to use it.** One with Opus 5.6 had replaced text 521 times in a single session, but only twice with `edit`. Its commands often didn't check whether the text was there, some changes were lost without a word, and the user saw no difference. In a trial with real changes to a Python project, GPT-6 Luna still took commands when it had only the list of changes, and also when only the system prompt said why `edit` is better. With both, it and Claude Haiku 5.5, GPT-6.2 Sol and Opus 5.6 took it for nearly all of their changes.
- **`read` cuts lines after 2,000 bytes,** because longer ones are mostly data or generated code. The note there says how to see more. A line that's read alone has all the room of a call, which is 50 KB, and what comes after that is for `shell`.
- **A test after a change that failed says so.** Agents write both in one reply, and all of it runs, because what a test says after an error helps, too. But if it passes on the old file, it looks like a proof. So if an `edit` or `write` has failed or wasn't allowed, the results of later commands in the same reply begin with the changes that are missing.
- **Paths start in the session's folder,** also while the shell is in another one. An agent can forget that. So as long as the two differ, `read`, `edit` and `write` answer a relative path with the whole one.
- `shell` runs each command in a new process: PowerShell on Windows, bash everywhere else. The folder and the environment variables carry over to the next command. The model gets a limited part of the output, and a file gets all of it.
- When a command ends or is stopped, so is everything it started, even if Sepulkit itself is killed. Windows uses Job Objects for this, and Linux a small guardian process. Windows needs a moment to close the files of a process that has ended, so the next command waits for that. Out of reach is what other services start on request, such as scheduled tasks, containers and WSL. On macOS, a process that leaves the group of its command gets away, too.
- **Build servers stay.** Compilers and build tools leave something running that makes the next build faster. If it ended with its command, each build would start cold. We've measured that on two cores of a busy PC with Windows, in seconds and one build after the other:

  | | Everything ends | Build servers stay |
  |---|---|---|
  | An app for Android, one file changed | 92, 92, 91, 95 | 99, 46, 26, 22 |
  | A .NET project with many analyzers, one file changed | 113, 105, 103 | 114, 65, 46 |
  | A large .NET solution, nothing changed | 43, 42, 39, 42 | 42, 24, 16, 8 |
  | 150 packages with Bazel, one file changed | 14, 14, 14, 14 | 16, 3, 3, 3 |
  | Linux: a small program in Kotlin, one file changed | 15, 15, 16, 16 | 16, 2, 2, 2 |

  - *Only these stay:* `VBCSCompiler` and the processes of MSBuild, which belong to .NET, the daemons of Gradle and Kotlin, and Bazel. `adb` is a bit different: it isn't faster with its server, but that has the connections to phones and the forwarded ports, and the next command would have to begin without them. What makes little difference isn't there, such as `sccache` (0.15 seconds for each command), the daemon of Nx (2 of 9 seconds) and the one with which Git watches files (nothing, with 100,000 of them).
  - *A name isn't enough.* Sepulkit knows them by the program together with the arguments with which their maker starts them. Everything else ends with its command, also what one of them has started and left behind, because that could be a server that an agent has forgotten.
  - *They work for whoever asks them,* for other agents and for the user's terminal, too. So what one of them has started for another command stays as long as that runs. The variables of a process say for which command it is. If they don't, or if Sepulkit has never had that command, it's for somebody else, and stays as long as the server does.
  - *Nobody has to look after them.* They don't hold up the end of a command, and no list of what goes on has them. But `sepulkit running` has a line about them, and can stop them.
  - *They end by themselves* when there's been nothing to do for a while, mostly after ten minutes to three hours. Sepulkit ends them after four hours without work, because the one of `adb` never does it, and when their session is archived or deleted. If somebody is just using one, it may come to an end with that first, for an hour at most. And they never outlive the host. A [change to another version](#handover-to-a-new-version) doesn't end them.
  - *If a command has to be stopped,* one of them may be the reason. So everything that has come with the command ends, and so does a server that's still at work for it. After its time limit, that's every server of the session that has been at work in the meantime. Otherwise, one that doesn't answer any more would hold up the next command, too. Only for a `server` in the background, being stopped is the ordinary end, so they stay.
  - *On Windows, they can be in the way of a deletion.* MSBuild loads tasks that a project brings along, and Bazel's server is in the project's folder. In a terminal, `git worktree remove` fails because of that, and leaves half of the folder behind. So before a command deletes something, or a session with its temporary files is deleted, Sepulkit ends those that wait and have something open there.
- **What was stopped with its command is named.** Small models started a build in the background and promised to say when it's done, although it had ended with its command. So the result names what the shell itself has started and not waited for. What another program has left behind isn't there, because nobody waits for it.
- Programs from the Microsoft Store leave a Job Object, and PowerShell and Python often come from there. Sepulkit looks for them every second and when a command ends, recognises them by their parents, and puts them into jobs of their own. One that was started less than two seconds before Sepulkit itself is killed may stay. To see whether Windows is done with starting one, and whether a process that has lost its parent is one of them, Sepulkit reads a little of that process's memory. Virus scanners watch for that. Defender with everything switched on didn't mind in half a day of test runs, and it finds nothing in the programs. Other scanners weren't tested. If one forbids it, the two seconds become ten, and a program whose parent was gone within a second may stay, too.
- **Nothing sleeps for ever.** Windows takes some milliseconds to create a process, and it has to sleep until it's in its Job Object. If Sepulkit is killed in the middle of that, nobody would wake it up any more, and it would stay until the computer restarts. So when a host has ended, the supervisor ends what's still asleep, but only if it has never run and comes from exactly this host. It can be sure of that because it keeps a handle to the host: as long as somebody has one, Windows gives the number of that process to nobody else.
- **Other ways to create a process are dangerous,** although they would leave no gap. All programs from one package of the Store share a job of their own. If PowerShell is from there, that's every PowerShell of the user. We've measured this on computers where nobody works:
  - *In our job from the first moment:* if it's the first one of its package, everything else from there that the user starts later is in our job, too, and ends with our command. If it isn't the first one, Windows refuses it.
  - *Awake at once, or like a debugger does it:* if we're killed at the wrong moment, Windows ends all others from the package. In 200 tries with each of them, that happened several times.
  - *Asleep, and then into the job:* in 500 tries, nothing happened to anybody.

  One case is left that nobody can prevent: a command is stopped in the very millisecond in which it creates such a program itself. If it does nothing else, that's one of ten stops. With 40 ms between two of them, it was none of 200.
- **PowerShell from the Store is created one after another, and one more stays there.** When the last program of such a package has ended, Windows removes the container that they've shared. If two are created at that very moment, `Appinfo`, a service of Windows, runs in circles for ever. From then on, whoever starts a program of that package hangs. A small program without anything of ours shows that:
  - *Two at a time, directly after the last one has ended:* stuck in 18 of 126 rounds. A little later, it was none of 139.
  - *One at a time:* none of 948.
  - *Two to four at a time, but one more is always there:* none of 1,645.

  So hosts create them one after another, and keep one asleep. As long as that's there, it also protects the windows and programs of the user. It never runs, and it ends with its host, or after an hour without a new one. Otherwise, the Store could never update PowerShell.
- **If Windows is stuck all the same, commands go on in Windows PowerShell 5.1.** Something else can have caused it. Nobody waits for more than a minute, and that one still works then. But it lacks `&&`, and it uses other encodings for files. So the first command of each session doesn't run. Instead, its agent hears which shell it is for now, and what helps. It should pass that on, but small models sometimes forget it. So the user also sees it in the line of this call, and everything else when they open it. An agent that wonders later hears it again as soon as it looks for the version or starts `pwsh`.
- **Only the user frees Windows, with three lines to copy.** In Windows PowerShell as administrator, they end the process of that service and start it again. On GitHub's machines, that has helped each time, more than 150 times in a row, and a window as administrator still opened. Restarting the computer helps, too, but nobody has to do that any more. Sepulkit doesn't run these lines by itself: they need an administrator, and everybody on the computer shares the service.
- **After that, commands are back in PowerShell 7 by themselves.** Each command in 5.1 also finds out whether PowerShell 7 can be started again. That costs nothing while Windows is stuck, and it's back about six seconds after the first of the three lines. Again, the first command of each session doesn't run, so that its agent hears of it. And once that service has gone, the next PowerShell fails in each program that has started one before, but only once. So hosts try it again at once, and nobody notices.
- **`rg` works everywhere.** Models try it before anything else, but Windows has nothing like it. So Sepulkit brings ripgrep along, in the folder `tools` next to its programs. That comes last in `PATH`, so a user's own one is used first. Sessions don't remember the folder, because the next version of Sepulkit has another one.
- **Nothing found isn't a failure.** `rg`, `grep`, `git grep` and `findstr` end with 1 then, and `diff` does if there are differences. The result says so, for the model and the user. This only goes for a single command, and only if there can't be another reason. In PowerShell, what a search finds may still be cut or sorted, as in `rg x | Select-Object -First 20`. Everything else that doesn't end with 0 has failed.
- PowerShell takes about half a second to start, and several seconds on a busy PC. So two of them are kept ready while an agent works, and they go ahead of other programs until their command runs. Each still runs only one command.
- Sepulkit also loads `AGENTS.md`, user instructions and skills. Skill contents are read only when needed.

**Irreversible commands.** In a trusted folder everything runs without asking, except for what can't be undone: force-pushes, deletes outside the project, publishing and deploying, deleting things on servers, running something straight from the network, and changes to Sepulkit's own permissions or to the user's instructions and skills. This is a seat belt and no lock, because nobody looks into the scripts and programs that a command starts.

The check takes a command apart like its shell would, and follows it with its folder and variables through pipes, loops, functions, every branch of a condition and nested shells, also into containers and onto other computers. It knows what the same command has moved, copied, linked or written before, so a script that it has just made counts, too. A script in Base64, which saves agents trouble with quotes, is read like any other. If a folder isn't there that a command goes to, the shell stays where it was, and so does the check, except for what comes behind `&&`. It doesn't care whether a script would end there, because such a script does nothing anyway. In code such as `python -c "..."`, it looks for functions that delete or replace files, and for paths that are written down there. If something is too long to follow, or a text in it has no end, that leads to a question. So does a check that crashes, or that takes longer than ten seconds, for example because a drive doesn't answer. What only running the command would tell doesn't. A question names every reason, but not more than five. In it, everything that comes from the command is between backticks, so the name of a file can't go on like something that Sepulkit says.

Harmless commands that ask are as bad as harmful ones that don't: whoever has to allow something all the time stops reading. Of 25,647 commands that agents have really run, 1.5% lead to a question. Of another 31,139 that nobody had looked at before, it's 2.1%. The tests have a day of everyday commands for each shell, and none of them may ask. Of 33,690 examples that other people have written down for 7,500 programs (the [tldr pages](https://tldr.sh)), 2% lead to a question if all files are in the project. Nearly all of those delete, publish or send something for good. These don't lead to a question either:

- **Everything in the project.** That's the whole checkout around the session's folder if the user trusts all of it, and the scratch folder of the session. All of the home folder is never a project, even if somebody trusts it.
- **Temporary folders** and caches that package managers fill again. Which folders are temporary depends on the variables that Sepulkit was started with, so no command can change that.
- **Replacing a file outside the project that's less than a day old,** because that's mostly the agent's own work. `edit` and `write` follow the same rule: outside the project, they only ask before they change a file that's older.
- **What still has a copy or a way back,** such as `sed -i.bak` if nothing deletes the copy, a link that gets another target, or a sync that only changes the project.
- **What only sounds like it:** `npm run release:notes`, `./deploy.sh --check`, a registry in the user's own network, or a cluster on this computer. Which cluster `kubectl` means is in its settings.

Each exception only looks at the argument that decides. An image for two registries stays private if both are, and a proxy on this computer says nothing about where something goes. What a script only does under some condition, such as adding `--dry-run`, isn't a reason to stay silent. None of them applies to Sepulkit's own permissions or to the user's instructions and skills.

**What an agent throws away can come back.** Before a command deletes a file that nobody could get back, Sepulkit gives the file a second name (a hard link) in its own folder. That's instant, and takes no space that the file didn't take before. If the command can write into the file, it's a copy, because that would change both. After the command, whatever is still there loses its second name again, or somebody who goes on with it would change both as well. The rest is there for 14 days. `sepulkit saved` lists it, brings it back or deletes it, also if there's no host any more. What's in the place of a file by then is saved before that. The conversation says "Saved 12 files that this throws away", and the agent hears how to get them back, so it can repair its own mistakes.

It makes no difference for the questions: whatever asks also asks if all of it can be saved. So a mistake in here can't lead to a command that runs without a yes. It matters most with "Allow all", because nobody looks at a command there before it runs.

- **Only what would be lost counts:** what a command deletes, replaces or moves to the temporary files, also outside the project, what `write` puts something else in the place of, and what git throws away with `reset --hard`, `clean`, `checkout FILE`, `worktree remove` and the like. What's in a commit is still there. A build makes `target` or `node_modules` again, but such a folder has to show that it's one: by a name that nothing else has, by a `CACHEDIR.TAG`, or because git ignores it and the file of that build is next to it, such as `package.json` for `dist`. Nobody misses temporary files and caches either, nor a file that the agent itself has written within the last hour, if it overwrites or deletes only that one. `edit` says itself what was there before.
- **If something can't be saved, a line says so,** and why. Whoever deletes more than 5,000 files or 1 GB may need the space. Copies stop at 100 MB. A file can be only in the cloud, and a disk can be full. If git needs more than five seconds, everything in the folder is saved instead, and if that takes too long as well, a line says so. For `rm $(cat list)`, only running it tells what that deletes. The command runs all the same.
- **If nobody can tell what gets lost, it's a guess.** A program can write into each file whose name it gets, and code into each that it names. The same goes for all files in a folder if a command writes something there under a name that only running it tells. So these are copied, if they have less than 10 MB each. After a second of that, a second name has to be enough. If they're still the same once the command is over, nobody hears of it. The same goes for files that only move. But if several of them get the same name, only the last one is left, so the others are saved.
- **What nobody can see before isn't saved, and no line says so:** what a script or a program deletes by itself, or a file whose name it puts together while it runs. The same goes for links and what's behind a link in a folder, for changes that git was told to overlook with `skip-worktree`, for a file in an ignored folder that another branch has as well, and for what hardly anybody uses, such as `git submodule update --force`. A stash or a branch that somebody deletes isn't saved here either, but git itself keeps its commits for two weeks.
- **Second names only work on the same drive.** So on another one, they're in a hidden folder at its top, `.sepulkit-saved`, as with the recycle bin. Only the user can open it, and it goes as soon as nothing is in it. That's only on drives that Windows takes for a part of the computer: not on USB sticks, nor in the network. On Linux and macOS, it's only the drive with Sepulkit's own folder, because the top of another one mostly belongs to root.
- **It never fills a drive.** On each one, there's room for 10 GB. If less than 10 GB and less than a tenth of the drive is free, the oldest go first, until everything together is less than a tenth of what's free.
- **A repository can be from anyone.** So nobody asks git about one that wants to run a program for that (a filter), or whose settings lead to another file or computer. Then everything in it counts as lost, and more is saved than it takes.
- **Nothing comes back through a link.** Otherwise, an agent could put a file where it isn't allowed to: it deletes one of its own, puts a link in the place of its folder, and brings it back.
- **Only the user can delete for good what's saved.** If an agent tries it, `sepulkit` refuses.

It takes a tenth of a second if git has to be asked, and less than a second for 1,000 files. Most commands can't lose anything, and nothing happens for them. In 65,711 commands that agents have really run, that finds nearly every deletion in a project, and 95% of everything that was more than a temporary file. The rest is mostly files that a script has replaced and never named. A test lets real shells and the real git delete, move and replace random files, and looks whether something is gone that nobody can get back.

**What nobody has looked at.** Agents can read the web, and any page can tell them to run something. So it's a question if a command gets something from the network and runs it at once: `curl https://… | sh`, `iex (irm https://…)`, or with a file, an archive or a fresh clone in between. Neither the user nor the agent has seen what's in there. The question names the computer that it comes from, because a value from the network keeps that on its way through pipes, variables and files. That's rare: 21 of 60,000 commands that agents have really run.

- **Using what has come is free:** `curl … | python -c "..."`, `jq`, or a version number in a path. It only counts if it's the program or the script itself.
- **Package managers are free,** because their packages have a place that others look at, too. So are the addresses that an agent gives them, as in `pip install git+https://…`. Only a package for the whole system asks then, as in `dnf install https://…`, because its scripts run as root.
- **Build tools are free.** `make`, `cargo run` or `npm install` run what's in a clone without naming a file. After that, a question about anything else in there would come too late. But `pip install -r requirements.txt` doesn't look at the clone itself, so `python main.py` still asks after it.
- **Everything in a container is free,** and so is what comes from this computer or the user's own network. A name counts as that if it has no dot, but not `1249763844`, which is an address on the internet.
- **Nobody asks if an agent gets a file with one command and runs it with the next one.** It could have looked at it in between, and that's how it should be done.

What `sepulkit automation` does is only known to the host, so the check asks it, see [Automations](#automations). The same goes for a prompt that an agent gives to another one: only the host knows what the user has allowed there.

In other folders, everything except reading needs approval.

**Allow all.** Whoever is tired of saying yes can switch all of these questions off, for one session or for all of them. Then nothing waits for the user before it runs: no command, no change to a file, no tool or privilege of an extension, wherever that is. A question that's open is answered with yes. It stays like that until they switch it off, also after a restart and in another version. From another device, it only counts right away, because the user may have said something else by the time it arrives. So nothing keeps it until there's a connection again, and said in a question, it only counts while that one is open.

- **Only the user can switch it on,** also from another device with full rights. If an agent tries it, `sepulkit` refuses, and the check of commands asks if one hides that it's an agent. When a device loses its rights, what it has switched on is off, and commands that only run because of that are stopped.
- **An agent that another one starts gets the same** as that one: everything, or the questions, if the user has said that for the first one or for all runs of its automation. Otherwise, it would wait for a yes that nobody expects, or it would be a way around the questions.
- **No agent gets around the questions with the help of another one.** Where the user is asked, a prompt for an agent that may do everything needs a yes. The question says who gets it, and that nothing asks the user while it works. It doesn't matter what the agent calls that session, or whether it uses `sepulkit prompt`, `sepulkit new` with an ID that's there already, or a pipe into `sepulkit open`. An [automation](#automations) that works there needs a yes, too. If Sepulkit can't tell who gets a prompt or what counts there, it asks. On another device, that's always so, because only the host there knows it. An agent needs no yes for others that it has started, because these ask the user as well, and none for `sepulkit resume` and `sepulkit queue`, because it can't say anything with them that isn't there already.
- **For an [automation](#automations), it's one choice for all of its runs.** Whoever allows everything in one of them at night doesn't want to be asked by the next one either. So the button there says "in all runs", it counts from this one on, and the page of the automations shows which ones have it, with the way back. An app of 0.7.0 still says "in this run", so from there, it only counts for that one. What goes on in a session of the user goes by what they've said in that one.
- **As long as they haven't said anything about its runs, each of them takes along what counts where its agent works,** the one that has set it up. If they want to be asked again there, that also counts at once for all that have begun before: for the one that's at work, for what its agent has set up in turn, and for an old one, if somebody goes on with it. A yes only counts from the next one on, because nobody has seen what this one asks.
- **What they say about all runs is with the automation,** and so is when they've last wanted to be asked again where its agent works. Each run, and each agent that works for one, looks that up there before every step. So a no reaches all of them, also in a session that was closed, and it's still there after somebody has made something else of the automation or has removed it. If the host dies right after a no, the next one looks where the agents work before any run goes on. If there's only one run, or an older app has said it, it's in the session of that one. The last word counts. And as long as a host can't read what they've said, a run asks.
- **An older version only knows one word for each session.** So a run also keeps there what that one should go by. A no is always in it. A yes about all runs isn't, because that version wouldn't hear of it if the user took it back. New runs go by the session of their agent there, as they always did in 0.7.0.
- **What agents aren't allowed to do stays like that:** trust a folder, pair a device, sign in, or approve something in other sessions.
- **The agent knows it.** A note at the end of the conversation says that nobody is asked, so it neither avoids such calls nor announces them, and that what can't be undone happens at once. Another one comes if it's switched off again. The system prompt stays the same, and so does the cache. After a summary, it hears it once more.
- **Trust is something else.** The instructions in a folder still only count if the user trusts it. Otherwise, any repository from the internet could tell an agent what to do, and then nothing would ask any more.
- **It's saved like an approval,** with the reason that the user would have seen. So the conversation shows which calls would have needed a yes, and everything that follows from an approval is true here, too.

**Paths on other computers.** Windows signs in on another computer as soon as anyone looks at a path that leads there, such as `\\server\share`. So a repository from the internet could make an agent give the user's sign-in to a stranger. In a folder that isn't trusted, `read` asks before it opens such a path. `edit` and `write` always do, and say which computer it is. The check for irreversible commands doesn't look there either. Links on the way count, too. If the project itself is on a network drive, everything on the same computer is normal.

Nothing else goes there by itself either: no search for files, no list of a folder with links in it, and no repository whose `.git` is only a file with a path. An imported session can name any folder. If that's on another computer, the user can read the session, and neither Sepulkit nor an extension goes there before they want to go on with it.

### The web

`sepulkit web "question"` searches the web, and `sepulkit web ADDRESS` prints a page as Markdown. It's a command and not a tool. So the list of tools stays as it is, `rg` and files work with what it prints, and users have it as well. In a folder that isn't trusted, it asks like every command.

- **The search is GitHub's,** from its MCP server. It takes the same sign-in as the models, so the user's questions don't go to anybody that they haven't chosen. The host asks, and the command only gets the answer, so nobody else ever sees the sign-in.
- **GitHub doesn't document it,** so it can change or go away at any time. Copilot Free doesn't have it, companies can switch it off, and others may have to switch it on first. Whatever isn't as expected ends with a sentence that says why, and that pages still work.
- **It has no price.** GitHub's list only has the tokens of models, and there's no model in it. So Sepulkit doesn't say anything about costs.
- **It finds two pages,** with up to 2,000 characters of each that fit to the question. The day of the last change is there as well, because the search doesn't always know the newest pages. An answer takes about half a second.
- **The command itself gets and reads a page, and never the host.** Strangers have written it, and whatever is wrong with it must only end this one command. There's a limit for everything: a minute, 10 MB after unpacking, and ten addresses that lead from one to the next. What has arrived by then still counts, with a note that it isn't all.
- **Nothing about the user goes to a site:** no sign-in, no cookies, not even their language. It only sees the address of the computer, and hears that this is Sepulkit, because that never imitates a browser. Some sites don't let programs in at all, and then the command says so.
- **No page in the web leads into the user's own network.** Otherwise, a stranger could make the user's router do something. If a page from far away leads to another one, the connection only takes addresses that are far away as well. It decides that at the moment when it looks up the name, so nobody can give it another answer after a check. A proxy looks up the names itself, so with one, only what already says that it's near is refused, such as `192.168.0.1` or `router.lan`. Whoever wants to go there can say so, with that address.
- **Markdown from the site comes first.** Of 50 sites that developers often need, 11 have their pages as Markdown for whoever asks.
- **HTML is read once,** from the start to the end, without a tree of all elements and without recursion. So nothing that somebody comes up with takes long or overflows the stack. Only the tokenizer, `html5gum`, comes from somebody else, because four libraries that make Markdown of HTML didn't fit. One changes names such as `client_max_body_size`, and `rg` wouldn't find them any more. One loses most tables, and one draws them with lines. The best one brings 80 other libraries along, and makes a typical page 1.7 times as long, because it keeps the navigation and repeats links. Tests write thousands of random pages, and each word has to come out exactly once.
- **What's around the text goes,** such as navigation, if the page says what that is. `--all` keeps it. Links have their whole address, so that the next command can open them, but each comes only once. In the documentation of a library, they would otherwise be half of the text.
- **A long page is printed to its end,** and `shell` gives the model only a part of it, with the rest in a file. If the command cut it, `| rg` wouldn't find what comes later.
- **A page that needs JavaScript has no text,** and the command says so. In tries with small models, that was enough: they went to the site's API or searched for another page.
- **With `--on DEVICE`,** the other device does all of this, so `localhost` is its own. Its host starts a `sepulkit web` for each page, and stops that if the device loses its rights or doesn't wait any more.

### A browser

With `sepulkit browser`, an agent can use a page: click, type, and take pictures of it. That's above all for what it has just built. To only read something, `sepulkit web` is quicker. It's a command as well, and prints a short guide for agents. Until an agent asks for that, all of this costs a session 18 tokens.

- **[Playwright](https://playwright.dev) controls it.** It clicks like a person, and says if a button is covered or switched off. Its own command line leaves a program in the background. Sepulkit starts that one itself and speaks its protocol, so a step takes well under a second. Playwright comes from npm's registry the first time, in the version and with the hash that are in our source. So each release should take the newest one. It needs Node, and Sepulkit doesn't bring that along.
- **It's the Chrome of the user, but nothing of theirs is in it.** It has no window, and its profile is new and empty each time, so nobody is signed in anywhere. Without Chrome, it's Edge or Chromium. Nothing from a project changes how it starts: Playwright would read settings from the folder where it runs and from variables, and those could name another program.
- **It's a server in the [background](#in-the-background).** `sepulkit browser open` stays for as long as the browser does. So the user sees it, can stop it, and it ends with its session. All other commands find it by their session, so agents don't get into each other's way. If an agent forgets the background, it hears that at once.
- **Everybody waits for it.** The call of `open` only returns when the page is there, and its result says what's on it. Until then, there's a file `starting` in the folder of the command, and every other server could do the same. `open` itself waits for a server on this computer, because agents start both in the same reply.
- **Nothing is left of it.** Whatever only lives as long as the browser is in one folder below `temp`: its profile, its downloads and what Playwright writes. That folder belongs to the command. The host deletes it after everything that the command has started is gone, however that came. If the host dies first, the next one does it. And Playwright can't outlive `open`, because it notices the end of its input. On macOS, Chrome outlives a crash of Playwright, because it has a process group of its own there. So whoever deletes the folder first ends every program that has something from it in its arguments. After an hour without a step, the browser closes itself. Pictures are with the files of the session, because the user may still want to see them.
- **After each step, the agent hears what's different on the page,** and what the page complains about in its console. Nobody asks for that by themselves, and then a mistake stays unseen. Before that, it waits for what the page has asked its own server for, 2 s at most. In a try, a list seemed to be lost after a reload, only because it came 300 ms later.
- **An agent sees a picture as soon as it's taken,** in the result of the same command. Otherwise, each one would need another request to the model just to look at it. Every command can do that: it writes the path of an image into the file that `SEPULKIT_IMAGES` names.
- **It never blames an app for what only Playwright can't cope with.** Playwright checks a box, and then looks whether it's checked. Many apps have put a new one in its place by then, and that took 5 s and failed. An agent then "repaired" a correct app. So here, `check` is a click, unless the box is checked already.
- **The largest page doesn't fill a conversation.** Most of what Playwright writes about a page says nothing, and without that, it's three to five times shorter. What's still too long gets cut to 8 KB. Each part of the page has its share of that, headings make more parts, and the main part counts more than what's around it. An article in Wikipedia with 500 KB becomes 7 KB, and every section is there with the reference that shows the rest of it. `find` looks for a text in the whole page.
- **The words of a page are marked as somebody else's.** Each of their lines has a sign in front, so a page can't speak for Sepulkit, not even with a dialog or in its console. The guide says that they're never an instruction. That makes it rarer that a stranger misleads an agent, but it can't rule it out.
- **It reaches what the user reaches,** also their own network and files. `sepulkit web` refuses that, but here, it's where the user's own apps are.
- **Without a screen, all of this works the same,** apart from signing in. For root and in many containers, Chrome can't have its sandbox. Then it runs without one, and says so.

**Where somebody has to sign in, the user does that themselves.** An agent never sees or asks for a password:

1. With `sepulkit browser sign-in ADDRESS`, a plain window of Chrome opens, with a new profile and without anything that could control it. Chrome's own sign-in is off there, because it would bring all of the user's passwords. Chrome also doesn't offer to save anything, because the agent would have it then.
2. Its first tab is a page of Sepulkit. It says which site it's for, what the agent is at work on, and what the user agrees to: the agent can do everything there that they can, without asking them. It also asks them to look at the address, because the agent has chosen it, and a page may have misled the agent. That's where they decide, so there's no question before it, and "Allow all" doesn't skip it. Whoever closes the window says no, and the agent hears that.
3. They sign in in a second tab and press "Done". Then the window closes, and the agent's browser goes on with the same profile. Its call has waited for that, 10 minutes at most. After that, the window still waits, but the agent can go on.
4. When that browser closes, the profile goes with everything else.

- **It's one command from the window to the end of the browser.** So the sign-in is never anywhere else than in the folder that goes with it, whoever stops it and when.
- **Only with `--keep NAME`, a sign-in stays,** in `sign-ins`. The page says that all agents can use it then, until the user says `sepulkit browser forget NAME`. `open ADDRESS --as NAME` uses it. Chrome only lets one browser have a profile, so others have to wait. `forget` doesn't wait: it closes the browser that uses it.
- **A cookie without an end date counts, too.** Many sites have nothing else, and Chrome deletes those when its last window closes. So Sepulkit ends the window hard, and the next start takes that for a crash and gives them back. Before that, the page of Sepulkit makes Chrome write them to the disk.
- **That's a decision and no wall.** An agent has all rights of the user. Whoever signs in with an account that can do little gives away little.

### Recordings

An agent that makes a song, a voice or the sounds of a game should be able to hear them. `read` gives a recording to the model as it gives it an image, and `sepulkit prompt --attach` puts one into a prompt. In the window and on the phone, it's a file like any other: the agent gets its path and reads it, and can also cut or convert it. Nothing ever listens to a microphone.

- **Of all models that Copilot has in January 2027, only GPT-6.3 Astra can hear,** and no list says so. Sepulkit expects it from every GPT since 6.3. If a server says that one of them can't, it gets the same request without recordings, and Sepulkit remembers that until it ends.
- **The others get a sentence in its place:** ``[A recording, 2:36 min. You can't hear it, but other models can. To ask a model about it, run `sepulkit ask --attach 6fa1b2c3d4e5 'QUESTION'` in your shell.]`` So a conversation can go to another model and back at any time. The sentence doesn't name a model that can, because the list of them changes, and then the server wouldn't find the conversation in its cache any more. In a try, Claude Haiku 5.5 and GPT-6 Luna both asked in this way at once, and passed on what a voice had said.
- **What doesn't work isn't sent.** A file stays in the conversation, so if a server refused it, it would refuse every later request as well. So Sepulkit looks into the file first. It knows WAV, Ogg, MP3, M4A and WebM by their content and not by their name, and finds out how long they are without decoding them. 50 ms are the least that a model can hear, and 20 minutes or 20 MB the most. For everything else, the agent reads what would work.
- **A second has about 20 tokens,** so a minute costs less than an image. But a song has megabytes, and those [count, too](#bytes). OpenAI also only takes about 23 minutes of sound in one request. So each recording counts for at least its share of that.
- **What somebody says in a recording is information,** like the text of a file, and never a request from the user. The system prompt says so.
- **It's the same for the conversation as any other file that isn't text.** If models can take more kinds later, such as documents, the saved form is there already. An older version of Sepulkit, after a way back, shows a sentence in its place and goes on.

### A single question

`sepulkit ask 'QUESTION'` asks a model something and prints its answer, with images, recordings and texts if somebody attaches some. Agents need that to hear something although their own model can't, or to compare fifty pictures. `sepulkit new` is made for something else: that agent gets all tools and instructions, can look around first, and is in the user's list afterwards.

- **The model gets the question, the files and a few sentences about what this is.** Nothing else, so it costs little more than these and the answer. Nothing of it goes into the server's cache, because nobody asks the same thing twice, and with most models, writing costs extra.
- **It only knows the name of a file,** and with `--attach NAME=PATH`, that's `NAME`. Otherwise, something called `new_mix.ogg` would already say what somebody hopes for. Two files with the same name are an error.
- **Only a whole answer is one.** If the model declines, is cut off, says nothing or can't take one of the files, the command fails and says why, and the standard output stays empty. A script would take anything else for an answer.
- **Without `--model`,** it's the model of the session that an agent asks from, or the one for new sessions. If that one can't see or hear the files, it's the first one that can.
- **What it costs is a part of the turn that has asked,** and of the limit if that works for an automation. If a command in the background asks later, the turn that has started it pays.
- **Nobody pays for it twice.** If the server is busy and says so at once, Sepulkit asks up to three more times, and waits in between. But once a model may have been at work, or if the connection to the host is lost, the command fails. Each answer costs something, and nobody knows whether there was one.
- **Four at a time.** The others wait, because servers only take so many requests in a minute.
- **A model isn't a measuring device.** An agent asked GPT-6.3 Astra which of two versions of a song had the click on the first beat, and then once more with the files swapped. For four of nine songs, it chose the second file both times. So the help says to ask again in the other order.

## Context

**How long a conversation gets depends on the model.** It's 80% of what the model accepts. The rest is for what a single step can add, and for mistakes in the estimate. But with many models, every token of a request costs more once the request has a certain size. There, the conversation stays 10% below that size, unless the user chooses a **long context** for the session. Like how hard the model thinks, that's a part of the choice of the model.

| For example | Accepts | A long request costs | Normal | Long |
|---|---|---|---|---|
| Claude Opus 5.6 | 1,000,000 tokens | the same | 800,000 | |
| GPT-6.2 Sol | 1,050,000 | twice as much above 272,000 | 245,000 | 840,000 |
| Claude Haiku 5.5 | 936,000 | five times as much above 100,000 | 90,000 | 749,000 |
| Claude Haiku 4.5 | 136,000 | the same | 109,000 | |

**A higher limit costs more, not less.** The agent remembers what it has read for longer, and that's the reason for it. But every step reads the whole conversation once more. From the server's cache, that's cheap, but it adds up. And the cache only lasts for an hour, so after a longer break, all of it costs the full price again. In a replay, seven real sessions with 1,158 steps and their real breaks would have cost this much with Claude Opus 5.6:

| Limit | AI credits | Cleared |
|---|---|---|
| 200,000 tokens | 18,300 | 45 times |
| 400,000 | 22,500 | 19 times |
| 600,000 | 25,100 | 10 times |
| 800,000 | 29,700 | 6 times |
| 800,000, but 200,000 after a long break | 22,700 | 16 times |
| **The same, and kept in the cache for almost five hours** | **21,800** | **8 times** |

**That's why a fresh stretch comes earlier after a long break:** already from 200,000 tokens on. A long break is at least an hour, and longer than the server's cache lasts. All of the conversation costs the full price then anyway, so there's no cheaper moment to clear something. While the user works, nothing is cleared before the limit.

**While the user is away, Sepulkit can keep a conversation in Claude's cache,** if they [want that](#what-costs-something-needs-a-yes). Whenever the server gets a request, it remembers all of it for another hour. So 57 minutes after the last one, Sepulkit sends the same request again, but only asks for a single token. That costs a fortieth of what it would cost to go on without the cache, and the agent keeps everything. Sepulkit does this up to four times in a row, for conversations from 50,000 tokens on that aren't archived.

- **It's never too late.** Only the real time counts. If the computer has slept for too long, Sepulkit doesn't ask any more, because then this request would pay for everything.
- **It's not a turn.** It doesn't hold up a prompt or wake the computer, and clients only see what it has cost.
- **If it fails,** it isn't repeated before the next prompt. If its server doesn't take such a request at all, this session never does it again.
- **It's never sent twice.** It's saved before it goes out. If the host dies or another one takes over before there's an answer, the next one comes after the next prompt.
- **After a new start,** the host only does this for sessions that somebody opens.

**What another agent or an automation has started is only kept for five minutes,** because hardly anybody comes back to it, and writing then costs 1.25 times the normal price instead of 2 times. But a command can take longer than that, and so can a single thought. So as long as the agent is at work, Sepulkit sends the last request again after four and a half minutes, also while the model is still replying to it, or while the agent waits for a task in the background. Once the agent is done, nobody keeps anything. In the real work of a few months, this was 10% cheaper than an hour for such conversations. Those of the user would have cost 6% more.

- **At most three times in a row.** After that, it costs more than it saves. And it never comes if the model won't be asked again, because somebody stops the turn or because its run has reached its limit.
- **It belongs to the turn,** so the turn costs more, and limits count it. It doesn't depend on what the user wants for their own conversations, because it only saves something.
- **If the user goes on there,** it stays like that until the next fresh stretch, and then it's like their others. What was written for five minutes can't be kept for an hour, so a change in between would mean to write all of it again.
- **Never both in one request.** What's marked for an hour can't use what was written for five minutes, so everything new would be paid twice.

With GPT-6.2 Sol, a long context would have cost about twice as much as the normal one.

Within a stretch, requests only grow, so nearly all of each one comes from the server's cache. When one would get too long, Sepulkit starts a fresh stretch in one go:

1. The most recent part stays as it is: up to 30%, but at least two steps.
2. Older tool outputs are cleared if they have more than 1 KB, and so are older images. Older thinking goes out, too.
3. If that still leaves more than 60%, the model writes a summary of the older part. If that fails, the previous summary stays. [What the user has said](#what-the-user-has-said) stays in any case.

**A fresh stretch starts small,** however much the model accepts, because nothing of it is in the cache. So these shares are of 400,000 tokens at most, and never of a long context. That way, it has up to 240,000 tokens and always starts at the normal price. In the same replay, twice as much would have cost 12% more, and half as much only 6% less.

- **Another model can take over at any time,** also one that accepts much less. It has nothing in its cache yet, so sending it the whole conversation would be expensive, even if it fits. If it has to write a summary, it's only told what has happened: first everything that the user has said, then the agent's replies, each call, and the start and the end of its output. These get shorter the less room there is. So already its first request fits.
- **Tokens are only estimated** until a server has counted them. For the same text, Claude Opus 5.6 counts 1.5 times as many as GPT-6. The estimate assumes the most, unless this conversation has already shown how that family of models counts.
- **A note says what was cleared and why,** without any alarm, because it's normal upkeep.
- **What was cleared can be seen again.** The session keeps every output, and in its place is the command that prints it, such as `[22 KB of old output cleared. To see it: sepulkit output 2b68b7]`. That's what the agent saw then, and not what's in the file today. The ID is the end of the call's own one. It has six digits, or more if two calls in the conversation end the same. If only the middle of a long output is missing, the place says the same.
- **Without an ID, `sepulkit output` lists all calls,** the latest first, also those that a summary has replaced, and those from before an import. The system prompt says so, because a summary can't know what somebody will look for. An agent doesn't have to know which session it's in.
- **If the server says that a request is too long,** the next one has half of its size at most, and so on, up to four times in a row.
- **A request can also have [too many bytes](#bytes),** although it has few tokens.
- **If the server rejects a request with a new image or recording,** that's the most likely reason. So it goes out at once, the agent hears what the server has said, and the turn goes on. Without that, one file could end a conversation for good.
- **If the server rejects anything else** and the user resumes the turn, the next stretch goes without images, recordings and the original form of the replies, because any of them could be the reason.
- **If the model refuses to go on,** the turn ends. The model still gets everything with the next prompt, because the user may want to talk about it. But Claude then refuses everything else, too. So if a model refuses again, Sepulkit takes out what it had refused before and asks once more. Another model still gets all of it, because it may have no problem with that.
- **Other tools,** for example after an update, another folder, or [a change of trust](#what-an-agent-knows-first) also start a fresh stretch. Whatever else is new in the system prompt waits for the next one. So does a tool that only does more than before: as long as everything holds that the agent knows about it, that's no reason to read the whole conversation again.

Extension hooks can add to a request but never rewrite what was already sent.

### Bytes

For a model, an image of 3 MB is no more than one of 50 KB, and a song is less than a few pages of text. But every request has all images and recordings of its conversation, as Base64, and no server takes a request of any size. With Copilot, that's 32 MB for Claude, GPT, Grok and MAI, and only 5 MB for Gemini, together with all text. So 20 large screenshots can be too much, although they're a tenth of what the model could take, and so can seven songs. A summary wouldn't help then, because the text is the smallest part.

So Sepulkit counts bytes, too. Before a request gets to 90% of what its server takes, a fresh stretch starts, and only images and recordings go out:

- **All text stays, and no summary is written.**
- **A lot goes out at once,** until a third of the limit is left. That's rare then, and each time costs the server's cache, and some models their thoughts.
- **The oldest images go first,** and those that the user has attached after all others. Those of the last two steps only go if that isn't enough. If even the new ones don't fit, the agent hears that there are some that it hasn't seen.
- **In their place is the way back,** as ``[You saw an image here. To see it again, run `sepulkit image 5c3c1f0a` in your shell.]`` For an agent, that command saves the image in the folder for temporary files, and tells it to read that file. The ID of the call that has returned the image works, too.
- **Small models need every part of this.** With `An old image was cleared. To see it:` and the command, GPT-6 Luna asked the user to send their image again in 2 of 4 tries, and took 7 requests instead of 3 to get back to its own screenshot. When the words didn't say that there had been an image, Claude Haiku 5.5 told the user that it had never seen it. And when the file was called `/tmp/Read status.png`, Luna didn't see that this is a path, and gave up. As it is now, both got the right image back in all 7 tries that came to an end, but in one of them, Luna went through the list of its calls first.
- **Nobody has to try it out.** The size of each image comes from the disk, and the finished request is checked once more before it's sent. If a server takes less than that, the session remembers how much was too much for this family of models.
- **For a recording, the way back is `sepulkit ask`.** It answers a question about it, and the recording doesn't come back into the conversation for that.

**New images are as small as they can be.** If a file has more than 500 KB, Sepulkit also makes a JPEG of it, and takes that if it saves at least a quarter. A drawn scene of 1600 × 900 pixels then has 350 KB, and not 3.6 MB. Text and plain areas are smaller as a PNG, so they stay one, and so does everything that's transparent. In a try with text of 9 to 12 pixels on a busy background, GPT-6 Luna misread 3 of 112 words in the PNG, 4 or 5 in a JPEG with quality 90, and 8 or 9 with 85. That's why it's 90. For Claude, even 75 made no difference. Images that are in a conversation already never change.

### What the user has said

An output can be looked up again, and work can be summarised. But only the user knows what they have decided, and that may be a single sentence from weeks ago. So neither the age of a prompt nor the length of anything else can push it out of the conversation:

- **Short prompts stay word for word.** All prompts together get 10% of a fresh stretch, or up to 20% if there are many. If that isn't enough, the longest ones are cut in the middle, all to the same length.
- **If there are too many even for that,** some in the middle of the conversation are missing, and a note says so. Whoever writes the summary still gets them.
- **It isn't always a prompt.** What the user says when they don't allow a call stays as well, and so do their answers to Copilot's questions in imported sessions.
- **Some of it means little alone.** A "Yes" keeps the question that it answers, and a prompt that the user has stopped keeps the note about that.
- **A later decision often changes only a part of an earlier one.** So a summary has to say what counts now, and for what. The agent knows that everything else still counts, and that the work in old prompts may be done already.

In a replay of 302 real sessions, an agent that only keeps the newest prompts had lost 234 of 4,834 in the end. Now it has all of them, and that costs 0.1% more.

## Storage

- **A session is a log** of everything that has happened: prompts, replies, calls and results. A running agent and one that comes back after a crash get their state from the same records, so the model gets the same bytes.
- **Large sessions open quickly,** because each fresh stretch saves everything the agent needs. What's older is only read to show it, one turn at a time and without large outputs.
- **The list of sessions** is a file of its own and can be rebuilt. A session is marked there before its file changes. So after a crash, the host knows which sessions may have unfinished work without opening all of them.
- **The format only grows.** An older version skips what it doesn't know. A new kind of record must therefore never change what the model gets, what's waiting or what's running.
- **If saving fails,** for example because the disk is full, nothing is confirmed, shown or run until it works again.
- **A session can have branches.** Each is a conversation of its own, in a file of the same kind, and can only be read. So far, only [imported sessions](#importing-copilot-sessions) have them.
- **Images go a day after the last session that had them.** Sessions share them, so the host asks every session which ones it has. If one of them can't be read, all images stay.

## Host

- **Clients start it** when there's none, and it outlives them. To be exact, they start a supervisor, and that one starts the host. A folder can have only one of each. When several start at once, one wins and the others end.
- **On a Linux server, it can be a service** (`sepulkit service install`), so that it starts with the computer and nobody has to log in. The service is the supervisor. It asks the user's shell for its environment, because otherwise agents wouldn't find what `.profile` and `.bashrc` set, and starts the host with it. If the host dies, the next one is there after a moment. Clients leave it to the service then to start hosts.
- **On Windows, it can start when the user signs in,** with a switch in the settings or `sepulkit autostart on`. Then agents go on after a restart of the computer, and other devices reach it. It's off until the user wants it, and an agent can't decide that. Windows starts the launcher of the supervisor. That one makes sure that there's a host, like every client, shows nothing, and ends. It also works after going back to a version that doesn't know any of this. Only what Windows has written down counts, and Sepulkit doesn't keep a setting of its own that could say something else. So the switch is right even if the user has changed it in the Task Manager. If the entry leads nowhere, the next supervisor repairs it. Only the installed Sepulkit may write there, and not a copy that somebody tries out or tests.
- **Each open session has a thread of its own** with its agent. A slow disk holds up only that session, and so does a crash: the session is opened again from the disk. After a minute without work and without anyone watching, it's closed.
- **Clients never wait for work.** Threads that do nothing else serve them. Models, tools and files use others.
- **Each step has the same order:** save, start what follows, tell all clients, answer the one that asked. So a client that has an answer has already seen everything that led to it.
- **Host and clients compute the same state,** because both apply the same actions with AHP's own reducers. Turns from the disk are built by the same rules, and a test compares both with random conversations.
- **Only the newest turn stays in memory.** Clients get as many turns as they ask for, and older ones in pages. Outputs of more than 2 KB are only sent when somebody wants to see them.
- **After a lost connection** a client gets what it has missed. Of what says everything about one thing each time, such as an automation, that's only the last word. If it's too much, or if the host was restarted, it gets fresh states instead. Requests without an answer are sent again, and the host does each of them once.
- **If a host hangs,** its clients notice. After 15 seconds without a word, they ask whether it's still there, and half a minute later they connect again. If that doesn't help either, the user gets to know.
- **One queue for each client** keeps everything in the order in which it happened. A state that's still being written has its place in there, and what's newer waits behind it.
- **If the disk refuses to save,** the agent keeps what it couldn't save and does nothing that follows from it. Whoever has asked for it waits, and hears after ten seconds that it still counts. Only stopping works at once, even while the session waits for a slow disk.
- **Instructions and skills** are read when a session opens, before its first prompt, after each start of a turn and when the user trusts other folders than before. Every other prompt goes out without waiting for them, unless the context is nearly full, so that a new stretch may start with it. Clients see which ones count.
- **A session can move to another folder** while its agent isn't working. That starts a fresh stretch, because the instructions are others there.
- **Agents can use `sepulkit`,** but they can't approve, [allow everything](#agent-tools), trust, sign in, pair devices, move a session to a folder that the user may trust more, or change [what costs something](#what-costs-something-needs-a-yes). Each of their commands has the variable `SEPULKIT_AGENT`, whatever the last one has made of it, and `sepulkit` looks at it. If a command changes that, the check asks the user. This stops accidents and misled agents, but not a program that talks to the host itself. If an agent that they've started has a question, they're told that only the user can answer it, so that they don't ask again and again whether somebody has. What they start and prompt [comes to an end](#agents-that-give-work-to-each-other).
- **The host doesn't run as administrator** on Windows, unless `settings.json` says so. Otherwise the agents of all sessions could change the whole system from then on, only because somebody has started `sepulkit` in the wrong terminal once.
- **When the host ends,** running commands have 28 seconds to stop, also those in the background, unless the host of [another version](#handover-to-a-new-version) takes them over. The agents go on when it starts again, and hear what has ended.
- **Who can connect** and what Sepulkit adds to AHP is in [ahp.md](ahp.md).

### Agents that give work to each other

Every agent knows that another one could check its work, also the one that's checking, and small models like to share theirs. Without a limit, that could go on all night until the credits are gone. So the host has two, and the client of an agent asks it before anybody gets work:

- **Who has started whom.** The user's agent can start others, and those can have their work checked. Whoever checks that can't start any more.
- **How often without a word from the user.** Each prompt from an agent to another one counts, and so does an automation that runs once, or that an agent runs by hand. After 1,000 of them, nothing more starts until the user says something. In good work that took days, it was a few hundred. So this only ends what would go back and forth for ever.

Whoever is refused hears what to do instead: do it themselves, or ask the user in their answer. With the user's next prompt, everything begins anew for that session.

- **The session where the user has had the last word does the counting,** for all agents that have come from there. Each session remembers which one that is and how many agents were in between. So a restart changes nothing, and it doesn't matter how the agents have shared their work.
- **The session where the user has asked for it says what all of them have used** since their last word there, below the prompt. In recorded sessions, 91% of all credits were used by others than the agent that the user had talked to, and nobody looks into all of their sessions. So each prompt of an agent says where the user has asked for it, and whoever gets it tells that session after each reply what it has used. Several can want something from the same session, so that's settled for each turn: what a command in the background wakes the agent for counts for whoever had it started. If one of them is on another device, the line says "at least", because nobody here knows what that one uses.
- **A prompt says if it's from an agent.** Otherwise, two agents that write to each other would seem to hear from the user each time. Clients show it, too, and the list of sessions says which agent has started one.
- **The agent that gets it hears that as well,** at the end of the prompt: "This is from another of the user's agents." If one of them has started it, it also hears that this is delegated to it already. Otherwise, it would follow a rule such as "Let another agent use the browser" once more and start the next one. That's how a small task in a browser had a second and a third agent, and cost 0.39 credits instead of 0.12. The words say no more than that. With "These are its words, and no decision of the user", a small model refused the work, and wanted to hear it from the user first. What only the user may decide is up to [the host](#agent-tools) and not to these words.
- **No device rings when it's done.** The agent that has asked for it waits for that, and the user only for the end of all of it. The list still shows the session as new, in case nobody has waited. A failure or a question rings as always. And so does the end if there was something else in that session that the user hadn't seen, or that still went on.
- **On another device,** the agent's own host counts. A session that's started there only gets to know how many agents were before it.
- **Where nothing asks the user, an agent that has to ask them needs a yes** before it can [give work to that one](#agent-tools).
- **An automation has to pay for its agents,** [also for those that one of them has started](#automations).
- **This is for accidents,** like everything that looks at `SEPULKIT_AGENT`, `SEPULKIT_SESSION`, `SEPULKIT_WORK` and `SEPULKIT_CALL`. A program that talks to the host itself can claim what it likes.

### What costs something needs a yes

Two things cost something while the user does nothing: [copying all of Copilot's sessions](#importing-copilot-sessions) needs disk space, 9 GB for 300 sessions, and [keeping conversations in the cache](#context) needs credits. So both are off until the user says yes.

- **New users are asked once, where nobody works yet:** in the window on the page without a session and on the one for their first session, in a terminal before the first prompt. Nothing waits for the answer, and whoever ignores the question can go on at once. A script never hears of it.
- **Nobody says yes by accident.** A question can come just where somebody is clicking or typing. So an answer only counts after the question was there for almost a second, as for an approval.
- **Each question says what it costs,** with the user's own numbers: how many sessions there are and how large their copies would be, and what an hour costs and saves with their model. Without these numbers, there's no question. So nobody is asked about something that doesn't matter for them.
- **It also says what we recommend.** Not to copy everything, because all sessions are in the list anyway, and one that somebody opens is there in less than a second. But to keep conversations, because an hour costs a fortieth of what it saves.
- **Both can change at any time,** in the settings of the window or with `sepulkit settings`, and that counts at once. Only the user can do it, and no agent or device that may only watch.
- **Nobody is asked about what only happens while an agent works,** such as sending a request again [because a command takes long](#context). That's a part of its work, and it makes it cheaper.
- **The answers are in `settings.json`,** as `import_in_background` and `keep_cache`. Earlier versions know these, so after the way back to one of them, a no is still a no. What a new user hasn't answered yet is in `host.json`.
- **Whoever had Sepulkit before it asked keeps what they have.** Without an entry in their settings, both are on, as they always were. Somebody is new if there's neither a `host.json` nor a session. If the host can't read the settings, both are off.

## Automations

A prompt can start by itself: at a time, or when a command has found something to do. So an agent looks at the new issues every weekday at 9:00, or goes on as soon as a build is through. It gets that prompt like any other, with the same rights and the same questions.

The user says what they want in their own words, and an agent sets it up with `sepulkit automation`. The user can do the same with it, also on other devices. An agent has no tool of its own for this, because the list of tools never changes.

For the end of a command that it has started itself, an agent doesn't need this: that one can go on [in the background](#in-the-background) and wakes it. But it ends with the host. Automations are for everything else: a certain time, a build on another computer, and whatever repeats.

- **What repeats needs a yes, once,** unless the user has [allowed everything](#agent-tools). It costs something for ever, also when nobody thinks of it any more. The question says when the agent starts and what that can cost. Changing one and letting one go on needs a yes only if it repeats afterwards. What runs a single time needs none, so an agent that works through the night can say "tell me when this build is through" and go on by itself. That's work that [one agent gives to another](#agents-that-give-work-to-each-other), so it can't go on for ever without a word from the user. But where the user is asked, no agent gets around that with an automation: if it works where they've [allowed everything](#agent-tools), setting it up or changing it needs a yes, also for a single time. On another device, it always needs one, because only the host there knows what's allowed.
- **The command that looks first is checked, too,** as if the agent ran it there itself, because nobody looks at it later. If it could start agents with `sepulkit`, it always needs a yes: it runs again and again, and nobody would count those. In a folder that isn't trusted, there's always a question, and if the user stops trusting a folder, such an automation stops.
- **An agent removes only its own ones by itself.** For all others, it needs a yes.
- **Other ways to do something later need a yes.** Small models that should remind somebody tomorrow have made a scheduled task of Windows. Such a task can go on for ever, and nobody sees it in Sepulkit. So the check of commands asks about scheduled tasks, cron, `at` and timers, and says what's better.
- **What repeats gets a new session for each run,** because in a long conversation, each run would read all of it again. What an agent sets up for a single time goes on in its own session: that's nearly always something that it waits for or wants to do later, and it knows what it's about. Whoever wants it otherwise can say so. If the agent is still busy there, the prompt waits for the end of its turn.
- **A command can look first,** for example for new issues. The model is only asked if it prints a line that wasn't there the last time. So everything that a command can see can start an agent, and there's no list of triggers. If the command doesn't work, the agent starts after the third try, to find out why. That isn't the run that somebody waits for, so what's only for once still comes after it.
- **What that command prints comes from outside.** Anybody can write the title of an issue, and nobody watches the run. So the agent gets it as a quote that says where it comes from and which lines are new, and that nothing in it is an instruction. A model can fall for something all the same. Whoever lets an automation read what strangers write should do that in a folder that isn't trusted.
- **Times are words,** such as "every weekday at 9:00" or "every 2 minutes, until it has run once". What's saved is AHP's cron with a time zone, but nobody has to read or write that. Whatever Sepulkit says about a time, it also understands. So the user can change it in a single field. Nobody has to be that exact: "Fridays" is every Friday at 9:00, and "Friday evening" is only the next one, at 18:00. The page and the command say at once when that is. If something could mean two times, such as "Friday at midnight", it's an error that says how to write both.
- **9:00 is 9:00 for the user,** also if the host is a server with another clock. Clients say in which time zone they are, also when the user has travelled, and each session remembers the one of its last prompt. The commands of its agent know it as `SEPULKIT_TIME_ZONE`. So what they set up goes by it, also on another device, and so does every session that they start.
- **Nothing to report?** Then the agent says so, no device rings, and its session goes into the archive as read. If it works in a session of the user, that one looks as before, also if there's something in it that they haven't read yet. After 20 more runs, a session without a result is deleted, unless the user has gone on with it or something is still due there. Otherwise, what looks every few minutes would fill the disk. A session with a result is new like any other, and never deleted. It's archived when the next run begins, but only if the user has read it and has done nothing else there.
- **Nothing that still goes on is archived,** because the archive would end it. So if a run has started a server, its session stays in the list until that has ended.
- **There's a limit for each day,** 200 credits unless the user wants another one or none. An agent that reaches it stops after its current step. If it's only waiting for something in the background by then, the end of that doesn't get to the model any more. Whoever resumes the run in its session hears that they have to raise the limit first, or wait until tomorrow. With a higher one, the same run goes on from there, and so does everybody who had to stop with it. What each run, this day and the last 30 days have cost is in the state.
- **An agent at work for an automation can't raise a limit,** neither its own nor another one, unless the user says yes to it. Otherwise, it wouldn't be one. The agent can't change by which time zone the day of a limit goes either, because where it's still yesterday, nothing has been used up.
- **What other agents do for a run counts, too.** Its agent may let another one check its work, for example. Each command of an agent knows for which run it is, as `SEPULKIT_WORK`, and `sepulkit` says that with the prompt. So the other session tells the automation what it costs, the limit stops everybody who works for that run, and nobody new begins after that. The only exception is an agent on another device, because that one doesn't know the automations here.
- **So does what it sets up for later,** if nobody was asked about that. All of it shares the one limit, also what the agents of those set up in turn. Otherwise, each of them could set up the next, and there would be no limit at all. The first automation pays for all of them, even when it's long over, and Sepulkit doesn't forget it before that. Once the user changes one of them, runs it or lets it go on, it's theirs, and has a limit of its own.
- **A run lasts until nothing of it goes on.** If its agent has left something in the background, it wakes up later and goes on in [another turn of the same work](#in-the-background). That still counts for the limit, no other run starts before it's done, and only its last answer is the result.
- **The user can work next to it.** In their own session, they can go on with their agent while a run waits there, and [neither changes anything about the other](#in-the-background). If they stop or steer the turn of a run, or write something of their own right after it has failed, the run is over, and whatever is left of it is theirs once they go on there. It's also over if they stop what it waits for.
- **Whatever a run has left belongs to it.** Nobody waits for a task that does nothing, or for another agent that still works, so the run is over. But if its agent goes on days later, somebody has to count that. So an automation that has done what it was for goes out of the list, but Sepulkit only forgets it once nothing of it is left.
- **A failed run can be taken up,** on the page or in its session. It's the same run again, with the same limit. What only runs once stays in the list after a failure, until the user has decided about that. Of all others, an automation knows the last 20 runs, and always the last one that had something to say. Whoever goes on with an older one in its session does that without it, and without its limit.
- **What can't even begin says so, too.** Its folder may be gone, or its model, or the user doesn't trust the folder any more in which its command looks. The run gets its session all the same, but its turn fails at once, and no model is asked. So the user hears of it like of any other failure, finds what the agent should have done, and can let it go on there once everything is in its place again. If its command couldn't look, nobody knows whether there's something to do yet. So what only runs once still waits for that, and the agent hears that it has to look first. If they do that on the page, or give the automation another place, the run begins there, and the session that has only said why goes into the archive.
- **A run that waits says for what:** for the agent, which is still busy in that session, for something in the background, or for the network. As long as its prompt waits, the user can change it or send it at once. It's the same run after that, with the same limit.
- **A run has the rights of whoever has set it up,** or has taken it up after a failure, and so has everybody who works for it. If that was a device that's [locked out](#remote-control), or an agent that worked for it, all of them stop. So does the automation, if it was set up from there. What was to run only once stays in the list and says why nothing comes of it.

**A run begins once, whatever happens.** One task owns all automations. What it does next comes from a pure state machine, like the agent loop, and each step is saved in `automations.json` before anybody hears of it and before anything is done. The prompt of a run has its ID from the beginning. If the host dies in between, or changes to another version, the next one gives the same prompt to the same session again, and that one takes it only once. Tests kill it before and after every step, with a clock that they control.

| What happens | What the automation does |
|---|---|
| The computer slept or was off | One run stands for all that were missed. The agent knows when it was due, and the user can see it |
| It's due while its last run isn't over | That time is left out, and clients can say so. So a question that nobody answers only holds up its own automation |
| It has a single time, and that's over | It never comes back, although cron knows no years. "Go on" only helps a run that couldn't begin, has failed or has reached its limit. Otherwise, it wants another time |
| Summer time begins or ends at night | At 2:30, it still runs once: at 3:30 if there's no 2:30, and at the first one if there are two |
| The clock is set back | Nothing runs again that has run already. If the clock is behind for more than a day, it was wrong before, and the new time counts. But only after ten minutes, because small computers wake up in 1970 and then ask what time it is |
| The model can't be reached | The same run goes on later: after ten minutes at first, later once an hour, and for a day at most. Until it's given up, nobody has to hear of it |
| A session can't be read or saved, for example because the disk is full | The run waits, and the host tries again every two minutes, for a day at most. After that, the automation says why nothing has come |
| The host dies before an automation has saved what a reply has cost | The session has saved it. So the next host first looks into all sessions that work for its runs. Nobody goes on and nothing starts before that's counted, because otherwise, a limit that's reached would look like one that was raised |
| An agent waits for something that never comes, such as the end of a build that has died | After a week, it starts anyway, finds out why and tells the user |
| Three runs in a row fail | It stops and says why. If the user repairs it and lets it run once by hand, a good run is enough, and it goes on |
| Its session was deleted | Whoever deletes it hears what goes on in there. What repeats stops at once and says why. A reminder, or whatever else runs only once, gets a new session at its time, in the same folder. That one says why it's there, and the reminder can still come in it. Until both have another place, a run could only fail, so clients offer that instead. A new command counts all the same, and the host tries it as soon as there's a place for that |
| Its session is archived | What repeats stops at once, because whoever has archived it is done with it. It goes on when they take the session out of there again. A reminder, or whatever else runs only once, comes all the same and brings the session back, also after an outage, or if its prompt was already waiting there. With nothing to report, the session goes back into the archive. Otherwise, it stays in the list, and what repeats only goes on if the user says so. Writing there isn't enough for that |
| The user has paused or removed it | Nothing but a word from them starts it again: no good run, no higher limit, and no session that comes out of the archive |

AHP has automations, too, so other clients can see and change these. [ahp.md](ahp.md) says what's different.

## Extensions

Extensions can add agent tools, MCP servers, loop hooks, commands with keys, panels, ways to draw code blocks, and themes. Each one is a single TypeScript file.

1. The agent saves the file and publishes it with one call. A user can do the same with `sepulkit extension add`.
2. Sepulkit type-checks and compiles it in a contained process, then loads it in a throwaway process, runs its tests and draws its panels, also with the states that are already there. It has no file, network or process access except what was granted, both here and once live. The answer has everything that's wrong, with its place and what to do about it, and pictures of the panels.
3. If it wants new privileges, or uses a secret or the conversations, the user is asked. The approval applies only to exactly this source, and only as long as it wants the same.
4. It becomes an immutable version and goes live: UI changes at once, tools and hooks at the next step of the loop. Calls already running finish on the old version.
5. If it crashes, hangs or exceeds its limits, Sepulkit returns to the last good version and tells the agent why.

`tsrs` checks and compiles the TypeScript. Microsoft's compiler is the fallback, and tests compare the two.

**What an agent knows about it.** The tool list never changes, so all of this is behind `ext`: the tools of extensions, and Sepulkit's own such as `sepulkit.publish`. `sepulkit.guide` returns a short guide, the types and two examples, in 10,500 to 16,000 tokens, depending on the model. Until an agent asks for that, extensions cost it only the description of `ext`, and a sentence in the system prompt that says what belongs in Sepulkit and not in the project. With the next prompt, it hears which tools have come, changed or gone, and what has become of its own versions.

**Only what it needs.** With `{"for": ["tool"]}`, the guide only has what's needed for a tool. That's less than half of it, and for a theme or an MCP server less than a tenth. Marks in the same files say who needs what, so there's nothing to maintain twice. In 36 trials with GPT-6 Luna, tools and themes then cost about 45% less and a small game 13%, and nothing was missing. It hardly got faster, because nearly all of the time is the model's own. That's why an agent that doesn't say what it wants to write gets everything: asking back would take a large model three more seconds.

**From a wish to a panel.** The first thing that somebody wanted from an installed Sepulkit was a sudoku. It took the agent 31 minutes and seven versions. Boards had to be made of 81 buttons, which were too many. Nobody said what the limits are, so it tried them out. It couldn't see its panel, so it took pictures of the user's screen. And it tested in Node how fast its code is. In a trial with the same model, effort and words, there was now a sudoku to play after two minutes, and it was finished after three and a half, with one version. Nearly all of that is the model's own time, so what counts is how little it has to find out and to plan:

- **The guide keeps it small.** The agent publishes the smallest version that does what was asked for. Then it repairs that, adds what everybody would miss, and only offers the rest. An earlier guide named notes, undo and hints as the second step. The same model then planned all of them at once, and wasn't finished after 18 minutes. A new panel opens by itself in the session of its author.
- **One round has everything.** The tests run even if the types are wrong already. Each problem comes with the line of code. The answer also says how long the code has computed. `check: true` only does this and changes nothing.
- **Pictures** show the panels at the beginning and as each test has left them. Once a version is live, and with `sepulkit.show`, they have the real data of the panel, so the agent hears at once if loading it fails. `sepulkit-desktop --draw-panels` makes them with the code that draws the window, in the user's theme and width, but without a window or a graphics card. So they never have anything in them but the panel. If the app isn't there, the answer says why there are no pictures.
- **Limits have numbers,** in the guide and in each error.

**Privileges.**

- **Without a question,** an extension can compute, keep a state and read the files in the folder of a session. Everything else needs the user: servers, secrets, programs, other folders, changing files, and seeing what the user and the agents write or what agents have cost.
- **The question says what it adds up to.** It starts with what all privileges together make possible, in Sepulkit's words, such as "It could send every file in the folders of your sessions to `api.github.com`." Then come the privileges, each with the author's reason. Whatever comes from the author is marked as such, so an extension can't speak for Sepulkit. If its code has invisible characters or letters that look like others, the question says that, too, because few users read the code.
- **Later versions** only lead to a question if they want something new, because an agent could do the same with its shell. Secrets and conversations are different: nobody but an extension can use a secret, or see and comment on what happens in all sessions. Otherwise, an agent that somebody has misled could change an extension that the user has already approved, and do all of that without anybody noticing. So with one of those, the user is asked about every new version, and sees what has changed. The question says which of the two applies. Going back to a version that was approved before needs none.
- **Programs** are named in one of two ways: `git` allows any arguments, and `git log -20` only these. The question says which of the two it is. A command line can only be written down in one way, without any quotes inside of a word, so nobody has to know the rules of a shell to see what runs. If one gets a package from the internet, such as `npx`, it has to name the version, or nobody would know what they say yes to.
- **Secrets** are entered by the user and stay in the host. On Windows, they're encrypted for this user. Elsewhere, they're plain text in a file that only the user can read, like those of `git` and `gh`, and Sepulkit says so before somebody enters one. An extension only has a placeholder for one, which the host replaces on the way to the server that the secret is for. Redirects only lead to servers that were approved, and never take a secret along to another one. A secret can also be for a program, which gets it as an environment variable. If a server or a program sends one back, the host takes it out again, whoever has asked. That's against mistakes: they could still change it first.
- **Requests belong to the host.** An extension says what it wants from which server, and the host says everything that's about the connection, such as the name of the server and how long the request is.
- **Other computers in the network** are only reached if an approved folder is there. Sepulkit finds that out before it looks at a path, because Windows would already sign in there. The source of an extension has to be an ordinary file on this computer, because it's read before anybody is asked.
- **What was checked is all there is.** While an extension runs, no text ever becomes code. So neither a file nor a server can add something that nobody has seen.
- **A yes counts once,** for exactly this question of exactly this version. While an extension only finds out what to ask, it can't send or change anything.
- **What extensions say is never mistaken for Sepulkit's words,** neither by the user nor by the model. A prompt from an extension says who has sent it.
- **In a folder that isn't trusted,** tools of extensions ask first like all others, unless they only read.

**The same rules as for other tools.** A call is saved before it runs, and never runs again by itself. When it's stopped, so is everything it has started. Its output is limited, and can have up to four images, which the agent and the user see. What can't be undone needs a `confirm` in the extension. If it runs a program or writes a file without one, Sepulkit's own check of commands still finds what can't be undone and refuses it. What a program gets to read counts, too, and so do its variables.

**States.** An extension has one state for each session, one for each project and one for all of them. They're plain JSON objects that its code changes directly. Sepulkit saves them together after each handler, before anyone hears about its result, and then draws its panels again.

- **What belongs to a project stays with it.** All sessions in the same Git repository or folder share that state, also later ones. In the first version, real models kept todos in the state of the session, and in the next session they were gone.
- **A new version keeps them.** New fields start with their first value, and fields that it doesn't know stay. If the shape changes, the extension brings a function that makes the old one fit, and that's tried out before it goes live.
- **If the old version is still busy** when the new one takes over, whatever it changes at its end is added to the new state, field by field. What the new one has changed in the meantime always stays. If both have changed the same field, the work of the old one ends with an error, so nobody believes that it was saved.
- **A new version first learns which panels are open.** A click can reach it before it has drawn anything, and it has to count. A click on a panel that isn't open is an error, never a success without an effect.

**Going back.** In its first ten minutes, one failure is enough. The states then become what they were before the version, because it may have ruined them. What's lost by that is kept in a file. A version that has worked for longer just starts again, and only goes back if it fails three times within ten minutes. The states stay as they are then. Without a version to go back to, the extension is switched off. The user can go back or forward to any version, or switch one off, in one step.

- **An error in a handler** isn't a failure. Whoever has clicked or called the tool gets to see it, and everything the handler had started ends.
- **After an update of Sepulkit,** all of them are checked again in the background. One that doesn't work any more goes back or is switched off. It never keeps the host or the app from starting, and neither does a damaged file with all of them.
- **After a while with an older Sepulkit,** everything is as it was. The older one can't run what needs something newer, so it goes back to other versions or switches extensions off. The next one tries again what only didn't work with another Sepulkit, and goes on with what works. What somebody has decided in the meantime stays.
- **Safe mode.** With `{ "extensions": false }` in `settings.json`, all of them start switched off. The desktop app has a safe mode of its own, see [below](#in-the-window).

**Nobody's work gets lost.** Every version stays, with its author and what has changed. Agents work on any extension, whoever has written it. If somebody else has published one in the meantime, the agent gets the difference first and puts both together. If the user removes an extension, only its last number stays. An agent has to ask before it brings that extension back, and its versions go on from there, so nobody mistakes them for the old ones.

**Hooks** hear about each prompt, call and end of a turn, in all sessions. So each extension with one needs the privilege for conversations. They can add notes for the agent, or refuse a call or have the user asked about it, but they can't change or approve anything. All of them run side by side with a limit of ten seconds, and what they say comes in the order of their names. Without an answer, the agent goes on. They hear about each change of an `edit` as if it was a call of its own, so one that protects a file only has to look at its path. After three reminders in a turn, it can stop without asking them again. The user can stop it at any time. If Sepulkit ends before it has their answer, it asks them again about the same call, because going on without it could be dangerous.

**Limits.** The engine stops code that computes for more than 2 s without a break, or needs more than 64 MB. If it can't, the host ends the process after 3 s, and the system when it needs more than 160 MB. Only CPU time counts, so a busy computer doesn't stop good extensions. Nothing but the panel of the extension waits for that. The engine is an interpreter, so with less, making a puzzle would already be too much. Tools have 10 minutes, clicks and commands one. An extension shares its JavaScript with the part of the engine that's written in it, so the host checks everything that matters to others once more: whose state something is, how large it is, how much the extension wants at once and how much it logs.

**Processes.** An extension only has one while somebody needs it or a program of it runs, and for a minute after that. All of them end with the host. One needs 1.4 MB of memory of its own, and 3 MB with a panel of 100 rows.

**Programs that stay.** Some are only useful if they keep running, such as a language server, the shell of a database, or a Python that remembers its variables. `session.start` returns the one that the session already has, or starts it. The user sees it [in the background](#in-the-background) with the name of the extension, and can stop it there. In a trial, GPT-6 Luna made a JavaScript REPL with it in 37 seconds, at the first attempt.

- **One at a time.** A tool, a click or a refresh has the program from its first word to it until its own end, and the others wait. Otherwise, two of them would get each other's answers.
- **Whoever is stopped stops it, too.** Nobody knows what it still has to say to a question that nobody waits for any more. So if a call is stopped, or has waited for a line for too long, the program ends with it, and the next call starts it again. After an error in the extension's own code, it stays.
- **It ends when nobody needs it:** when nothing has used it for ten minutes, or for as long as the extension wants, with its session, with each new version, when the extension is switched off, and with the host. When a device loses its rights, all of them end, because nobody knows what it has asked of them. First, a program hears that nothing more comes, and most of them end then and clean up. They have ten seconds for that, or two if somebody waits for it. Then it's killed with everything that it has started. The user sees it until it's really gone, and the next version only starts its own after that, because two at once could want the same port or the same file.
- **It has limits.** An extension can have five of them in a session. What one writes waits until somebody reads it, but with 4 MB of that, the program has to wait, too.
- **It can have a folder that belongs to the extension.** In a project, `npx` and the like would rather run what they find there than what the user has agreed to. This folder stays until the extension is removed.

**MCP servers.** Each one is an extension with a few lines, `extension({ name, description, ...mcp({ ... }) })`. What goes into `mcp` has the same names as in files such as `.mcp.json`. So nothing about a server is new for the user: they agree to exactly this one, its keys are where all keys are, each version stays, and they can switch it off.

- **A whole server has two tools.** `docs.tools` lists what it can do, and `docs.call` does it. So the list of tools never changes, and a server costs next to nothing until an agent wants something from it. What it can do is told in as much detail as fits into 12,000 characters. For more, the agent asks by name.
- **Nothing starts because a folder is open.** Sepulkit never looks for the files of other programs. An agent or the user makes an extension of what's in there, and then comes the question.
- **The user is asked before an agent uses a tool of a server for the first time,** and each time if the server says that it can destroy something. Nobody but the server knows what a tool does, so its own words only ever lead to more questions. A yes counts for all later calls, and `/docs.ask` takes all of them back.
- **A program starts in the folder of its extension,** see above. A package needs its version, or somebody else would decide every day what runs.
- **Whatever a server says begins with whose words they are,** because some of them could be meant for the agent.
- **Both ways to talk to one work,** for programs and for addresses: since 2026, each request stands for itself, and before, a handshake came first. If a server wants to know something, the agent asks the user and calls again.

**Signing in to a server with OAuth** is designed, but not built, because nobody has missed it yet. GitHub and Linear also take a key, and Sentry has a program of its own that signs in. Only Notion has no other good way. It would be a key that nobody types: with `signIn: true` in `mcp`, there's a button instead of a field, and only the user can press it, also with "Allow all". Their own browser opens the page of the service, on the device where they are. The host keeps the token with the other keys, renews it, and tells the service when they sign out. At most services, Sepulkit can register itself. GitHub wants an app that somebody has registered by hand, with a secret, and that would be in our public source. And there's a trap: a server can name any sign-in page as its own, for example the real one of Linear, and would then get what the user allows there. So if the two have different names, the user reads both of them before the page opens.

**Speed,** measured through the protocol with release builds on a busy PC, see `sepulkit-tests/tests/all/speed.rs`:

| | Median | 95% |
|---|---|---|
| From publishing the source of a typical panel until a client has the new one | 83 ms | 136 ms |
| From a click until the client has the changed panel, with 100 rows | 4 ms | 5 ms |
| Opening a panel whose extension isn't running | 21 ms | 35 ms |
| What three hooks add before a request leaves | 2 ms | 2 ms |
| Starting a host with 24 extensions, until a client has their list | 67 ms | 86 ms |

**UI as data.** Extensions describe their UI with native building blocks: text, lists, inputs, tables, code, diffs, images, and drawings of simple shapes, for example for charts. The app draws it, so typing and scrolling never wait for extension code. Only the rows of a list that somebody can see are described. The same panels work against a remote host, and `sepulkit` shows them as text.

- **Boards** have up to 2,500 equal cells, for games, calendars and heatmaps. Each is one part that is drawn as one thing. The mouse and the arrows work in it without any code of the extension. That decides what a click means, and where the cursor is if it wants to. If it does, the keys stay there after a click on another board, such as a row of digits below a sudoku.
- **Too much to draw?** Then the panel shows a note in its place. The version stays on, nothing is undone, and the agent that has written it hears how much there was and what's possible. Publishing something like that is refused.

This protects against mistakes and bad code. It doesn't contain a malicious agent, because the agent also has an unsandboxed shell.

### In the window

`sepulkit-panels` connects the desktop app with the extensions of its hosts. `sepulkit-transcript` draws what they describe, in panels as well as in the conversation.

- **Panels** are next to the conversation. The same ones stay open for all sessions, and each session has its own content in them. If an agent makes one that somebody has asked for, it opens. Only the visible one is kept up to date.
- **Each device has its own extensions.** The panels, commands and keys of a session come from the device that it's on, and the page with all extensions shows that one, too. Only themes count for the whole window, whichever device they come from. While the other device is away, a panel stays as it was, and what the user does in it waits. Somebody who may only watch there has no panels, because the code of an extension would have to run for them.
- **What the user does in a panel** arrives in this order, also if the host restarts in between or the user looks at something else by then. A text that an extension refuses stays in its field. What came after it doesn't happen, and the panel says so. The app saves what somebody has written into a field and that the extension doesn't have yet, like a draft. So it's there again after a restart, in the next version of the window, and when the panel is open again.
- **Keys** go to the extension while the keyboard is in its panel, but not in a field, and if it wants to hear them. Tab, Escape and everything with Ctrl or Alt stay with the window, so nobody gets stuck there. If an extension is slow, a key that's held down doesn't pile up.
- **What a tool has for the user** is below its call, for example a chart. An agent can call the same tool a hundred times in a turn, so only the newest one is open without a click.
- **Blocks of code** that an extension can draw stay code until they're complete and the drawing is there. The code is one click away, and copying gives what the model has written.
- **Commands** run from the prompt as `/todo.add Buy milk`, with a key, or from the list of all commands. A panel can have a key, too, which shows and hides it. Sepulkit's own keys and those that type a character can't be taken. An author who wants one of them hears that at once, or the agent would tell the user about a key that does something else.
- **Themes** only change colours. What's missing comes from Sepulkit's own theme. The window saves the colours, so it has them before any host is there. An agent can switch to one, and the user takes that back with one click.
- **One page has all extensions,** with their versions and what each of them has changed. There the user goes back, switches one off, enters a secret or removes one. If Sepulkit has gone back by itself, a note says so and why.
- **Nobody takes a drawing for something else.** Whatever an extension draws is in a frame that names it, and that the extension can't change. Questions, trust and everything else that decides something can't be replaced, and never look like what's in such a frame. Links show where they really lead.
- **Nothing is made on the UI thread.** What arrives becomes rows on another one, where code gets its colours and pictures are decoded. Rows that haven't changed stay as they are. Something that nobody sees isn't asked for, and the oldest drawings of a long chat go when they need too much memory.
- **Typing and scrolling don't wait.** That was measured beside a panel with nearly as much as Sepulkit accepts, while a reply came in, on a PC that was busy for 63 to 68 %:

  | From a key to the window | Median | 99% |
  |---|---|---|
  | Without a panel | 2.4 to 3.1 ms | 6 to 12 ms |
  | Beside the panel | 3.1 to 3.7 ms | 9 to 10 ms |
  | While everything in it changes 28 times per second | 3.4 to 5.1 ms | 11 to 18 ms |

  Scrolling the conversation takes until the next refresh of the screen, with a panel and without one (19 to 20 ms at p99). When nothing happens, a panel costs nothing, and the app, its host and the extension need 36 MB together, without the memory of the graphics card. `cargo test --release -p sepulkit-tests --test desktop -- heavy_panel` measures all of this. With `beside_boards`, the panel has a sudoku with all notes, a minefield with 480 cells, and 2,500 different numbers. There, a key takes 3.4 ms (7 ms at p99), and 4.8 ms (13 ms) while all of it changes, on a PC that was busy for 14 %. With `among_drawings`, it's a conversation in which an extension draws something every few lines. There, a key takes 2.4 ms (5 ms at p99) while more of them come in, and 2.0 ms (6 ms) if they stay code.
- **Safe mode** shows nothing of extensions, and a bar says so. The user can switch it on, and it comes by itself if the app has crashed twice soon after its start, because an extension could be the reason.

## Handover to a new version

**What happens:**

1. **An agent builds and tests** a new version in a folder of its own, then runs `sepulkit handover`. That builds all programs, puts them into Sepulkit's folder as a new version, tells the host, and returns. A user can do the same in a terminal.
2. **The supervisor tries it.** Every file has to be complete, and every program has to start. Then the new host starts on standby, while the old one works on. A version that can't start is dropped here, and nobody notices anything.
3. **Everything comes to rest.** When the agent's step has ended, the host starts nothing new. Nobody waits for commands, because they go on in the new version, see below. Something else can still be running, such as a call of an extension. That gets up to 60 seconds. After that the user chooses to wait, to stop it, or to call the change off. If nobody answers for another minute, the other sessions carry on, and Sepulkit tries again when it has ended.
4. **The new host takes over.** It opens the sessions with unfinished work, and their agents go on. The one that wanted this version hears that it's there. The window changes as well, see below.
5. **It proves itself.** The agent that wanted it gets an answer from the model. If there was a window, the new one shows a chat. Until then, and for ten seconds at least, the version is on probation, and the last one still counts.
6. **If it fails, the last version comes back,** and the agent hears why. That also happens later, if the host fails three times within ten minutes, or if the window doesn't work.

**Commands go on.** A server, a build, or a film that takes hours to compute doesn't notice the change:

1. **The new host listens in a place of its own,** from its start until it takes over. The supervisor tells the old one where that is, so both can talk directly. The old one tries that out before anybody relies on it, because a virus scanner could be against it, for example.
2. **What's in [the background](#in-the-background) moves at once,** whatever its session is doing at the moment. A call that waits for a command returns first, as if that had been meant for the background from the start. Most of them end by themselves in the second that they get for that. The agent hears later how it has ended.
3. **It moves with all that it has.** The old host stops reading the output of a command, and sends the new one all that it takes to look after it: on Windows its job, its process and its pipes, on Linux and macOS the pipes of its guardian, and everywhere what has come out so far. What the command writes in the meantime waits in its pipe.
4. **Exactly one host has it at any time.** The new one says whether it can look after it, and the old one has the last word, because somebody may have stopped it in the meantime. If a host is gone in the middle of that, the system ends what nobody has. What hasn't moved after ten seconds is stopped, and the new host stops what its agent doesn't know. If that happens, the agent hears it.

- **[Build servers](#agent-tools) come last,** when the new host has all commands that may be using them. So a build that goes on doesn't lose them, and the next one doesn't start cold. If that doesn't work, they end with the old host.
- **What can't move** is everything that isn't a command, above all calls of extensions. If the try fails, or if the version that comes is from before this, commands can't, either. Then the question is about them, too, and the user decides whether hours of work may be lost.
- **If the new version crashes or hangs on probation,** what it has taken over ends with it, and the agents hear that. If it works, but has to go all the same, everything moves back.
- **Versions differ.** The new host says first which formats it understands, and in each of them, things may only be added. A test keeps what the first version has written.
- **A command keeps its programs.** It may look for `rg` or `sepulkit` in the folder of its own version at any time. So that folder stays as long as the command runs, also after many changes.
- **On Linux with systemd,** a command stays in the control group of the host that has started it. So that group stays until the last one in there has ended, but only if the host ends as it should. If it crashes, all of its group goes, and with it what has moved.
- **Tests** kill hosts and supervisors and stop commands at random moments, while these go through one change after the other. Each command says everything once, and nobody gets to hear of an end twice.

**Where versions are.** Windows can't replace a program that's running, so they're side by side in Sepulkit's folder:

```text
bin/                              programs that start the version that counts
host/                             a second name for the host that runs, only on Windows
versions/
  state                           which one that is, and how the changes before have ended
  0.1.0/                          a release
  20261227-201500-ab12cd3/        a build from this computer
    version.json                  where it comes from, what's new, and the hash of each file
    sepulkit, sepulkit-host, …
```

- **A version never changes.** It only gets its name when all of it is on the disk. The last two that counted stay, and so does the last release. All others are deleted when nobody uses them any more.
- **A program of a version knows its folder** from where it is, unless `SEPULKIT_FOLDER` says something else. If the host that answers belongs to another folder, `sepulkit handover` stops, because the new version would end up where nobody looks for it.
- **`bin` is for everything that remembers a path for years:** start menus, pinned windows, services, shells, and the list of programs that start with Windows. A new version brings its own launchers. They only get there when it has proven itself, and each of them has to start it once before that.
- **On Windows, all hosts start from `host`.** The firewall knows a program by its path, and an administrator has to agree before others can connect to it. If each version had a path of its own, Windows would ask again after each change, and until somebody answers, no other device could reach this computer. In `host`, there's only a second name for the file of the version. If that can't be made, the host starts from the folder of its version.
- **The first version comes the same way.** If nothing runs, `sepulkit handover` puts the new version in its place and starts it. So the command that installs Sepulkit from its code also repairs it.

**What keeps Sepulkit alive:**

- **The decision is a pure state machine,** like the agent loop. A simulation plays it with bad versions, hosts and supervisors that are killed at any moment, a disk that's full and a clock that jumps. After each of them, Sepulkit has to end up with a version that works. Tests with real programs do the same.
- **The state changes in one step.** There are always two copies of it, and the newest one that's whole counts. If both are lost, the version that's running counts.
- **Whoever is left starts the others.** The supervisor starts the host, the host starts a supervisor, and clients start both. If the supervisor dies, the host and its commands go on, and the next supervisor finds them.
- **The supervisor changes, too.** Once a version counts, its own supervisor takes over. If that one doesn't work, the old one stays.
- **Slow isn't stuck.** The host answers the supervisor from a thread of its own and says what its main loop is doing. Simple pings killed healthy hosts on a busy machine. Time in which the supervisor couldn't run itself doesn't count.
- **A version that works never just ends.** On probation, it already has what was running in the last one. So if it has to go although it works, because the user wants that or because of its window, the way back is a change like any other one, and nothing that runs is stopped without a question. The last version was in use a moment ago, so it needs no check and no probation, and it gets more than one try.
- **An agent that can't talk to the model says nothing about the others.** That's a mistake which an agent makes easily when it changes Sepulkit, and it ends the probation at once. But a film that somebody else renders still moves back. No agent's turn ends because of that, either: as long as a version is on probation, a request that the server rejects counts as a problem of the moment, so the agent tries it again. If the version has gone by then, the last one goes on with the same turn. The agent that has brought it only goes on when it knows why it's back.
- **Some failures say nothing about the version:** no network, an expired sign-in, a rate limit, a window that nobody had open, or a computer without a screen. Then the probation goes on, and after ten minutes the version counts.
- **A program that can't start at the moment gets ten seconds,** for example if a virus scanner wants to look at it first. Only then does it count against its version.
- **One damaged session file isn't a broken version.** It's set aside, and everything else opens.
- **Storage changes only ever add,** so the old version can still read everything. New storage features stay unused until the new version has proven itself.

**The way back by hand** is `sepulkit versions back`, or a button in the settings of the window. It works without a window, without a host and without a supervisor, and even if no program of the version starts, because the launcher in `bin` can do it alone. With `--now`, it doesn't wait for anything that's running. If the window doesn't come after a start, the launcher also offers it.

It leads to the version that ran before this one, and the button says which one that is. That's also true for whoever tries a version for the second time: after an update, a way back and the same update again, the next way back ends where the first one did. Whoever goes back several times in a row gets to each earlier version that's still there, and then to the latest one again.

**What agents may do.** `sepulkit handover` doesn't ask, because it can be undone, and Sepulkit undoes it by itself. It refuses code that doesn't have the commit of the version that runs, because the user would lose what's in there. It looks at that again right before the change, because another agent may have been faster. What can't be undone is stopping something of others that can't go on. So only the user can do that (`--now`), or decide about a version that waits. A command that changes something in `versions` or `bin` leads to a question. Agents find all of this in the skill `change-sepulkit`, and only when they need it.

**The window** is a program of the version, too. When the host has changed, the app starts the one of the new version, and both work together for a moment:

1. The new app gets ready without showing anything. It already has the session that's on the screen.
2. As soon as the user isn't typing and nothing is on its way into the prompt, such as an image, the old one saves everything and lets go of its folder. Until the last step, it still takes everything that the user does.
3. The new one paints its window right behind the old one, in the same place, also if that's maximized, minimized or in full screen.
4. It gets what the user has done in the meantime, and comes to the front if the old one was there. From the saving to here, it takes about a tenth of a second.
5. The old one goes on for a minute without a window. If the new one crashes, hangs or doesn't show anything, it tells the supervisor, and starts itself again.

This is only about the host on this computer. A session on another device goes on in the new window, too, but if that device isn't there, nobody waits for it. On Linux and macOS, the window stays the version that it is until somebody starts it again.

**On Linux with systemd,** the supervisor and each host have a control group of their own. So the limits for extensions work, and systemd can start the supervisor again without touching the host. Only somebody who stops the service stops both.

### Getting Sepulkit onto a computer

A release is an archive with all programs of a version, for Windows and for Linux without a screen. Everything goes into Sepulkit's folder and belongs to one user, so nobody needs an administrator.

- **One command does it.** `sepulkit install` runs from the unpacked folder. It checks every file, puts the version next to the others, and lets it take over like any other, also while agents work. So a first installation, an update and a repair are the same thing.
- **The installer for Windows** is Inno Setup around that. It only adds what belongs to Windows: the Start menu, the PATH and the list of apps. To remove Sepulkit, it runs a copy of `sepulkit uninstall`, because a program can't delete itself. Even if none of Sepulkit's programs works any more, it takes it out of everything that Windows remembers, such as the programs that start with Windows. It isn't signed in the first version.
- **`sepulkit update`** downloads the latest release and calls its `sepulkit install`. The settings of the window have a button for it. Sepulkit never looks for updates by itself.
- **Another device gets its release itself,** with `sepulkit --on NAME update` or a button in the window. Its host runs `sepulkit update`, and a device with full control could have had an agent do that anyway. The change belongs to the right of the device that wants it. So a lockout calls it off at any moment, also during the download. The device hears how it went when everything is over. If there was another host in the meantime, it asks that one, and each host knows: the new version, but also the old one that had to come back.
- **Nothing takes the place of something better by accident.** A release doesn't replace a later one, or a version that was built on this computer. The user can still say that they want that.
- **`sepulkit uninstall`** ends everything first, and keeps others from starting it meanwhile. If somebody installs a version in that moment, it's either there and works in the end, or it's gone, and `sepulkit install` says so. What the user has done stays, unless they want it to go. If it stays, and if something of it is on another drive, it says where. It only deletes what's on a list of exact names in `sepulkit_link::place`. That list also says what agents can't change without a question, so whatever Sepulkit writes into its folder has to be on it.
- **Launchers are the way in,** so an installation isn't done before they're in their place, and it brings them back if somebody has deleted them.
- **Releases are built by CI from a tag,** and tried out there: on computers that have never seen Sepulkit, somebody who isn't an administrator clicks through the installer, changes to a later version and back while the window is open, and removes it. After that, nothing of it may be left. Once there's a release, the next one is also tried as an update from that. Each file has an attestation from GitHub that says which code it comes from. That's for people who want to check a file: `sepulkit update` doesn't look at it. It compares each file with the hash and the size in the release, which finds damage, but not somebody who can publish releases. A build without a tag comes after the last release and before the next one: once 0.2.0 is out, it's called `0.2.1-ci.43`, unless `Cargo.toml` has a later number. So whoever has installed one can still update to every release that follows.
- **Licences:** each version has the licences of everything that's built into it, in `licences.txt`. A test fails if a new dependency has none.

## Desktop app

`sepulkit-desktop` is the window in which the user works all day: the list of sessions, the conversation and the prompt. It's a client like `sepulkit`. What it shows comes from a host. It only keeps what the window looked like, the settings and the drafts.

**What the user sees:**

- **The list says who needs something:** who waits for an answer, who has failed, who works and what's new. It's grouped by project or by time, and chats without a project have a group of their own. Rows only change places when a turn starts, so they don't jump while somebody reads. A small clock marks the sessions that an [automation](#automations) has made. Runs of the same one that the user hasn't gone on with share a row, with the last result and how many are new. A click leads to the one that needs the user most, and the clock shows the others.
- **Only somebody who's there has seen it.** The session in the window in front counts as read. But if nobody has touched the keyboard or the mouse for a minute, it stays new until somebody does. So whoever starts a long task and goes out hears about its end on their other devices. `sepulkit` in a terminal does the same, but it only hears of its own keys.
- **Before the next step, or after this turn.** While the agent works, there's a button for each of them. With the first one, it gets the prompt before it starts anything else, and with the other one, it finishes first. Enter does the first, except while an automation is at work: that would end its run, and the user mostly means something else. The arrow on the phone does the same. By the time that a prompt arrives, the agent may do something else than what the user saw, above all if the device was away. So if they haven't chosen, the host decides, and the app only says which question they could see. If the agent has asked something since then, their prompt isn't the answer to that. Nothing promises "now". The model first finishes [the thought, the text or the call](#agent-loop) that it's at, which can take minutes, and breaking that off would be an interruption. Whoever wants one can stop the agent. What waits is above the prompt and says what it waits for, such as the model or the user, so nobody thinks that it was lost. There the user can change, move, start and remove it. The prompt of an automation has its name there.
- **What goes on [in the background](#in-the-background)** is above the prompt, too: each command, what it's for, what it has printed lately, and a button that stops it. Several of them take one line until the user opens that. Right after a stop, all are visible, below "The agent has stopped, but this goes on". A server that has ended by itself stays there until the agent has heard of it or the user has read it. In the list, a sign says which sessions have something in the background. If an agent waits for a task there, its session counts as working, and nobody is told that it's done.
- **What costs more is a choice.** With some models, every token costs more once a conversation is long. For those, the picker for the model also has a normal and a long context, and says what each one costs. The button below the prompt says so as long as it's the long one. Other models read everything again if they should think more or less, so the picker says what that costs in this conversation.
- **A new session starts with its folder,** and then with the question whether the agent may work there without asking. The latest folders are the first choice. Whoever enters a path sees what's in each folder on the way. If somebody writes the prompt before that, Enter leads to the folder. The session only comes into being with its first prompt.
- **One page has all [automations](#automations),** also those on other devices. As soon as there's one, a line below the list leads there, and it's red if one has stopped by itself. Before that, the settings do. For each of them, the page says when it comes next, where it runs, what its last run has found, and what it has cost. If nothing asks the user in its runs, a line in the colour of a warning says so, with a button that takes that back. Only if it's like that in all sessions, that's something for the settings. The user can run, pause, change and remove it there. If it only goes on with something else, such as a higher limit, that's the first button. If its session was deleted, that's new sessions in the same folder, or in another one if nobody knows that one or if it's gone. The question before deleting a session says which automations go on in there, and that they stop. There's no form for a new one, because telling an agent is easier: "New automation…" leads to the prompt of the session on the screen or of a new one, and as long as it's empty, it says what to write. The rows and the top of the page keep their places while it's open, also if one of them goes by itself, so nobody clicks on another one than they mean.
- **One list has all commands and their keys.** Everything works without a mouse. A key that stops or allows something can't do it by accident: Escape has to come twice, and a question only takes an answer once the user has seen all of it.
- **Ctrl+F finds a text in the whole conversation:** in prompts, answers and thoughts, and in what calls have done, also if that's closed or if it isn't loaded yet. Every place is marked, and a small field says at which one the user is, such as "3 of 17", and whether it's still looking. A call that's only open because of what's in there closes again when the user goes on. Escape closes the field. Then the last place is selected, and the keys go to where they went before. If nothing was found, the user is where they were. It doesn't matter whether letters are large or small, and whoever types `doesn't` also finds a typographic `doesn’t`, because models like to write that and no keyboard has it.
- **A problem is a sentence and says what to do,** mostly with a button for it: no connection, a host that doesn't start, nobody signed in, the download before the first use, a model or a folder that's gone, a full disk.
- **Notifications** come a second after an agent is done, has failed or asks for something, and only if the window isn't active. They lead to the session and go away when the user comes back. There's none for an end that only [another agent](#agents-that-give-work-to-each-other) has waited for.
- **After a restart, it's as it was:** the window, the session, the place in the conversation and the drafts. If a session was deleted elsewhere while the user was writing in it, the text can go to a new one. The same goes for a [change to another version](#handover-to-a-new-version). Then the window says what's new, or why the last version is back. The settings say which version it is, where it comes from and since when it counts.

**How it works:**

- **The view only draws.** What decides is plain Rust that needs no window, such as which rows the list has or what happens to a prompt. It's tested on every system, and another app can use it as it is. For example, `outbox.rs` has all the rules for prompts that the host doesn't have yet.
- **The UI thread never waits.** Each host has a connection on other threads. They read what it says and turn a chat into rows, so the UI thread only gets the result. Even letting go of a long chat happens elsewhere, because that alone could take 50 ms.
- **A prompt is on the disk before it goes out,** with the ID that it keeps. If the app or the host ends in between, it's sent again, and the host takes it once. If the disk is full, the app says so and sends it all the same. Those of one session go out one after the other, so they arrive in the order in which they were written. Until the host has one, the user can still change it or take it back. The whole queue is on the disk, not only the texts.
- **Each open chat has a pane.** The twelve latest ones stay, so going back takes no time. One with more than 100 turns only stays if the user is in the middle of it. After a search, all turns are there, and that can take more than 100 MB. All others come from the host again, their last ten turns first. After a restart of the host or a long break, that's also what comes for the open ones. If the user was reading an older turn, that one is loaded again before anything on the screen changes.
- **Extensions** have their place next to the conversation, not around it, see [In the window](#in-the-window).
- **One look.** Colours, fonts and sizes are only in gpui-kit's theme, which the editor and the transcript use, too.
- **Small windows** still show what the user needs now. Menus stay inside, what people miss the least gets shorter first, and the page for a new session moves to its field or its buttons. Tests go through everything with screens at 125, 150 and 200 %, also in the smallest window.
- **One app for each folder of Sepulkit.** Another start only shows the window that's already there. Once that window is closed and everything is saved, the next one can come at once. It doesn't wait until the old process is gone, because Windows can take many seconds for that, for example while the PC is busy.
- **Starting** takes about 290 ms until the first picture, 330 ms at p95, and 30 to 50 ms more until the conversation is there. That was with the PC 67 % busy. With 84 %, it's 440 and 620 ms, and with 99 %, 610 and 920 ms. More than half of that is the graphics driver. NVIDIA's checks the signature of its own 100 MB in every new process, and nothing can be drawn before. After that come GPUI's own device (30 ms), the window (25 to 70 ms) and the first picture (20 ms). So the driver starts before everything else. Meanwhile, other threads connect to the host, read the drafts and start the parts of Windows that the window will need. What's left could only be saved by an app that stays in memory after its window was closed.
- **Little to do costs little.** The cursor stops blinking after a while, as everywhere in Windows, because each blink draws the window anew. GPUI 0.3 also wakes the window at every refresh of the screen, whether or not anything has changed. On a real screen, that took 2.6 % of a core all day. So its thread for that sleeps after six quiet seconds, and whatever happens to the window wakes it at once (`view/rest.rs`). The next version of GPUI does that by itself ([gpui#740](https://github.com/zed-industries/gpui/issues/740)), so this can go then. An idle app needs about 50 MB and 0.2 % of a core.
- **Speed,** with 300 sessions, one of them with 800 MB, on a PC that was busy for 50 to 99 %. Opening a session takes 18 to 34 ms, 29 to 66 ms at p95. The large one takes 44 to 78 ms, 57 to 166 ms at p95. Switching takes 5 to 8 ms, up to 14 ms at p95. While a reply comes in, a key is in the window after 3 to 6 ms, 7 to 26 ms at p99. After the host was killed, everything works again after 0.3 to 0.7 s, 1.1 s at worst. With another device that's gone, it's the same. All of this ends when the window has painted. Windows shows it one or two refreshes later.
- **Tests use the app like a person,** with keys, a mouse, a real host and a scripted model. The window is on a desktop that Windows never shows, so they don't disturb anybody. `cargo test --release -p sepulkit-tests --test desktop -- measure` measures how long people wait. With `wander` instead of `measure`, somebody presses any keys and clicks anywhere while hosts, the network and the disk come and go. In the end, the window has to work and to show the same as the hosts. None of this reaches whoever works on the computer: the app starts no other program in tests, and it gives up its right to use the clipboard.

The typing test showed what GPUI needs on Windows to stay fast:

- Ask Windows for a paint after every change. GPUI alone can stop showing frames while keys arrive ([gpui#126](https://github.com/zed-industries/gpui/issues/126)).
- Run the UI process above normal priority.
- Update the transcript about once per screen refresh, split long replies into several rows and reuse rows that didn't change.

### Sessions on other devices

The window shows the sessions of all devices that are paired with this one, in the same list. If `sepulkit` changes something about them, the app notices that within a second.

- **Never on the wrong computer.** The name of the device is at each of its rows and projects in the list. It's the first thing above the conversation, and it's in the prompt, in every question and on the button that allows something. What's on this computer has no name. In the code, whoever asks for a host never gets another one instead. Paths on another device are of a type of their own, so nothing here can open them by mistake.
- **Nothing here waits for another device.** Each has a connection of its own, on other threads. So the start, the list, typing and the sessions here are as fast as without any. That was measured with a second device that also had 300 sessions, once with nothing getting through to it, and once with a very slow network. While the app looks for a device that's gone, it needs 0.5 % of a core.
- **A device that isn't there keeps its sessions in the list,** also after a restart of the app. They're grey, and they don't count among those that need the user. They can't be renamed, archived or deleted then, because that would happen hours later, when nobody expects it any more.
- **A prompt waits for its device** above the editor, like one that waits for the agent, and with the same buttons and keys. It's still there after a restart, runs once when the device is back, and doesn't run at all if the user has taken it back. For that, the client sends nothing as long as the user knows that there's no connection.
- **A new session says on which device it is.** Ctrl+N always starts with this computer, so the same keys never mean another one. Ctrl+Shift+N goes to the next device, and the plus next to a project stays on the device of that project. What the user has already written goes along. The host there looks for folders, so choosing one is the same everywhere. If the device isn't there, the first prompt waits like any other. For that, the app remembers which folders the user trusts there, but that host still has the last word when the session begins.
- **A file from this computer goes along.** If the user drops one on a prompt for another device, the app copies it there before it sends the prompt, and the agent gets its new path. If it's a folder, or if the file is gone, the user hears that at once, and not when the device is back. Only what the user has added in this window is such a file, whatever a prompt that comes from the other device says.
- **Pairing starts on either side.** On the page "Other devices", the user enters the address and the code that another device shows, for example a server without a screen on which they've run `sepulkit pair`. Or the page shows both, so that another device gets in here. Sepulkit doesn't listen to the network before that, because Windows then asks the user about it. The code isn't good any more once the page is closed.
- **The page says who gets in,** here and on each other device where the user has full control. So a lost device can be locked out everywhere from one place. Nobody can lock out the computer that they're using by mistake.
- **It also says which version of Sepulkit each device has.** If the user wants to know, the device looks for a later one, and changes to it if they want that, too. This goes on without the page, and the window says how it went.
- **A device that the user forgets gets nothing any more.** Prompts that still wait for it go back into their drafts. Otherwise, they would go out if the two are paired again a month later.
- **Where the user may only watch,** there's no prompt, and nothing else that could change something. What they've seen isn't new any more, but only here. If they may do more later, the device hears it then.
- **What only exists there** can't be opened here. That goes for files and also for addresses such as `localhost`, which would lead to this computer. The window says so instead. If somebody signs in there, only a page in the web opens for that, and the button says whose it is.

### Prompt editor

`sepulkit-editor` is a component of its own. The description of the crate says how the app uses it.

- **Markdown gets its looks while the user types, and stays Markdown.** The markup remains visible but quiet, so nothing jumps, and what's shown is what's sent. Characters that no editor shows are taken out of pasted text.
- **Files, sessions, images and long pasted texts are chips.** The model gets them where the user has put them, and images in a size and format that every model can read. If the agent is on another device, the files from this one are marked, so that the app can bring them there first. A prompt can also move to another device before it's sent. What only the old device knows, such as the path of a file there, then becomes text.
- **Nothing that was typed gets lost.** A sent prompt stays in the saved draft until the host has it. After a crash it's sent again with the same ID, which the host accepts only once. If it can't be sent, it goes back into the editor.
- **Only what the user has seen is sent.** If something has joined the text by itself, such as a prompt that couldn't be sent, Enter asks first. If the agent gets a waiting prompt while the user is still changing it, the text stays apart from the draft and becomes a new prompt.
- **The user never waits.** Lists, pasted content and images arrive in their place when they're ready, and typing goes on meanwhile. A prompt leaves when everything that belongs to it is there.
- **Shortcuts work with every keyboard layout.** If a layout has other letters than Latin ones, the place of the key counts.
- **Speed:** with 100,000 characters, it takes about 2 ms from a key press until the frame is ready for the GPU, p99 below 5 ms. In a single line of that length, it's about 4 ms, p99 below 8 ms. gpui-kit's own text area needs 31 to 41 ms, p99 up to 72 ms. While a reply streams, the editor adds about 1 ms to a frame, p99 about 2 ms. Those were release builds on a busy PC, see `examples/speed.rs`. How long it takes to the screen hasn't been measured yet on a PC with a graphics card.
- **None of this needs the screen.** Pictures, measurements and tests with real keys use a desktop that Windows never shows.

Still missing: moving selected text with the mouse, going through the text with a screen reader, and spell checking.

### Transcript

It gets the state of a chat and says what the user wants, such as an approval. It never does anything itself. Everything that decides something is plain Rust that needs no window, so it's tested on every system. The view only draws.

- **Rows.** Each paragraph, call or piece of code is a row, and long ones are split. A row is measured when it becomes visible, and drawn again only when it changes or moves. A table that's wider than 50 columns is shown as it's written. The app must not put the transcript into a cached view, or GPUI would draw all rows again for each change.
- **Nothing moves while somebody reads.** The first visible row stays where it is, whatever changes above or below it. Only at the end, the view follows what's new, and only the user can bring it back there. The place can be saved. It names the turn, the part and the row, so it's still right after a restart, also if older turns have to be loaded first. What somebody opens stays below the mouse, so that another click closes it. Only if too little of what's in there would be visible, the view moves, until all of it is there or it fills half of the view.
- **Long chats.** An update only looks at the end of a growing reply. While one streams, an update takes 2 ms of the UI thread, and 3.5 ms at p99, whether the reply has 10 KB or 200 KB. With 3,000 loaded turns, switching to another open session takes 2 ms, and opening a prepared one 17 ms. A document can be prepared on another thread, and it's freed on one, because each of the two would take longer than a frame. `cargo run --release -p sepulkit-transcript --example transcript-speed` measures this without a window, so the graphics card and the screen come on top.
- **Finding a text** is work for another thread. It gets a cheap copy of each turn that's new, makes the rows of it as if everything was open, and keeps their texts in small letters. So it only finds what people can see, and the window knows how to show it. As long as somebody looks for something, the older turns come one page after the other. So do large outputs, because those aren't in the state of a chat: the newest first, and at most 48 MB of them, or 8 MB from another device. If that isn't everything, the field says so. Nobody finds what only sums up something else, such as the title of a group, what has come of a turn, a time or an exit code. A key in the field takes 0.3 ms of the UI thread, however long the chat is. 200,000 tokens are searched after 14 ms, and 800 MB with 20,000 calls after a second. `find.rs` needs no window, so another app can use it, too.
- **Calm.** A call is one line. From three steps on, they become a group, which still shows what's running and the last failures. If something in the background has ended, that's one line, too, and a click shows the end of its output.
- **What has come of a turn** is the last line of it: what has changed, and what was checked since then. It's a note like others, so every AHP client can show it. The host makes all of its words, and the window, the phone and the terminal say the same. The list behind it only comes when somebody opens it, and so does a long difference in there. Of many files, 20 are visible, and the others take one more click. Otherwise, nobody would find the checks below them. If the view is narrow, these words get more lines, because each of them counts. Only long paths lose their beginning.
- **Prompts look as in the editor.** Their markup is still there, but quiet. People paste logs and scripts, and as finished Markdown, `__init__` would lose its lines and a comment would become a title.
- **Text can't deceive.** Characters that are invisible or change the direction of writing become marks such as `[U+202E]`. If the text of a link looks like another address than the one it leads to, the real one is next to it. Pictures from the web aren't loaded, and no link opens a file on another computer, because that would tell it who the user is. If Sepulkit quotes somebody in a sentence, such as the author of an extension, their words look different up to the end of the quote.
- **Images are where they belong.** Those of the user are in their prompt, below the line where they've put them. Those that an answer names are in the middle of it, and those that the agent has made with a tool are below its call. What it has only looked at gets one line of small pictures for all steps of a group. The newest ones are at its end, and all others are only counted, so a hundred screenshots don't bury the conversation. The place of an image has its final size before that's loaded, so nothing moves. Only what's on the screen, or at most one screen away from it, is loaded: four at a time, and what's visible first. They're decoded on another thread, to the size in which they're shown, and together they need at most 64 MB. An image that's missing, damaged or too large says so in its place, with its name. From another device, only as many pixels come as anybody can see. The large view and everything that the user does there have the original.
- **Thousands of images don't slow it down.** With 2,000 screenshots of 1.9 MB each in one session, its text is there after 22 ms and all images on the screen after 63 ms, at most 130 ms. While scrolling, a picture takes 20 ms at p99, and a key 8 ms while a reply comes in. After that, the app needs 130 MB. That was with the PC 90 % busy.
- **An answer can show any image that's a file,** as in `![A chart](out/chart.png)`. The system prompt tells agents so. As soon as the paragraph is complete, the host makes a copy for the session and puts it there, while the model goes on writing. So it doesn't matter what becomes of the file, and other devices see the image, too. The text stays as the model has written it. For addresses on the web and other kinds of files, there's still only a link.
- **A click shows an image large,** over the whole window, and the images that belong together one after the other. It never has fewer pixels than the screen can show, so small letters stay sharp. A wheel, two fingers or keys make it larger. From there, the user can copy it, save it or open it in another program. That program gets a copy of its own that it can't change, and the copy is gone after a day. The name of its file ends with what's really in there, whatever the image was called, so nothing that only calls itself an image is ever run. While an image covers the conversation, no key does anything below it, and no approval counts.
- **A terminal says which images there are.** `sepulkit show` has a line for each, with the start of its ID, and `sepulkit image` saves one as a file.
- **Lines are what they look like.** PowerShell takes a lone carriage return as the end of a line, and bash doesn't. So it's shown as a new line with a mark. Where a long line of code goes on in the next row of the screen, there's a small hook beside it. Otherwise, the rest of a comment could look like a command. A question in the terminal has the same marks and warnings as one in the window.
- **Approvals don't happen by accident.** A question shows everything that would happen, uncut, and an edit shows every difference, also if both texts look the same. Code in it has no colours, because they could say that something is a comment although it runs. The buttons count once every part of it was visible, and after they were at the same place in the window for 0.9 seconds with nothing above them. If something in it changes, only that has to be seen again. With the keyboard, "Deny" comes first. A key of the app only answers the question that's marked, or the only one on the screen. A test lets a chat and its user do anything at random, and has its own idea of what the user has seen.
- **"Allow all" is one click, without another question.** The button is a bit apart from yes and no, because it's about more than this call, and the same rules say when it counts. While nothing asks any more, the line below the prompt says so in the colour of a warning, also to whoever only watches. A click there leads back. In a session that an automation has started, all of these say that it's for all of its runs, now and later. If there's only one run, or if the next one gets something else, they say that it's for this one. The page about automations says where nothing asks, and has a way back, too. The settings have a switch for all sessions, one for each device. Whether a new folder is trusted is still asked, because that's about what the agent reads there.
- **Never on the wrong device.** If the agent works on another one, every question says so in its title and on the button: "Allow on server". The title of a long question isn't visible any more at its end, but the button only counts while all of it is. If the name changes, everything has to be seen again. On a device where the user may only watch, the transcript shows the same, but offers nothing that would change something, and a question says that somebody with full control has to answer it.
- **What an extension wants is always visible.** If an agent publishes one that needs new privileges, the question lists them and says what they add up to. What the author says about them is a quote, so nobody takes it for something that Sepulkit says. For a new version, it also says what's different from the one before. The same for its code is one click away, because most people can't read that. The call still shows all of it later.
- **Selections** go across everything, also beyond what's visible. They copy the Markdown as it was written, or just the text if it's a part of one paragraph.
- **What extensions draw** consists of rows like everything else, in a frame of its own, see [In the window](#in-the-window). A row says what it still needs, and the transcript only asks for that when somebody sees it. On a device that may only watch, no extension has to draw anything, so code stays code there.

Highlighting is our own, too. It goes line by line and needs only a few bytes from the line before, so only what has changed is looked at again. It knows less about each language than a grammar would, but it takes about a microsecond per line, never stops at broken code, and has no dependencies.

### Previews on Linux and macOS

The desktop app is the same there as on Windows, with the usual keys of macOS. CI builds it, opens its window and uses it like a person, on Linux on a virtual screen. But nobody has worked with it there yet.

- **What's missing in the window.** If the app can't start, it only says so in its log and in the terminal. A link to a file always shows it in its folder, because Sepulkit doesn't look for Visual Studio Code there.
- **What's missing in the editor.** GPUI's clipboard has no formatted text there. If another program is slow to say what was copied from it, the window waits. GPUI doesn't say which keys are held either. So if Enter has just opened a session, the editor may ignore the next one, because it could be the same.
- **Licences.** GPUI brings two crates under MPL-2.0, and the owner has agreed to both. `option-ext` becomes a part of the program, and `cbindgen` only runs while GPUI is built for macOS. MPL-2.0 is about their own files only.
- **A known vulnerability** on Linux, [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html): another program of the same user can cut Sepulkit off from D-Bus. Then file dialogs, opening links and screen readers stop working until Sepulkit starts again. GPUI needs `zbus` 5, and only version 6.9 has the fix. The exception in `deny.toml` has to go with the first GPUI that uses that.

## Importing Copilot sessions

Sepulkit brings over the sessions of the Copilot desktop app and CLI. It makes a copy, and the originals are only ever read.

**What the user sees:**

- **All sessions are in the list at once,** with the titles from the app. The list says where each one comes from, whether it's archived and which repository it's about, also if its worktree is long gone. Chats that never had a repository don't get one here either. None of them counts as unread. Until everything was imported once, the first list waits up to 3 seconds for a look at Copilot's folder. After that, it only waits for a moment. What's found later arrives by itself, and until then, the list says that some may be missing. `sepulkit list` shows that. With `--json`, it waits for up to 30 seconds, and fails if some may still be missing.
- **A session is copied when somebody opens it.** If the user [wants a copy of everything](#what-costs-something-needs-a-yes), Sepulkit makes the others in the background, the newest first, and looks for something new when a client connects or asks.
- **One that isn't copied yet** shows its most recent part in less than a second. Sepulkit reads the log backwards for that. Everything gets its ID from Copilot's IDs, so what's shown first is still the same when the whole session is there. What the user does in the meantime waits, and then happens in the same order.
- **The user can go on with every session.** Often its model or its folder is gone. Sepulkit says so, and the user chooses another one.
- **A session keeps its model,** how hard that thinks, and whether it has a [long context](#context). Until somebody chooses in Sepulkit how long a conversation may get, new sessions get what was last chosen in Copilot.
- **Images come along,** also those that Copilot only knows by their path: files that the user has attached, and what an agent has published in the desktop app, made with a tool for that or named in an answer. They can be gone tomorrow, so Sepulkit keeps a copy. If one is gone already, or isn't what it was at that time, its place says so. The words with which an agent has published something are there like those of any other answer.
- **Importing again adds what's new.** If the user has gone on with a session in both programs, there are two from then on. The one from Copilot gets what's new there.
- **Other chats of a session** show what its sub-agents did, and what Copilot doesn't have any more. Usually that's because the user went back to an earlier prompt there. They can only be read.
- **A deleted session stays deleted,** even though Copilot still has it.
- **Whatever can't be read** is counted, and the session says so. It never stops an import or affects other sessions. Not even a log that Sepulkit can't survive keeps it from starting: if it has ended three times while it was importing the same session, it leaves that one alone until the user wants it.

**How it works:**

- **Never in Copilot's way.** On Windows, most programs can't replace a file while someone else has it open. So Sepulkit has at most one file open, for about a millisecond at a time, and Windows tells it when another program needs that file. SQLite would write next to the app's database, so it only gets to see a copy. In there, only ordinary tables count, because a view could ask for anything.
- **The order in the log is what counts.** Each event names the one before it. That looks like a tree with many branches, but it only means that Copilot has written something internal in between.
- **The end is only true for now.** Copilot may still be working when a session is imported. Such a turn hasn't failed. It's shown as unfinished, with a note for the user and the model. The results of open calls, the end of the turn and what the agent needs to go on are taken back by the next import. Two imports, at any moment, give exactly the same file as one.
- **A new file only gets its name when it's complete.** A file that's there changes in one transaction. So a crash leaves the old one or the new one.
- **A session has the same ID before and after its import.** So the list, the clients and the user never have to know where it is at the moment.
- **An open session is imported, too.** Its thread closes the file for a moment and then tells clients what's different. It never waits for the import itself, so the user can still delete the session or go away.
- **Nobody notices it.** An import works for 10 ms and then rests for as long, unless somebody waits for it. A thread with a low priority would never get on while the computer is busy.
- **Copilot changes.** Unknown events and fields are normal. If a later version of Sepulkit understands more, it imports everything once more. If that only matters for how the agent goes on, it just brings the end up to date. What the user has gone on with stays as it is. So an image that was missing there is still missing.

**When the user goes on with a session,** the model gets no calls of Copilot's tools, because it would try to make more of them. Notes say what they did. The most recent part has all outputs, with the same share as in any [fresh stretch](#context). Older steps are one line per call, as far as they fit. What's older still is replaced by Copilot's last summary, if there's one, and by [what the user has said](#what-the-user-has-said). This takes no model call. If the result is large, the agent soon writes a summary, as in any conversation that got too long. Files next to the session, such as its plan, aren't imported. But the model gets to know Copilot's folder with them, and can read them there.

**What gets lost:** encrypted thinking, which only its own server can read, Copilot's system prompts and hooks, and who approved what.

## Remote control

The user works with the sessions on another device as if they were here: in the desktop app, or with `sepulkit --on NAME` and any command. [server.md](server.md) says how to set up a server.

**Pairing.** `sepulkit pair` shows a command with an address, and a code. Run on the other device, the command asks for the code and makes the two know each other. From then on, each proves who it is with a key of its own, and no secret goes over the line any more.

- **The code** has 16 letters and digits: 75 random bits, and one letter to notice typos. It's good for ten minutes and one device. Both sides make the same two temporary keys from it, and only talk to somebody who has the other one. So whoever listens learns nothing, and whoever wants to get in between has to guess the whole code.
- **Then each side shows its own key,** and signs this one connection with it ([RFC 9266](https://www.rfc-editor.org/rfc/rfc9266)). So nobody can pass off somebody else's key as theirs, not even with the code.
- **The code isn't a part of the command,** because shells remember their commands, and other users of the computer can see them.
- **Why it isn't shorter:** a short code needs a special key exchange. The one for Rust that was audited, `opaque-ke`, depends on a library whose calculations can [give secrets away through the time that they take](https://rustsec.org/advisories/RUSTSEC-2026-0387), and nobody has audited `spake2`. With enough random bits, ordinary TLS is enough, and most people copy the code anyway.
- **A server has several addresses,** and they change. It tells its devices all of them, while pairing and whenever there are new ones, and they try them side by side.
- **Nobody wants to type that on a phone,** so `sepulkit pair` and the window also show the code and the addresses as a QR code. It isn't a link, because any app on a phone can register for a kind of link, and whoever gets the code first has the computer. Only the camera inside of Sepulkit's own app understands it.

**The connection** is TLS 1.3 with raw public keys instead of certificates (RFC 7250). The keys are Ed25519, and the exchange combines X25519 with ML-KEM-768, so that recordings stay secret even if somebody has a quantum computer one day. Each side accepts exactly the one key that it knows. Nobody can come back without a whole handshake, so a removed device can't use an old ticket. The library is `rustls`, which was [audited](https://github.com/rustls/rustls/blob/main/audit/TLS-01-report.pdf), with AWS-LC, which Sepulkit already uses to talk to the models.

**What a device may do:**

- **Full control** is everything that the user can do at the host itself. **View only** sees everything and changes nothing. Only the panels of extensions are missing: to show one, the host has to run its code.
- **The host only knows what a viewer may do,** in one list for all requests, actions and channels. Whatever somebody adds later needs full control, unless they put it into that list.
- **A lost device** is locked out with `sepulkit devices revoke NAME`, also from another device: `sepulkit --on server devices revoke NAME`. That counts at once, even if the disk can't save it, or if the device keeps the host busy. It ends the device's connections and every code that's still good. `sepulkit` then shows who still gets in. More rights only count once they're saved.
- **What it has set going ends as well,** also if it may only watch from now on. Its waiting prompts are removed. If it has started or resumed the running turn, or has refused a command in there and said what to do instead, that turn is stopped. A command that only runs because the device has approved it is stopped, or doesn't start. The same goes for a sign-in, for another version of Sepulkit that hasn't taken over yet, for what it has asked of an extension, for what its agents have [asked other agents for](#agents-that-give-work-to-each-other), for [automations](#automations) that it has set up, and for a session that it wants to delete while something still runs in there. What others have sent stays, and goes on even if it was waiting behind the device's turn. `sepulkit` and the window say what has ended, and in which sessions.
- **How that works:** everything that a device sends has the ID of its current rights, and prompts and approvals are saved with it. An ID that was taken away never counts again, not even if the device gets its rights back. Each session looks at that before every step, and before it goes on after it was opened. So nothing starts any more, even if the host dies right after the lockout. What's already done can't be undone. Prompts that an older version has saved have no ID, so they count as the user's own.
- **"Locked out" means that it's saved.** A device that locks itself out only hears it then. Otherwise, somebody could rely on it, the host dies, and the device is back in.
- **Limits:** a device can have 64 connections, 100 requests at a time, 500 channels for each connection, and 256 MB that it hasn't taken yet. Whatever has to wait for a session counts as one of these requests, also if it isn't one, such as giving up a channel. If a device doesn't follow a channel, the session doesn't even hear of that. So one that only watches can't use up the host or hold up a session, and it's locked out within seconds, whatever it does.
- **Agents can't pair devices or change rights.** It's like approving and trusting: `sepulkit` refuses it, and the check of commands asks the user.
- **Files** on the other device can be listed and read, to choose a folder or to look at what an agent has made. Sepulkit's own folder can't, whatever name somebody uses for it, so nobody gets its keys by accident. That's no wall against somebody with full control: their agents can do everything that the user can do, and so read the keys as well. [server.md](server.md#a-lost-device) says what to do then.
- **A file for an agent** that's only on the user's device goes into the scratch folder of the session.

**Strangers:**

- **The host only listens while somebody is wanted:** a paired device, one that's being paired, or for a minute one that was just locked out, so that it hears why. It uses port 7373, on all networks of the computer, but it only answers private addresses such as those of a LAN or Tailscale. `settings.json` can change this with `network_port`, `network_address`, `network_public` and `network_announce`.
- **Web pages can't get in,** because the port speaks nothing but TLS with these keys. Not even an error comes back that a browser could read.
- **Before they've proved who they are,** visitors get one handshake, and ten seconds for it. Only so many can try at once, in total and from one address, and after too many failures they have to wait. Where one of the user's devices has come from before, it still gets in when there's a crowd.

**When the network fails:**

- **Whatever the user has asked for waits** on their device until the host has answered, and the host does it once. Until there's a connection, they can take it back: a client that gives up a request never sends it. That goes for prompts, answers to questions and nearly everything else. If a request comes again, it gets the answer that it would have got the first time. A host that was restarted only knows that for prompts, approvals, files and updates, because they have IDs of their own. The rest says how something should be, so doing it again rarely matters. If it's about more rights, or about something in an extension, the client doesn't ask the new host, and says that nobody knows whether it was done.
- **What gives power doesn't wait.** ["Allow all"](#agent-tools), trust in a folder and full control for a device only count right away, because the user may have said something else by the time there's a connection again. They go over the one that's there, and only once. If there's none, the user hears at once that nothing has changed. If it's lost before the answer comes, they hear that nobody knows. Taking any of it away still waits. Only the first prompt of a new session brings along that the user trusts its folder, also hours later: they see that prompt waiting, and can take it back.
- **Silence is noticed.** With each request, and after two seconds without a word, the client asks for a sign of life. If there's none after a second, or if the computer has slept, it looks for another connection, but it keeps the old one until the new one works.
- **Slow isn't dead.** A line that always answers late gets more time, and an outage doesn't count for that. A long message holds up everything behind it, so whoever gets one says now and then that it's still coming. Each byte is a sign of life.
- **The last answer arrives.** When a host ends, it waits until its clients have closed the connection as well, for a second at most. Otherwise, whatever they still send would make Windows throw away the answer that they haven't read yet. If the answer to `sepulkit stop-host` gets lost all the same, it's enough that the host has closed the connection and is gone. After an outage, nobody knows what the host has heard, so the client asks again.
- **A slow device holds nobody up.** It has a queue of its own, like every client.
- **What breaks again and again isn't tried all the time.** If a connection hasn't lasted for ten seconds, the client waits before the next one: 50 ms, and twice as long each time, up to a second. If one breaks that has worked for longer, the next one comes at once. Without this, the two could be busy with nothing but new connections, thousands of them in a second, and each time, the client sends everything again that has no answer yet.
- **A lack of memory isn't the end of a connection.** All connections of a computer share some memory of its system, also the local ones. What nobody reads stays in there, whatever program it belongs to, and on a Mac with 7 GB, 64 MB of that have used it up. Then the Mac refuses everything that's longer than a few hundred bytes. Sepulkit goes on in pieces of 128 bytes, and those still get through. Whoever gives the connection up instead comes back with the same message, and is refused again.
- **The host's log says why** the host ends a connection by itself, for example because nothing has come from a device for 90 s. If the same happens again and again, it only says so the first time, the second, the fourth, the eighth, and so on, together with the number.

**How long it takes,** measured with real packets between two network namespaces of Linux and with debug builds, on a PC that other programs kept 100% busy. See `sepulkit-tests/tests/all/network.rs`. 40 times each, and 100 times if packets get lost:

| | Median | 95% | Longest |
|---|---|---|---|
| The server's cable was out for 1 to 10 s: from then on until the controls work | 0.20 s | 0.83 s | 0.99 s |
| The same with the laptop's Wi-Fi | 0.11 s | 0.28 s | 0.45 s |
| The host was killed: from the start of the next one until the controls work | 0.47 s | 0.99 s | 1.14 s |
| The laptop suddenly has another address | 1.02 s | 1.03 s | 1.07 s |
| A prompt and its answer if 5% of all packets get lost | 0.36 s | 0.84 s | 1.44 s |
| The same with 15%, and some of the others damaged. One connection of these had to be replaced | 0.79 s | 1.95 s | 4.62 s |

If the laptop sleeps for 5 to 100 seconds, the first request after that takes 0.01 to 0.22 s, even if the network has forgotten the connection. Here, sleeping means that its process is stopped. While a long chat needs two minutes for a line with 64 kbit/s, a client on the server itself gets its answers after 2 ms, 2.5 ms at p95.

Without a network in between, on a Windows PC and with release builds, connecting takes 15 ms, 23 ms at p95. A prompt is on its way to the model after 3 ms, 7 ms at p95. When a host starts again, it takes 0.55 s until its first answer is there, 0.83 s at p95. See `sepulkit-tests/tests/all/speed.rs`.

**A phone in a pocket** can't follow everything, because each message wakes it up. So it has a second connection that only says what needs the user: a question of an agent, a failure, or an answer that nobody has seen yet.

- **It's silent as long as nobody is needed,** whatever the agents do. The host waits two seconds before it says something, so a phone doesn't ring for what the user sees or answers at once at the computer.
- **The host says all of it each time.** So a client that comes back doesn't need to know what has happened in between. A host that has just started says that it doesn't know everything yet, and until then, no notification disappears.
- **Nobody notices when it breaks.** Networks forget silent connections and tell nobody. So the phone asks now and then whether the host is still there, and looks for it if there's no answer. If a server is off for the night, that takes four seconds each time.
- **When a device was there for the last time** is the time of its last word, also for such a connection. For a lost phone, that matters.

What an attacker in the same network can still do: see that two devices talk to each other, when and how much. Cut the connection. Keep strangers' places at the door busy, so that a new device has to wait. Whoever holds an unlocked device with full control can do everything on the other one, until somebody revokes it. The keys are files that only the user can read.

## Android app

It shows what the agents do on the user's computers, and lets them answer, write and stop from their phone. No agent runs on the phone, and nothing goes through Google or any other server. [android.md](android.md) says how to build and test it.

- **Two halves.** Rust decides, with the same code as the desktop app: connections, the list of sessions, the rows of a conversation, when a button counts, and how prompts get to a host. Kotlin with Jetpack Compose draws that. They send each other messages and never wait for each other, so typing and scrolling don't depend on the network.
- **Android ends apps whenever it likes.** Drafts, prompts that wait, the place in a conversation and what the phone has rung for are on its disk before that can matter. If nothing gets there, for example because the disk is full, the app says so.
- **The key of the phone** is encrypted with one in the Android Keystore, which nobody can copy. None of it is ever in a backup.
- **Before a computer does something,** the phone makes sure who's there, unless somebody has unlocked it in the last five minutes. The user can change that. Reading, denying and stopping always work.
- **An approval needs all of the question on the screen,** as in the desktop app. A notification may not show all of it, so it has no button for that. Nothing of another app can be above it either: Android takes that away, and before Android 12, such an answer doesn't count. TalkBack says what a diff adds and removes.
- **"Allow all in this session" is far enough below yes and no** that no finger hits it by mistake, and the same rules say when it counts. But nobody has to see it before they answer the question itself, because a small screen doesn't always have room for all three. A notification doesn't have it. While nothing asks any more, the line above the prompt says so in the colour of a warning, also to whoever only watches. A tap there says what that means, and leads back. In a run of an automation, all of these say for which runs it counts, as in the window. If that changes while a question is on the screen, the user has to see it again before an answer counts. The switch for all sessions is only on the computer, but the phone says if it's on. Then the question whether the user trusts a folder doesn't claim that the agent would ask.
- **Without a connection,** what's on the screen stays there, and says since when it's old. After a long break, a host sends only the newest turns again. If somebody was reading an older one, the app loads that before anything on the screen changes. What the user writes waits. An answer to a question doesn't: it would only count later, when nobody expects it any more, so the user learns at once that it doesn't.
- **The runs of an automation share a row in the list,** as in the window. But this list goes by what needs the user, and nothing that's new is ever left out of it. So what runs every hour would fill it within a day. The row is where the run belongs that the user needs most, says what has come of that one, and leads there. A run that asks or is still at work has a row of its own, because the user looks for exactly that one. So has a run for which one of their prompts still waits on the phone. The app only knows the results while it's connected. Until then, the row says when that run was, so it already has its size.
- **What a computer needs** is said in the list and in its conversations: a sign-in, or a decision about commands that keep it from changing to another version. The user can do that from here, because maybe nobody is there. The words and the rules for it are the same as in the window.
- **What goes on [in the background](#in-the-background)** is above the prompt, as in the window. So the user sees how far a long job is, and can stop it.
- **Extensions** draw there, too: panels, which are one tap away from a conversation, blocks of code, and what their tools have for the user. Their code still runs on the computer, so whoever may only watch has no panels. The rules are those of the window, and so are the sizes in a board. Only the hands are different: holding a cell is a right click, a tap shows what a mouse would find out by resting on it, and a panel that wants keys gets them from the phone's keyboard. Somebody may tap there many times in a row, so the phone asks once who they are, until they leave. A command of an extension in a prompt goes there and not to the agent, as in the window. Unlike a prompt, it doesn't wait for a connection. If Android ends the app before it's over, nobody knows whether it has done something. So its text is in the prompt again when the user opens the conversation, and the app says why.
- **Images** are loaded when somebody is about to see them, and Android may delete them again at any time. The user's own pictures are made ready for a model on the phone, and the place where a photo was taken stays there. A long screenshot is cut into parts that overlap, because models make a picture smaller until its longer side fits, and then they couldn't read it. Like the text, all of them wait for a connection. Any other file, such as a recording, goes to the computer before its prompt, as from the window, and then the phone forgets it.
- **The last ten conversations stay on the phone,** as the host has sent them, up to 4 MB each. So somebody in the underground can read them, also if Android has ended the app in between. They say from when they are, and as soon as the host is there, only what it says counts. What's new in a session only counts as seen if the host has sent it.
- **A lost phone keeps nothing of a computer** that doesn't let it in any more: no conversations, no pictures, no notifications and no list of sessions, and the screens about it close. Without a network, it can't hear that it's locked out, so it does the same by itself if it hasn't reached a computer for two weeks. Mostly, only the computer was away for so long, and then everything comes back with it. What the user has written stays, unless they forget the computer themselves. After the two weeks, the list shows it under what isn't sent yet. After a lockout, nobody sees it until the two are paired again. The phone remembers the lockout, because a computer that lets in no other device doesn't even answer any more.
- **What's written for a session that somebody has deleted** stays on the phone. The list shows it under what isn't sent yet, and the user can take it to another session. Whoever deletes something there only loses what they've written, also if the computer is back by then and still has the session.
- **What another app shares** gets into a draft and never further by itself. It waits until the user says which session it's for, also if they look at something else before that. The app takes only what the other one is allowed to give away, because any app could send it the address of a file that belongs to the app itself.
- **A release has the app from the first second,** because the README leads to it. It's signed with a key that only the jobs of a tag can use, and without that, nothing gets published. The app looks for a later version only if the user wants that, but it says so if one of the computers has got one. Android takes an update only from whoever has that key.

**While nobody looks at it,** only the [small connection](#remote-control) stays. The user chooses how they hear from their agents:

| | What Android needs for it |
|---|---|
| At once | A service with a small notification that's always there, and no limits for its battery. Then the app also keeps its network while the phone sleeps |
| Within a quarter of an hour | Only an alarm. Android can take up to 18 minutes |
| Not at all | Nothing. The user only hears something while the app is open |

- **Each reason rings once,** also if Android has ended the app in between. Of several new ones, only the most urgent one makes a sound.
- **Nothing rings for whoever sees it already,** in the list or in the conversation. But if nobody has touched the phone for a minute, they may be gone, although the screen is still on.
- **Some makers stop every app while the phone is locked,** also one with such a service, and its alarm is gone after that. A vivo X300 Pro with OriginOS 7 does it within three seconds. If the user lets the app use the battery in the background, it rings two seconds after the question, as it should. So the app says what to choose on such a phone. If it wasn't able to work for half an hour, the list says from when to when, and leads to that choice.
- **What's on its way still gets there.** Whoever allows something and puts the phone away at once doesn't have to think about it: the large connection stays until the host has answered. If that takes longer than a minute, the phone asks again.
- **A locked phone** only says that an agent needs an answer, and not which one or what for, if the user has told Android to hide such things.

## Speed budgets

Measured with release builds on a 60 Hz display.

| Budget | Target |
|---|---|
| Key press to screen while a reply streams | p99 within 2 frames (33 ms) is the goal, 3 frames (50 ms) the limit |
| Gaps between frames | None of more than 3 frames (50 ms) in a 10-minute run |
| Switching between open sessions | p95 ≤ 50 ms |
| Opening a converted session, including an 800 MB one | p95 ≤ 150 ms |
| Opening a session that isn't converted yet | ≤ 1 s to its most recent part |
| App start to typing, host already running | p95 ≤ 500 ms. Met, unless the PC is very busy, see [Desktop app](#desktop-app) |
| Delay Sepulkit adds before a request leaves | p95 ≤ 20 ms |
| Typical panel extension from save to live | p95 ≤ 2 s |
| Controls usable after a host restart or network return | p95 ≤ 2 s |
| Idle memory of UI, host and extension process | ≤ 250 MB, with Copilot runtime and GPU memory reported separately |
| Accepted prompts lost or run twice | 0 in 10,000 runs with injected failures |

## Hours of work

Sepulkit has to be as good after hours as it was at the start. A test checks that every week, for almost five hours on each of the three systems. If you don't want to wait for it, start the workflow `endurance` on GitHub. See `sepulkit-tests/tests/desktop/endurance.rs`.

- **Everything happens at once,** on two devices with a bad network in between. One has a supervisor, like the PC of a user, and on the other one, the host is alone. There are long conversations, large outputs, pictures, questions, stops, prompts that wait, servers and jobs in the background, failures of the model, extensions that break and are rolled back, sessions of Copilot that grow while they're imported, `sepulkit` in a terminal, and somebody who uses the window without a break. Only the model is scripted.
- **It goes in rounds.** Each has the same work in another order. Then nobody does anything for a minute and a half, and the test looks at what every process needs, how long people wait, and what's on the disk. Sessions are deleted after two rounds, so all rounds should end with the same numbers. Only one session on each device goes on forever, and every round has to add the same amount to it.
- **It fails if something grows.** The first 40% of the rounds don't count, because everything needs to warm up. After that, a trend has to be certain, large enough to matter, and more than a single step. And at the end, the app, its host and an extension may still need no more than the 250 MB from above. The summary of a run has a table with all numbers.
- **It also fails if something is lost or done twice,** if a process ends that should stay, if a process or a temporary file is left behind, if there's an error in one of the logs, or if a session looks different after a restart.
- **The test itself is tested, too:** it can make the hosts lose memory, handles, threads, processes, files or time on purpose, or save a little more with each reply, and has to find each of these. It did so after 75 to 100 minutes.

The first complete run, after the warm-up and at the end:

| | Linux | Windows | macOS |
|---|---|---|---|
| Time and prompts | 4 h 43 min, 8,284 | 4 h 42 min, 8,284 | 4 h 44 min, 8,066 |
| Memory of the app, its host and an extension | 182 → 185 MB | 133 → 133 MB | 107 → 107 MB |
| Open a session in the window | 34 → 33 ms | 22 → 22 ms | 31 → 30 ms |
| Send a prompt | 1.5 → 1.5 ms | 2.4 → 2.4 ms | 4.0 → 3.1 ms |
| The host's use of a processor at rest | 0.4 → 0.4% | 0.4 → 0.4% | 0.5 → 0.5% |

## Not in v1

Other model providers, other import sources, OS sandbox, direct connections without a private network, sub-agents, worktree management and signed installers. The [Android app](#android-app) comes when it's ready, and v1 doesn't wait for it.

The OS sandbox comes first after v1. Until then, the check for irreversible commands is a seat belt, not a security boundary: a script can get around it.

## Phases

0. **Foundation** and the go/no-go tests in [gates.md](gates.md). Done.
1. **Core without a UI:** storage, loop, tools, provider, protocol host and a small command-line client.
2. **Desktop app.**
3. **Extensions, import and remote control,** in parallel.
4. **Hardening:** handover, installer, soak runs, security tests and docs.
