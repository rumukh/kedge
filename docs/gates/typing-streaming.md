# Typing while streaming

**The second criterion passes. The first isn't met reliably:** p99 was 30.3 ms in the first 10-minute run and 34.0 ms in the second, with a limit of 33 ms.

| Criterion | Limit | First run | Second run | Result |
|---|---|---|---|---|
| Key press to screen, p99 | 33 ms | 30.3 ms | 34.0 ms | Not reliably met |
| Gaps of more than three frames (50 ms) in 10 minutes | 0 | Undecided, the measurement missed updates | 0 | Pass |

Measured on 25 and 26 December 2026 with a release build of GPUI 0.3.0 and gpui-kit 1.1.0, on Windows 11 with a Ryzen 7 5800X, an RTX 4070 Ti SUPER and a 2560x1440 display at 60 Hz. The PC wasn't quiet: the CPU was 45 % and 53 % busy on average, and other programs used about 20 % of the GPU.

GPUI only gets this close with the measures listed [below](#what-sepulkit-has-to-do). With almost all cores busy, p99 was 31 to 46 ms in short runs.

## The first criterion: 1 ms too slow

In the second run, 261 of 18,004 key presses (1.4 %) took longer than 33 ms.

- **Most of the time is spent waiting for Windows' compositor.** Half of the key presses were painted within 6 ms, and 99 % within 20 ms. After that, the picture waited another 14 ms (median) until the compositor presented it, and up to 24 ms at p99.
- **The compositor's timing explains most of the difference between the runs.** In the second run it presented 9.1 ms after the start of each refresh, instead of 6.0 ms (medians). The median and the p99 of key press to screen both rose by 3.7 ms.
- **On the display itself the runs hardly differ.** Counted up to the moment the display starts drawing the picture, p99 was 39.8 and 40.6 ms.

Not shown: why the compositor presented later, and whether a quiet PC would stay within the limit. Stalls of the window system ([see below](#where-the-long-gaps-come-from)) aren't the reason: without the key presses that met one, p99 is 33.8 ms.

**So the budget has no margin at 60 Hz, and the owner has to decide.** He can keep it as a goal and accept about 30 to 34 ms on a half-busy PC, or allow three frames (50 ms). Both runs met that even at p99.9, with 39.8 and 42.9 ms.

## The second criterion: no gap over three frames

Before the second run, the owner decided to count in frames: gaps of up to three pass, four or more fail. At 60 Hz, three frames take 50.04 ms.

| Gaps by length | First run | Second run |
|---|---|---|
| One refresh | 35,846 | 35,692 |
| Two | 53 | 135 |
| Three | 4 | 4 (49.6 to 52.3 ms) |
| Four or more | 1, but five updates were missed in it | 0 |
| Screen updates missed by the measurement | 10 | 0 |

In the first run, the measuring program was held up and missed updates in its two longest gaps, 99.7 and 50.4 ms. Windows kept updating the screen and the window kept painting, so the gaps probably weren't there, but that run can't prove it. The program was then changed: it runs before other programs, no longer waits for the GPU and marks every gap in which it missed updates.

### Where the long gaps come from

**Shown:**

- In the second run, Windows' window system stood still for 17 to 29 ms within each of the four gaps of three frames. There were only 17 stalls of 14 ms or more in the whole run, so that's no coincidence.
- In a 5-minute run that recorded what the UI thread was doing, there were 12 pauses in which the window drew nothing for more than 26 ms. In 8 of them, the UI thread was waiting for a lock inside Windows' own window functions, such as `GetMessage`. In the other 4 it had nothing to do, because key presses and new text both arrived late.
- **The same stalls happen without Sepulkit.** With no Sepulkit window open, a small program that only sends messages to itself was held up for 14 to 36 ms about once a minute, and more often for 5 to 9 ms. That was the same in three runs of 5 minutes ([times](../../spikes/typing-streaming/results/stalls-without-sepulkit.txt)).
- In five pauses looked at in detail, a key press waited 25 to 28 ms for the UI thread. The next frame then missed the compositor's deadline as well, so the press took three refreshes to show.

**Not shown:**

- Which program causes the stalls. None stood out, and some system processes can't be inspected without admin rights.
- That stalls also caused the long gaps in the first run. They look the same, but that run didn't record stalls.
- That a quieter PC has fewer of them.

## How it was measured

`spikes/typing-streaming` has two programs. One shows the window: gpui-kit's multi-line text area with inline chips, below a transcript of 20,000 rows of Markdown, code and diffs. A thread stands in for the host and delivers 200 tokens per second. The other program holds a key down and watches the screen.

- **Keys** go only to the window's own handle, 30 per second like Windows' key repeat. After 10 minutes the editor holds 18,000 characters.
- **The screen** is read through desktop duplication, which reports when Windows' compositor presented each picture. The window paints a strip of black and white cells that says how many characters and tokens it has received, so every screen update shows which key presses it contains.
- **Check:** in all 591 screen updates checked, the strip and the editor's own pixels changed together, never one without the other.

"Key press to screen" ends when the compositor presents the picture. The display starts drawing it at its next refresh, 7 to 10 ms later.

## What Sepulkit has to do

The planned comparisons on a quiet PC were dropped. The numbers in this section come from runs of 15 seconds while other sessions were compiling, with 72 to 100 % of the CPU busy. The variants took turns, so compare them with each other and not with the limit. All of them are in [`results/loaded-pc.txt`](../../spikes/typing-streaming/results/loaded-pc.txt).

| Transcript updates every 33 ms | p99 in each run |
|---|---|
| GPUI as it is | 296, 309 ms |
| UI thread above normal priority | 49, 209 ms |
| Whole process above normal priority | 50, 51 ms |
| The same, and a paint every 8 ms | 37, 39 ms |

| Transcript updates every 16 ms, process above normal priority, rows reused | p99 in each run | Median |
|---|---|---|
| GPUI's own painting | 43, 43, 56 ms | 25 to 27 ms |
| A paint every 8 ms | 34, 36, 37 ms | 22 to 24 ms |
| A paint after every change | 35, 35, 37 ms | 19 to 20 ms |
| Replies of 6,000 tokens, split into rows | 36, 38 ms | 20 to 22 ms |
| Replies of 6,000 tokens, each in one row | 79, 94 ms | 27 to 29 ms |

1. **Ask Windows for a paint after every change.** GPUI draws after a key press but presents only when Windows sends `WM_PAINT`, which waits until no other message is left ([gpui#126](https://github.com/zed-industries/gpui/issues/126)). A small thread that calls `RedrawWindow` with `RDW_INVALIDATE | RDW_UPDATENOW` after each change avoids that. The known workaround does the same every 8 ms, even when nothing happens.
2. **Run the UI process above normal priority.** Without it, typing stalled for 100 to 480 ms while other programs used all cores. Raising only the UI thread isn't enough, because it waits for locks held by threads that don't get to run. Lowering the priority of builds instead isn't a good idea: the live-extension test reports that work at low priority was held up for as long as 7 seconds.
3. **Split long replies into several rows,** here at the first paragraph end after 1,500 characters. A growing row is laid out in full on every update.
4. **Reuse unchanged rows.** GPUI lays out every visible row again for each frame unless each one is a cached view. That saves about a third of the CPU work per frame. It had no clear effect on p99.
5. **Update the transcript about once per refresh,** not once per token.

| Time between transcript updates | p99 in each run | CPU while typing, share of one core |
|---|---|---|
| 5 ms, every token | 34, 37 ms | 100 % |
| 16 ms | 28, 32 ms | 45 % |
| 33 ms | 38, 39 ms | 30 to 35 % |
| 50 ms | 34, 42 ms | 27 % |
| 100 ms | 33, 33 ms | 21 % |

16 ms is a good default. Longer intervals save CPU without a clear effect on typing, which may suit battery use, but the text then moves less smoothly.

## CPU, memory, start and build

From the second 10-minute run. The first gave nearly the same:

| | CPU, share of one core | Memory (private working set) |
|---|---|---|
| Idle | 2.1 % | 48 MB |
| Streaming | 31 % | 61 MB |
| Typing while streaming | 47 % | 75 MB after 10 minutes |

GPU memory wasn't measured.

**Start to first frame** took about 630 ms, the median of 20 starts with 60 to 73 % of the CPU busy. **The design allows 500 ms until the user can type, so that budget is at risk.** Neither the p95 nor a quiet PC was measured.

| Step | Reached after |
|---|---|
| Program runs | 21 ms |
| GPUI ready, mostly creating the Direct3D device | 330 ms |
| gpui-kit ready, mostly reading Windows' fonts | 424 ms |
| Window open | 537 ms |
| First frame on screen | 628 ms |

- gpui-kit looks for a font that doesn't exist, and GPUI 0.3.0 answers that by reading all of Windows' fonts again. With GPUI's main branch this step took 5 ms instead of about 95, in two starts.
- Reading the fonts and preparing the transcript on other threads while GPUI starts saved 70 to 160 ms. The numbers above include that.

**Build times** were measured once, while other sessions were compiling: 261 s for a clean debug build and 456 s for a release build. After a change in the window code it's 21 to 43 s and 13 to 16 s. On a quiet PC they weren't measured.

## Which versions to pin

**`gpui = "=0.3.0"` and `gpui-kit = "=1.1.0"` from crates.io.** GPUI's main branch (`9b5c8f9`) showed no clear advantage while typing. These are runs of 15 seconds on the loaded PC:

| p99 in each run | GPUI 0.3.0 | GPUI main |
|---|---|---|
| GPUI's own painting | 43, 43, 56 ms | 39, 39, 53 ms |
| A paint every 8 ms | 34, 36, 37 ms | 37, 37, 47 ms |
| A paint after every change | 35, 35, 37 ms | 31, 33, 37 ms |

- Main still needs the workaround, and has an open problem with requests that come a few milliseconds apart ([gpui#1000](https://github.com/zed-industries/gpui/issues/1000)).
- gpui-kit 1.1.0 doesn't compile against main without changes, and `deny.toml` allows no dependencies from git.
- Main used 40 to 50 % less CPU when idle and doesn't have the slow font check. It's worth moving to the next GPUI release once gpui-kit supports it.

## Licences

Everything is permissively licensed except three crates under MPL-2.0, which `deny.toml` rejects:

| Crate | Why it's there | Where |
|---|---|---|
| `option-ext` 0.2.0 | Finds the user's folders, through `dirs` | Windows: only while building, and gone without gpui-kit's default `assets` feature. Linux and macOS: part of the program, through GPUI's font code |
| `dwrote` 0.11.5 | Windows fonts, through GPUI's `font-kit` | Listed, but never compiled for our targets |
| `cbindgen` 0.28.0 | Build tool of GPUI's macOS part | macOS builds only, not part of the program |

For Windows, the check passes without the `assets` feature. **For the Linux and macOS previews the owner has to decide** whether to allow `option-ext` as an exception. MPL-2.0 applies per file, so Sepulkit's own code would keep its licence.

## What it means for the design

- **Recommendation: stay with GPUI and gpui-kit.** What's missing is 1 ms, and most of the time passes while the finished picture waits for the compositor. I expect that any toolkit that draws through the compositor would wait there, too, but haven't measured it. The decision is the owner's, because the first criterion isn't met reliably.
- **Windows can hold up every window for 14 to 36 ms.** Sepulkit can't prevent that, because it also happens without Sepulkit.
- **The 500 ms start budget is at risk.** The window alone needs about 630 ms on a busy PC.
- **Extension panels belong next to the transcript, not around it.** When a cached view changes, GPUI draws everything inside it again, even parts that are cached themselves.
- **Very long lines are slow in gpui-kit.** Its text area wraps the whole edited line again on each key press. With 18,000 characters in one line, p99 while streaming was 43 and 46 ms on the loaded PC, compared with 30 and 32 ms in an empty editor.
- **A handover mustn't wait for the old UI process to disappear.** On the loaded PC that took up to 20 seconds after it was told to quit.

## Limits of this test

- One PC, one graphics card, one display at 60 Hz and 100 % scaling.
- The keys skip the keyboard, its driver and Windows' input queue.
- The window doesn't have the focus, so the text cursor isn't drawn and Windows doesn't favour the program.
- The reply comes from a thread in the same process, not from a host over a pipe.
- Not covered: input methods for other scripts, and selecting text or scrolling while text streams in.

## Reproduce

These commands open a window that stays on top but never takes the focus. Leave the top left of the screen uncovered. In `spikes/typing-streaming`:

```powershell
.\measure.ps1 -Parts final                 # the 10-minute run, 12 minutes in all
.\compare-gpui-main.ps1                    # builds against GPUI's main branch and prints the path
.\measure.ps1 -GpuiMain <that path>        # everything, including the comparisons left out here
```

The two runs are in [`results/final-1.txt`](../../spikes/typing-streaming/results/final-1.txt) and [`results/final-2.txt`](../../spikes/typing-streaming/results/final-2.txt). `cargo run --release -- help` lists the settings.
