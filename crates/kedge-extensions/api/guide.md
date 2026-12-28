# Writing an extension for Kedge

An extension is one TypeScript file. It can add tools for you, and for the user commands, panels next to a session, hooks, ways to draw code blocks, and themes. It goes live while everything keeps running.

1. Write the file, for example to `{folder}`.
2. Call `kedge.publish` with its path. That checks the types, runs the tests and draws the panels. The answer has everything that's wrong, or what the user sees now.
3. To change it later, edit the same file and publish it again. For an extension that you don't have as a file, `kedge.source` gets it.

What isn't declared below doesn't exist: no DOM, no Node, no packages, no timers.

## What to know beyond the types

- **State** is a plain object that you change directly, for example `projectState.items.push(item)`. Kedge saves it and draws the panels again. There's nothing to call for that.
- **Whose state it is:** a new session starts with an empty `sessionState`. So what the user would miss there belongs into `projectState`, which all sessions of a project share: todos, notes, results. `sharedState` is the same everywhere, such as settings.
- **`view` only describes** what the user sees. It runs after every change, so it never changes the state and never waits. Load data in `refresh` or in a handler, keep it in the state, and show the state. Also show when it's still loading, or what went wrong.
- **Tools** return a short text that tells you what has happened. Throw an `Error` whose message says what to do instead. What the user should see, such as a chart, goes into `view`. For work with several steps, a panel that shows the same state keeps them up to date.
- **What can get long** belongs into `list` or `table`. Only their visible rows are drawn.
- **What can't be undone** needs a `confirm`, or Kedge refuses to do it.
- **Needs** are shown to the user before the extension goes live. Ask only for what it really uses, and give reasons that somebody understands who can't read the code. With `secrets` or `conversation`, which all hooks need, the user has to agree to every version. So test those well before you publish them, and leave out a hook that isn't necessary.
- **Tests** are worth it, because they find out what the types can't. Two or three that do what you or the user will do are enough. There's no network and there are no files in them, so say with `fake` what's there. Handlers have the same limits as live, and a whole test has 5 s of computing.
- **New versions** keep the state. Keep the names of tools and the IDs of buttons and fields, too. If the shape of the state changes, `migrate` makes the old one fit.

Limits: 250 ms of computing without a break (`await sleep(0)` is one), 64 MB of memory, 1 MB for a state, 10 s for a hook, 10 minutes for a tool, 1 minute for a click or a command. If a version breaks one of them or crashes, Kedge goes back to the last one that worked and tells you why.

`kedge.guide` with `{"example": "checks"}` shows an extension that uses programs, the network and a secret, and `{"example": "night"}` one with a theme and a hook that asks before a call.
