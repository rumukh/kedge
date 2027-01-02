---
name: release-sepulkit
description: Publishes a new version of Sepulkit for everybody, on GitHub. Read it before you set another version number, push a tag such as `v0.9.1`, or merge many branches for the next version, and as soon as a published version has a mistake.
---

# Publishing a version of Sepulkit

Whoever clicks on "Update" gets what you publish here, and all of their conversations go on in it. So each version is tested, rehearsed and looked at again. Only do that if the user wants a new version for everybody. To use a change yourself, `sepulkit handover` is enough: see the skill `change-sepulkit`.

It takes two hours or more, and nearly all of that is waiting for GitHub. The scripts that are named here are next to this file. They need PowerShell 7 and `gh`.

## Before it

1. **Collect everything on one branch** that has `main` in it. After each merge, all of it has to compile together. GitHub only tests the whole on a Mac if the branch has `mac` in its name.
2. **Set the number** in `Cargo.toml` and in `crates/sepulkit-builder/Cargo.toml`. Then run `cargo metadata --offline --format-version 1` in both places, so that the lock files know it, too. The last part of the number is for repairs, and the one in the middle for something new.
3. **Look into `crates/sepulkit-host/tests/tools`.** If a tool says something new about itself, there's a file with the number of this release. Never change those of released versions. The test that reads them says what to do.
4. **Push, and wait for `ci`, `android` and `phone`:** `wait-runs.ps1 -Runs ID,ID`. Windows and Linux have to be green.
5. **Have a release built that nobody gets:** `gh workflow run release.yml --ref BRANCH`. It's installed, updated and removed on computers that have never seen Sepulkit.
6. **Rehearse it here:** `gh run download RUN --name release --dir FOLDER`, and then `rehearse.ps1 -From FOLDER`. That updates a copy of Sepulkit, in which a real conversation has to go on. It costs about 0.3 credits. If people still have an older version than the last one, also do it with `-Before`.
7. **Try what's new** in that copy, as a user would. Tests only find what somebody has thought of.

## Publishing

1. **Write the note** in a file, for people who use Sepulkit and not for those who build it: what they can do now, and what was wrong before. They read the first paragraph before they update, and it's in the list of their versions. Look at the last one with `git tag -l --format='%(contents)' v0.9.1`.
2. **Push:**

   ```sh
   git push origin BRANCH:main
   git tag --annotate vNUMBER -F NOTE
   git push origin vNUMBER
   ```

   GitHub builds it, tries it out once more, and only publishes it if all of that works. That takes about 40 minutes.
3. **Look at what people get:** `check-release.ps1 -Tag vNUMBER`. Then `rehearse.ps1` without `-From`, which takes the update from GitHub as everybody does.
4. **Tell the user what's new.**

## When something is red

`why-failed.ps1 -Run ID` says which tests have failed, and why. If that isn't enough, `gh run download ID --pattern "failed-*"` has all that the hosts in these tests have said.

- **Find the cause each time,** also if it works when you try again. A test that fails now and then hides the next real mistake.
- **On a busy computer, everything takes longer.** A test mustn't count on a pause. It waits for a sign that something has happened, such as a line in a log.
- **If it's only the computer,** `gh run rerun ID --failed` does the failed jobs once more.

## When a published version has a mistake

1. **Stop the update at once:** `gh release edit vLAST --latest`, with the last version that was fine. From then on, nobody gets the bad one with a click.
2. **Tell the user** what happens in that version, whom it concerns, and what they should do until there's another one.
3. **Publish a repair with the next number.** Start from the tag of the bad version and change nothing else, so nothing new can go wrong. It needs a test that fails without the repair.
4. **Never move a tag, and never replace or delete a release.** Some people have it already.

That has happened with 0.9.0. Two tools had another description, so the model would have read every conversation from its beginning again, at the full price. All tests were green, and the rehearsal didn't have an old conversation in it. That's why it has one now.
