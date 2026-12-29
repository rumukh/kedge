# Live extension: result

Tested on 25 and 26 December 2026 on Windows 11 and on Ubuntu 26.04 in WSL 2, with QuickJS-ng 0.18 (`rquickjs` 0.15), `tsrs_core` 7.1.0, `oxc` 0.164 and GPUI 0.3.0. The code is in [`spikes/live-extension`](../../spikes/live-extension).

**Verdict: passes with typical panels.** A saved TypeScript panel is on screen in about 0.1 s while a reply streams in, and none of 30 bad extensions took the window or the host down.

**One miss:** with the most expensive panel the limits allow, key presses took 33.2 ms at p99. That's 0.2 ms over the budget.

## Criteria

| # | Criterion | Windows | Linux, no window |
|---|---|---|---|
| 1 | From saved file to visible panel, type errors rejected | Pass: 87 ms at p95 | Pass, up to the finished description of the panel |
| 2 | 100 swaps while streaming, key to screen p99 within 33 ms | Typical panel: pass, 32.1 and 31.1 ms. Most expensive panel: **miss, 33.2 ms** | Needs the window |
| 2 | No gap of more than three frames | Pass: none in 300 swaps | Needs the window |
| 3 | Bad extensions contained and rolled back | Pass | Pass |

How they were tested:

- **The whole path.** `live-extension check` uses the real window with real clicks and key presses. It adds a todo item, then saves a new version while a sentence is half typed, then one with a type error, then one that hangs. The list and the half-typed text survive all of it.
- **Type errors.** 22 typical mistakes, such as a misspelt field, a wrong type in the state or a call to `fetch`, give the same errors at the same positions as Microsoft's TypeScript 7.1.2. So do 10,000 randomly damaged versions of our panels: no difference, no crash.
- **Swaps.** The window comes from the test [typing while streaming](typing-streaming.md): 20,000 transcript rows, 200 tokens per second, a key held down. A new version goes live every 1.2 s. The times are read from the screen in the same way as there.
- **Bad extensions.** 20 go live and misbehave on a click, 10 must never go live. They loop, eat memory, hang inside the engine, describe absurd panels, flood the log or just throw. The 16 that need a rollback also ran in the window, one after another, while it streamed.

The times come from one final run on 26 December, except where noted. The PC wasn't idle: the CPU was 42 to 52% busy and the GPU 36 to 39%, both including the window ([load](../../spikes/live-extension/results/load.txt), [full output](../../spikes/live-extension/results/report.txt)).

## How it works

```
window <--> host --+-- builder      checks and compiles one file, then ends
                   +-- extension A  QuickJS, one process each
                   +-- extension B
```

1. The host notices the saved file and gives it to the builder.
2. An extension process loads the result and runs its tests in an engine that is then thrown away.
3. Once the old version is idle, its state moves to the new one, which describes its panel as data.
4. The host checks the description, and the window draws it with GPUI. The old process ends.

The host always keeps one started process of each kind ready.

## Speed

### From saving to seeing it

Milliseconds, 100 swaps each, while streaming and typing:

| Step | Typical panel, p50 | p95 | Most expensive panel, p50 | p95 |
|---|---|---|---|---|
| Notice the saved file | 22 | 27 | 19 | 26 |
| Type check | 17 | 23 | 11 | 16 |
| Compile, talk to the builder | 1 | 2 | 1 | 1 |
| Load and test | 10 | 13 | 6 | 8 |
| Take over, describe the panel | 2 | 4 | 107 | 126 |
| Host to window | 0.4 | 1 | 10 | 12 |
| Draw | 3 | 7 | 9 | 15 |
| Reach the screen | 16 | 26 | 20 | 27 |
| **Everything** | **74** | **87** | **185** | **215** |

- **Typical** is a task list of 114 lines with 40 rows, a filter and tests. Each version changes its heading.
- **Most expensive** is what the [limits](#first-draft-of-the-building-blocks) just allow: 51 buttons and 3,000 rows of three buttons, with every label new in every version.
- The budget is 2 s. In earlier runs with the PC at full load it took 0.1 to 0.7 s.

### Typing during the swaps

| | Key to screen p50 | p99 | Longest gap | Gaps of three frames | Four or more |
|---|---|---|---|---|---|
| Budget | | 33 ms | | allowed | 0 |
| No swaps | 19.5 ms | 31.8 ms | 49.6 ms | 2 | 0 |
| No swaps, again | 19.4 ms | 29.6 ms | 47.5 ms | 1 | 0 |
| 100 swaps, typical panel | 20.1 ms | 32.1 ms | 51.6 ms | 1 | 0 |
| 100 swaps, typical panel, again | 19.2 ms | 31.1 ms | 36.6 ms | 0 | 0 |
| 100 swaps, most expensive panel | 19.8 ms | **33.2 ms** | 50.7 ms | 2 | 0 |
| 16 bad extensions in a row | 18.7 ms | 29.9 ms | 47.9 ms | 1 | 0 |

Each run took two minutes with 3,625 key presses, the bad extensions one minute with 1,677. No key press was lost. The recording missed a single screen update, and not in a long gap.

**What the swaps add** ([comparison](../../spikes/live-extension/results/compare.txt)):

- **Typical panel: too little to measure.** p99 was 0.8 ms higher than without swaps, but two runs without swaps already differ by 2.2 ms (95% range of the difference: −0.4 to +1.9 ms).
- **Most expensive panel: 2.4 ms at p99** (+1.2 to +3.7 ms).
- **For the user,** the key pressed around a swap takes about 2 ms longer with a typical panel and 4 ms longer with the most expensive one.
- **No long gap came from a swap.** The longest during a swap was 36 ms, two frames. In all seven gaps of three frames, Windows' own window system stood still for 12 to 29 ms, which also happens [without Sepulkit](typing-streaming.md#where-the-long-gaps-come-from).

**The key-press budget has no margin even without extensions.** The typing test measured 30.3 and 34.0 ms in its 10-minute runs. With compilers using 80 to 95% of the CPU, p99 was 34 to 41 ms in short earlier runs here, with and without swaps.

## Bad extensions

| What it does | Stopped by | Good version back after |
|---|---|---|
| Loops: in a handler, in the view, in promises, while saving its state, or catching the interruption | Engine: 250 ms of CPU time per event | 260 to 301 ms |
| Hangs inside the engine, which then can't interrupt itself | Host: 500 ms of CPU time per event | 544 ms |
| Takes memory without end | Engine: 64 MB | 28 to 117 ms |
| The same, with the engine's limit out of the way | Operating system | Tested without the window |
| Describes a panel that is too large, too deep or too slow to draw | Host | 10 to 42 ms |
| Throws while describing the panel | Host | 6 ms |
| Throws in a handler | Nothing. The panel stays, the error is reported | |

- **Rolling back** itself takes 1 to 5 ms if a spare process is ready, and otherwise as long as starting one. The panel returns with the state it had before the bad version took over.
- **The host kept answering** within 11 ms.
- **A process killed from outside** comes back with its state.
- **The type checker needs the same protection.** 200 lines of legal types make it use more than 4 GB, and 100,000 nested brackets crash it. Both are refused, and nothing else notices.

The limits from outside are a Job Object on Windows and a control group on Linux. They're in place before the process gets any code. It can't start other programs, and it ends together with the host.

## Memory, calls and size

| Memory in MB | Windows, reserved | Windows, in RAM | Linux, own | Linux, in RAM |
|---|---|---|---|---|
| Extension process, waiting | 0.6 | 3.7 | 0.2 | 3.2 |
| With the todo panel | 1.2 | 5.8 | 0.5 | 4.5 |
| With 1,000 rows | 4.3 | 8.2 | 2.8 | 6.8 |
| With 5,000 rows | 12.8 | 17.2 | 12.1 | 16.0 |
| Builder, waiting | 16.7 | 3.8 | 0.9 | 4.6 |
| Builder, at its peak | 36.7 | | | 18 |

| One click, from the host and back with a new panel | p50 | p95 |
|---|---|---|
| Small panel | 0.07 ms | 0.12 ms |
| 100 rows with a button and two texts each | 1.8 ms | 2.7 ms |
| 1,000 rows | 24 ms | 28 ms |
| 5,000 rows | 116 ms | 130 ms |

A new extension process answers after about 9 ms, a new builder after 17 ms.

| Program size | |
|---|---|
| Extension process | 1.4 MB |
| Builder | 18.8 MB |
| of that the type checker (`tsrs`) | 15.5 MB |
| of that the compiler (`oxc`) | 3.3 MB |
| Microsoft's compiler as a separate program, for comparison | 29.6 MB |

Building for size instead of speed saves only 0.5 MB.

## What extension authors will miss

The language is complete up to ES2026, except for this:

| Missing | Instead |
|---|---|
| Timers, `fetch`, files, `crypto`, `URL`, `TextEncoder`, `AbortController`, `structuredClone` | The type check rejects them. Sepulkit has to offer what extensions need |
| `Intl`, and with it formatting and sorting by language | `localeCompare` and `toLocaleString` gave wrong results without a word, so the spike makes them throw. Sepulkit should offer native formatting |
| `Temporal` | `Date` |
| Decorators | Nothing |
| npm packages, more than one file | Not built yet |

QuickJS doesn't compile to machine code, so it's 2 to 30 times slower than Node 25. Parsing 1.3 MB of JSON takes 37 ms, sorting 20,000 objects 49 ms. That's enough for panels. Heavy work belongs in the host.

## First draft of the building blocks

[`api/sepulkit.d.ts`](../../spikes/live-extension/api/sepulkit.d.ts) has `column`, `row`, `text`, `button`, `input` and `list`, plus state, tests and `assert`. The [todo panel](../../spikes/live-extension/extensions/good/todo.ts) is a complete example. Three rules made it work:

1. **The app owns the text in a field.** Every edit has a number, and an extension can only change text whose latest edit it has seen. Typing never waits for the extension.
2. **Everything the user can touch has an ID.** That's how half-typed text, scroll positions and clicks find their way to the new version.
3. **State is plain data.** It moves to the new version. New fields get their defaults, and a field whose kind changed starts fresh.

**Limits have to count drawing time, not parts.** With a limit of 500 parts, some allowed panels blocked the UI thread for over 100 ms. The host now adds up what each part costs:

| Part | Drawing it for the first time, on a busy PC |
|---|---|
| Text | 50 µs, plus 0.4 µs per byte |
| Button | 70 µs |
| Input | 280 µs |
| Row or column | 20 µs, plus 20 µs per part in a row |

A panel may take 5 ms outside lists and 0.4 ms per list row. Lists may have 5,000 rows, because only the visible ones are drawn. The most expensive panel within these limits takes 9 ms to draw, 15 ms at p95. That's what missed the budget.

gpui-kit's styled button takes two to three times as long as our own. Ours is built on gpui-kit's button without a style, which already handles the keyboard and screen readers.

## What this means for the design

**Confirmed:** TypeScript, checked and compiled inside the app. QuickJS in a separate process. UI as data.

**To add:**

1. **Draw large changes in steps,** a few rows per frame, or lower the limits. Either should fix the miss above, but neither is tested. Steps also cover windows taller than the one tested, which show more rows.
2. **One process per extension.** At 1 MB reserved and 6 MB in RAM each there's no reason to share, and a bad one can't hurt the others.
3. **The type checker runs in a contained process too,** a new one for every build.
4. **Limits count CPU time.** Otherwise a busy PC gets good extensions stopped for being slow. A process that didn't get to run is restarted, not rolled back.
5. **Extension processes need normal priority.** Below normal, a build once took 7 s instead of 0.05 s on a busy PC.
6. **On Windows, crashes need care.** Windows held crashed processes for 2 to 20 s for error reporting. Sepulkit's processes have to end on their own, and the host must never wait for one that died.
7. **On Linux, the host should run as a systemd user service with `Delegate=yes`.** Without that it gets no control groups. The fallback, a limit on the process itself, passed the same tests.
8. **After an update, start every program once.** Windows holds a program it doesn't know for 0.2 to 2 s, most likely to scan it.
9. **Long lists need another way.** From about 1,000 rows on, the app should ask for the rows it shows. Describing 5,000 rows takes 116 ms per click.

**To decide:**

1. **Drop `oxc`?** `tsrs` can also produce the JavaScript, and all tests pass with that. It takes 5 ms longer and saves 3.3 MB and a dependency. I'd drop it.
2. **Rely on `tsrs`?** It's a week old and comes from the team behind `oxc`. It matched Microsoft's compiler everywhere, but only on small files, and its interface may still change. If it fails, Microsoft's compiler can do the job as a separate program, with 50 to 60 ms per check instead of 13 and 14 MB more. I'd rely on it and keep the comparison as a test.
3. **What about the user's last clicks after a rollback?** They're undone together with the bad version's state. The app should at least say so.

**Smaller things for later:** source maps, because errors name positions in the compiled code. A function to convert old state. Leaving out 3.1 MB of browser types.

## Not tested

- What else extensions should do: tools, hooks, commands, themes, transcript renderers. Also tables, code, diffs, images and free drawing.
- Access to files and network, and asking the user for it. Extensions have none here.
- Saving versions on disk. The spike keeps them in memory.
- Attackers. The extension process has no OS sandbox, so a hole in the engine would open the way to the user's files. The design doesn't promise more.
- macOS, a window on Linux, other PCs and other refresh rates.

## Licences

Checked with the root `deny.toml`. Known vulnerabilities, banned crates and sources are fine. These licences aren't on the list:

| Crate | Licence | Comes from | In the product |
|---|---|---|---|
| `unicode-id-start` 1.1.2 | (MIT or Apache-2.0) and Unicode-DFS-2016 | `oxc` | Yes. It's permissive: allow it, or drop `oxc` |
| `option-ext` 0.2.0 | MPL-2.0 | gpui-kit's icons, and GPUI's font code on Linux and macOS | Windows: only while building. Linux and macOS desktops: yes |
| `cbindgen` 0.28.0 | MPL-2.0 | GPUI for macOS | No, only while building |
| `dwrote` 0.11.5 | MPL-2.0 | GPUI | Not on Windows and Linux |

The last three come with the window, and the [typing test](typing-streaming.md#licences) has the details. `tsrs_core` is Apache-2.0 and has a NOTICE file that has to ship with Sepulkit.

## Reproduce

In `spikes/live-extension`, on Windows:

```powershell
.\measure.ps1 -Build                                      # opens no window
.\measure.ps1 -Out <folder> [-Linux <WSL distribution with Rust>]
python compare.py <folder>                                # what the swaps add
```

The measurement takes 14 minutes and writes `report.txt` and the raw numbers. For the first 12 minutes a window stays at the top left. It never takes the focus, but nothing may cover it. With `-NoWindow`, everything that needs the window is left out.

- `live-extension demo` shows the window and names the file to edit.
- `builder/examples/compare.rs` compares the type checker with Microsoft's.
- `builder/sizes.ps1` measures the program sizes.
