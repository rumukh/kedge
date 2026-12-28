---
name: change-kedge
description: Changes the Kedge that the user works with, from inside. Read it before you run `kedge handover`, when the user wants to use what you've changed in Kedge's own code, and when Kedge has gone back to an earlier version.
---

# Changing Kedge from inside

`kedge handover` builds Kedge from this code and changes the running Kedge to it. If you run in Kedge yourself, this conversation goes on in the new version, and so do all others. The user's window comes back in the same place, with everything they were writing.

If the new version doesn't work, the last one comes back by itself. So a mistake costs a few minutes and nothing else. You don't have to ask the user before each change, unless they want that.

## How to do it

1. **Work in a folder of your own,** such as a worktree of this repository, and let Cargo build in there. If `CARGO_TARGET_DIR` leads two copies of the code to the same folder, Cargo mixes them up, and you may test what somebody else has written. Only `kedge handover` can deal with that. Never change anything in Kedge's own folder.
2. **Test it first,** as `AGENTS.md` says. At least run the tests of what you've changed, and `cargo test -p kedge-tests` if it's more than words and looks. A version that starts isn't yet one that works.
3. **Commit it.** `kedge handover` refuses code that doesn't have the commit of the version that runs, because the user would lose what's in there. If it does, merge that commit. It tells you which one it is.
4. **Hand over,** in the folder with the code:

   ```sh
   kedge handover --note "The list shows how long each agent has been working"
   ```

   The note is what the user reads about it. The first build in a folder can take an hour on a busy computer, so give the command a limit of two hours. Later ones take a few minutes.

5. **End the step.** Don't wait for anything, and don't start other commands at the same time. Your next step already runs in the new version, and you hear there whether it has worked.
6. **Look at what you've changed,** now that it's running. Then tell the user what's new.

Commands of other agents get a minute to come to their end. If they need longer, Kedge asks the user about them. That can take a while, and your next step comes after it.

## When it goes wrong

- **It isn't built.** Nothing has happened. Fix it and do it again.
- **Another version was faster.** Nothing has happened either. `kedge handover` says what's in that one. Merge it and do it again.
- **Kedge is still the last version, or it is again.** You hear why. If that isn't enough, look into `supervisor.log`, `host.log` and `desktop.log`. `kedge versions` says where they are.
- **The user has called it off.** Then leave it like that until they want it.
- **It runs, but you or the user don't like it.** `kedge versions back` changes to the version before, in the same way. The user can also do that in the settings of the window, or in any terminal.

## What to keep in mind

- **An older version has to read what this one writes,** because it may come back at any time. So only add to what's saved, and never give something a new meaning.
- `kedge versions` lists all versions, where each comes from, and which one runs.
- The shell of an agent finds the `kedge` of the version that runs. In another terminal, it's `bin/kedge` in Kedge's folder.
- If you try something with a Kedge of its own, `KEDGE_FOLDER` and `KEDGE_PIPE` say where that is. Set them only for these commands. If they stay in your shell, everything after that is about the other Kedge.
- Never end Kedge's processes to help a change along. If something hangs, Kedge finds out by itself.
