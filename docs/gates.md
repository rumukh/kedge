# Go/no-go tests

These four tests check the assumptions that would hurt most if they turned out wrong. They use throwaway code in `spikes/`. If one fails, work stops until the owner has chosen a different approach.

| Test | Passes when | Result |
|---|---|---|
| [Model access](#model-access) | Claude, GPT and Gemini complete multi-step tool tasks through the Copilot SDK's endpoint | **Pass.** The owner accepted that it needs an undocumented setting and the user's GitHub token ([report](gates/model-access.md)) |
| [Typing while streaming](#typing-while-streaming) | The key-press budget holds on Windows | **Missed by 1 ms** at p99 in the deciding run. No long gaps. The owner decided to go on with GPUI: 33 ms stays the goal, and three frames (50 ms) are the new limit ([report](gates/typing-streaming.md)) |
| [Live extension](#live-extension) | Extensions swap during streaming, and bad ones are contained | **Pass** with typical panels. 0.2 ms over the key-press budget with the most expensive one ([report](gates/live-extension.md)) |
| [Handover from inside](#handover-from-inside) | A live session continues on a new version | **Pass** ([report](gates/self-handover.md)) |

## Model access

On Windows and Linux:

1. Sign-in works, including on a machine without a desktop.
2. A Claude model with thinking, a GPT model and a Gemini model each complete a task that needs several tool calls, streamed directly from the endpoint the SDK returns.
3. Switching between models in the middle of a conversation works.
4. Credentials are renewed before they expire and after the server rejects them.
5. Killing the Copilot runtime in the middle of a task doesn't lose the conversation.

## Typing while streaming

A window with a prompt editor and a transcript of 20,000 rows of different heights, while 200 tokens per second stream in and a key is held down:

1. Key press to screen: p99 within 33 ms at 60 Hz.
2. No gap of more than three frames (50 ms at 60 Hz) between presented frames in a 10-minute run.

GPUI has a known problem here ([gpui#126](https://github.com/zed-industries/gpui/issues/126)). Using its known workaround is fine if the budget holds.

## Live extension

1. A TypeScript panel goes from saved file to visible UI through the full path: compile, type-check, load in a separate process, draw natively. Real type errors are rejected.
2. 100 swaps during streaming stay within the frame budget above.
3. An extension with an endless loop and one that allocates without limit are contained and rolled back. The UI and the host keep running.

## Handover from inside

On Windows, with a session that is running a shell command:

1. That command asks for a handover to a newly built version and returns. The session continues on the new version with nothing lost.
2. A broken new version is detected, and the old one resumes.
