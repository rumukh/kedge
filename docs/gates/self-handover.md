# Handover from inside: result

**Verdict: pass on Windows, both criteria.** The same test also passes on Linux.

A session can run a command that asks for a newly built version of Sepulkit, and carry on running on that version. If the new version is broken, the old one comes back and the agent is told why.

The supervisor in the design is the right approach, but it needs the changes under [What this means for the design](#what-this-means-for-the-design). Most of them come from failures in earlier runs of this test.

| Passes when | Verdict | Evidence |
|---|---|---|
| 1. The command asks for a handover to a newly built version and returns. The session continues on the new version with nothing lost. | Pass | 50 handovers in a row, each to a separate build. In another scenario the session changed a copy of its own source, built it and carried on running on the result. |
| 2. A broken new version is detected, and the old one resumes. | Pass | 10 kinds of broken version. The old one resumed every time. |

In the final 88 runs on Windows, processes were killed at every stage of the swap, and 644 times at random moments. Nothing was lost and no command ran twice.

87 of the 88 runs passed. The other one, with files being locked at random, failed because of a mistake in the test: it waited for a version to be deleted that had never been used. Its handovers and all checks were fine. With the mistake corrected, the scenario passed when it was run once more.

## How "nothing lost" was checked

After every run all processes were killed without warning. Then the session files were compared with what the clients had been told, and with a ledger that only the commands themselves write to:

- Every acknowledged prompt is stored once and ran once, also when the client sent it several times.
- Every command that finished ran once. None ran twice. If a host died while a command was running, the model was told "outcome unknown, check before repeating", and the command wasn't run again.
- Everything a client was shown is in the file, unchanged and without gaps.
- What the model was sent is only ever extended, also across versions.

The final runs on Windows checked 26,728 prompts and 3,150 commands. The checks were tested as well: a host that runs a command again, one that forgets a prompt and one that accepts a prompt twice were all caught.

## What was tested

Real processes and separate builds on Windows 11, with a scripted model and Microsoft Defender's real-time protection on. Commands ran in a Job Object that kills everything in it and refuses breakaway. Everything in this table passed.

| Asked for | What was done |
|---|---|
| Separate build, own folder | Every version was compiled on its own and started from its own folder. |
| Request from inside the Job Object | The command talks to the host over the pipe and starts nothing. A process that tried to leave the job got error 5. A detached one ended with its command. |
| Client reconnects, prompts are accepted once | One client typed all the time and a second one watched. 2,705 prompts were waiting while no host was there. Hosts were also killed between saving a prompt and acknowledging it. |
| Another long command | It ended in time, the user waited (once with the real 60 s), the user interrupted it, the user decided late, nobody answered, and it ran in the same step as the request. |
| Broken versions | Not a program, damaged file, start never returns, crash at start, hang at start, failed health check, hang while taking over, crash soon after, hang soon after, crash after probation. |
| Kills at each stage | Supervisor, old host and new host at 28 exact points and at 14 moments from outside, also two or all three at once. |
| Many in a row | 50, each to a separate build. |
| Random kills | 500 rounds with 644 kills. 286 handovers completed, 151 went back. In the other rounds the host died before it had saved the request. |

Beyond the request: 250 session files, two sessions asking at once, a second host started by hand, a damaged session file, files locked at random as by a rough virus scanner, and replacing the supervisor while sessions run.

## Numbers

Time without a host, as the client sees it. Other work kept the computer 60 % busy during the 50 handovers, and 83 % (median) in all runs.

| Situation | Median | 95 % | Longest |
|---|---|---|---|
| 50 handovers in a row, until connected again | 43 ms | 59 ms | 65 ms |
| The same, until the next prompt is accepted | 50 ms | 67 ms | 78 ms |
| Back to the old version after a crash, a hang or a failed check (23 cases from the last two full runs) | 0.23 s | 3.2 s | 7.6 s |
| Supervisor and both hosts die at once. The client waits 3 s before it starts a supervisor (10 cases from the same runs) | 3.2 s | 3.3 s | 3.3 s |

If the new version hangs while taking over, its time limit comes on top: 5 s in the test, 10 s by default.

The budget is 2 s (95 %) after a host restart. Handovers stay far below it, but a fully loaded computer can miss it:

- **Going back:** three of the 23 cases took longer than 0.6 s, all of them at 86 to 100 % load. The old version has to be started again, and starting programs is slow then.
- **Going forward:** in an earlier run another large build started halfway. The 11 handovers during that build took 0.4 to 3.3 s.

Other numbers:

- **Preflight:** starting the new version took 0.3 s (median), 1.2 s (95 %) and 13 s at worst. The old one keeps serving meanwhile, so the user doesn't notice.
- **Virus scanner:** Defender never kept a file locked long enough to need a second try. It does slow down the first start of a program it hasn't seen: 0.6 s, against 0.1 s for the second start.
- **Supervisor:** 1 MB of memory, about 900 lines of code.

## How the swap works

The supervisor saves each stage in a journal before it acts on it. When it's restarted, it reads the journal and carries on.

| Stage | What happens | Old host dies | New host dies |
|---|---|---|---|
| Request | The host saves the request, holds the session at the end of its step and tells the supervisor. | It restarts and asks again. | |
| Preflight | The new version starts on standby. It checks what it can without touching a session. | It restarts, preflight goes on. | Called off. The old one never stopped. |
| Draining | No new steps. Running commands get 60 s, then the user decides. | Its commands end with it. The new one takes over. | Called off. The old one resumes. |
| Releasing | The old host closes the sessions and exits. | Same as exiting. | The old version starts again. |
| Taking over | The new host opens the sessions, checks itself and opens the pipe. | | Back to the old version. |
| Probation | The new host serves and is watched. | | Back to the old version. |

If the supervisor dies, the hosts keep running and one of them starts it again.

Default limits in the test code: 60 s for preflight, 60 s for running commands, 10 s to take over, 10 s of probation. A main loop that makes no progress for 30 s counts as stuck, or 5 s on probation. Most scenarios used a shorter probation of 1 to 1.5 s to save time.

## What this means for the design

Changes to make, most important first. All of them are in the test code and were tested, except for the service or login entry in the last one.

| Change | Why |
|---|---|
| **Start the new version before stopping the old one.** | A version that can't start is caught while the old one still works. It also hides a slow start. |
| **Tell slow from stuck.** Answer the supervisor from a thread of its own and say what the main loop is doing. Keep starting programs out of the main loop. | Simple pings killed a healthy host five times in a row on a busy computer, and a slow disk made a good version look broken. |
| **Go back after probation, too.** If the current version fails three times within ten minutes, the one before it returns. | A version that hung towards the end of its probation slipped through, and nothing ever replaced it. The check is stricter now, but a version can always fail just afterwards. |
| **Turn off Windows' error dialogs** in the supervisor. Child processes inherit that. | Starting a file that isn't a program opened a dialog, and the call only returned once someone closed it. |
| **Open only sessions with unfinished work** when taking over. This needs an index that may list too many, but never too few. | With 250 sessions the client was cut off for 5.5 s. With the index it was 0.1 s. |
| **Don't let one bad session file count as a broken version.** | Otherwise it fails the health check of every version, and no update gets through. |
| **After opening a session file, check that it isn't read-only.** | If something else has the file locked at that moment, SQLite opens it read-only without an error. The first write then ended the host. |
| **Make sure something starts the supervisor.** | If all three processes die, nothing is left to restart them. The client did it here. A machine without a client needs a service or a login entry. |

Decisions for the owner:

- **Waiting has no end.** If nobody answers the question about a long command, no session does anything new until that command ends. Suggestion: let the other sessions carry on and try again when it has ended.
- **"Storage changes only ever add" may not be enough.** If a new version saves a new kind of unfinished work, the old one can read the file but doesn't know that something is left to do. Suggestion: don't use new storage features before probation is over. This is a thought, not a test result.
- **Updating the supervisor** works like surviving its death: stop it and start the new one from its own folder. That was tested with a copy of the same program, not with a new version.
- **Going back could be as quick as going forward** if the old host stayed on standby during probation. Not tested.

## Linux

All 83 scenarios pass on Ubuntu 26.04 in WSL 2, including 50 handovers in a row (33 ms median, 236 ms longest) and 200 rounds with 255 random kills. Three things differ from Windows:

- **Commands don't die with a killed host.** Each one runs in a cgroup of its own, and the supervisor ends what a dead host left behind before another one gets the sessions. In these runs that was 34 processes of 19 hosts.
- **It needs a cgroup that Sepulkit may change,** such as a systemd service with `Delegate=yes`.
- **A command can move a process out of its cgroup on purpose,** and that process then survives. A Job Object prevents this.

## Not tested

- Loss of power. Everything is flushed to disk before it's acknowledged, but only killed processes were tested.
- A real window, a real model, the Copilot runtime and the extension process.
- Other virus scanners, very large session files, and a computer that goes to sleep during a swap.
- Damage in the middle of the supervisor's journal.
- Access rights of the pipes. They use the Windows defaults, which should be narrowed to the current user.

## How to repeat it

```powershell
cd spikes\self-handover
cargo build --release
.\target\release\facts.exe       # what the design takes for granted about Windows
.\target\release\gate.exe list   # all scenarios
.\target\release\gate.exe        # builds 62 versions, then plays everything, about an hour
.\target\release\gate.exe soak   # only scenarios with "soak" in their name
```

Results are added to `target\gate\results.jsonl`. The folder of a failed scenario is kept next to it. The test ends every process it started and creates no startup entries or scheduled tasks.

On Linux, start it with `systemd-run --user --pipe --wait -p Delegate=yes --working-directory="$PWD" ./target/release/gate`.

## Dependencies

`cargo deny --config ..\..\deny.toml check` passes. All 53 crates are permissively licensed. `rusqlite` also compiles SQLite itself, which is in the public domain and doesn't show up in that check.
