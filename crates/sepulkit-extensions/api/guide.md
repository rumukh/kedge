# Writing an extension for Sepulkit

An extension is one TypeScript file. It can add tools for you, and for the user commands, panels next to a session, hooks, ways to draw code blocks, and themes. It goes live while everything keeps running.{part}

<!--# just theme -->
1. Write it into a file such as `{folder}`, which is in this session's own folder for that, and call `sepulkit.publish` with its `path`. The user is waiting and sees nothing until then, so don't think it through first.
2. Switch to it with `sepulkit.show`, which needs the names of the `extension` and the `theme`. The user can undo that.
3. Then stop. With the theme in front of them, the user knows best what they want to have changed.

What isn't declared below doesn't exist. A theme needs no tests.

<!--# just mcp -->
1. Find out how others start the server. Most of them describe it for a file such as `.mcp.json`, and all of that goes into `mcp({ ... })`, with the same names. Two things are different. A package needs its version, such as `npx -y name@1.2.3`, so look up the newest one. And keys never go into the file: write `secret("NAME")` instead.
2. Write it into a file such as `{folder}`, which is in this session's own folder for that, and call `sepulkit.publish` with its `path`.
3. If it needs a key, the answer says how the user can enter it. Tell them that, and never ask for the key itself, or it stays in the conversation.
4. See whether it works by calling its `tools`, and say in a sentence or two what it can do now. The user is asked before the first use of each of them. If they want to be asked again later, they write `/NAME.ask`.

What isn't declared below doesn't exist. An MCP server needs no tests.

<!--# tool panel hook -->
1. Write the smallest version that does what the user has asked for into a file such as `{folder}`, which is in this session's own folder for that, and call `sepulkit.publish` with its path. The user is waiting and sees nothing until then. So don't think it through first, and don't draft it in your thoughts: here, a minute of thinking is only a minute of waiting, and trying something takes a second. Publishing finds what's wrong, its pictures show how it looks, and the next version can change everything, also the state. Where two ways are possible, take the simpler one.
2. Look at the pictures in the answer, repair what's wrong, and add what everybody would miss at once, such as another round of a game. Then publish it again. A new panel opens by itself, and the user has each version on the screen at once and goes on where they were.
3. Then stop, and say in a sentence or two what you could add. With the panel in front of them, the user knows best what they miss, and the next version only takes a minute. So leave out what they haven't asked for, such as options, statistics and explanations, and what's only nice to have.

<!--#-->
For an extension that you don't have as a file, `sepulkit.source` gets it.

<!--# tool panel hook -->
`sepulkit.publish` takes about a second. It checks the types, runs the tests in the real engine and draws the panels, and only what's fine goes live. The answer has everything that's wrong, pictures of the panels, and how long your code has computed. Once a panel is live, its picture has the real data of `refresh`. With `check: true`, nothing goes live. So try everything out with it, in a test. You need no Node, no other type checker and no picture of the screen for that.

What isn't declared below doesn't exist: no DOM, no Node, no packages, no timers, no sounds. TypeScript checks the types with `strict` and no stricter option. There's nothing else to read, such as an `AGENTS.md` for extensions.

## What to know beyond the types

- **State** is a plain object that you change directly, for example `projectState.items.push(item)`. Sepulkit saves it and draws the panels again. There's nothing to call for that.
- **Whose state it is:** a new session starts with an empty `sessionState`. So what the user would miss there belongs into `projectState`, which all sessions of a project share: todos, notes, results. `sharedState` is the same everywhere, such as settings, or a game.
<!--# panel -->
- **`view` only describes** what the user sees. It runs after every change, so it never changes the state and never waits. Load data in `refresh` or in a handler, keep it in the state, and show the state. Also show when it's still loading, or what went wrong. For a clock, `refresh: { seconds: 1, run() {} }` is enough, because `view` may read the time.
- **A panel** is about 350 pixels wide, and users can make it wider. Everything in it gets its size, its place and its colours from Sepulkit.
- **Equal cells** are a `board`, never many buttons: games, calendars, heatmaps. The mouse and the arrows work in it already, and `onKey` of the panel gets the other keys, such as digits.
- **What can get long** belongs into `list` or `table`. Only their visible rows are drawn. Everything else in a panel can have about 55 buttons, 65 short texts or 17 fields, and a row of a list about 4 buttons.
<!--# tool -->
- **Tools** return a short text that tells you what has happened. Throw an `Error` whose message says what to do instead. What the user should see, such as a chart, goes into `view`. For work with several steps, a panel that shows the same state keeps them up to date.
<!--# tool panel -->
- **What can't be undone** needs a `confirm`, or Sepulkit refuses to do it.
<!--# tool panel hook -->
- **Needs** are shown to the user before the extension goes live. Ask only for what it really uses, and give reasons that somebody understands who can't read the code. With `secrets` or `conversation`, which all hooks need, the user has to agree to every version. So test those well before you publish them, and leave out a hook that isn't necessary.
- **Tests** find out what the types can't. Two or three that do what you or the user will do are enough. The pictures also show each panel as a test leaves it, so go to what you want to see there, such as a full board. There's no network and there are no files in tests, so say with `fake` what's there.
- **New versions** keep the state. Keep the names of tools and the IDs of buttons and fields, too. If the shape of the state changes, `migrate` makes the old one fit.

Limits: 2 s of computing without a break, and `await sleep(0)` is one. That's enough for 40 million simple steps, or to make a sudoku that has exactly one solution, which takes 0.05 to 0.4 s. A whole test has 10 s. Also 64 MB of memory, 1 MB for a state, 10 s for a hook, 10 minutes for a tool, 1 minute for a click or a command. If a version breaks one of them or crashes, Sepulkit goes back to the last one that worked and tells you why.

`sepulkit.guide` with `{"example": "checks"}` shows an extension that uses programs, the network and a secret, `{"example": "repl"}` one that keeps a program running and returns pictures, and `{"example": "night"}` one with a theme and a hook that asks before a call.