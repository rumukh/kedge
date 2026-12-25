# Model access: result

Tested on 25 December 2026 with Copilot SDK 2.0.17-preview.9 and Copilot runtime 1.0.130-9, on Windows 11 and on Ubuntu 26.04 in WSL 2. The code is in [`spikes/model-access`](../../spikes/model-access).

**Verdict: passes on Windows. Linux is open: everything is ready to run there, but the sign-in needs the owner.**

Two facts differ from what the design assumes. The owner should accept them before anything is built on this:

1. **The call is off by default.** Without a switch, the runtime refuses `session.provider.getEndpoint` with this message: `To enable this API, set COPILOT_ALLOW_GET_PROVIDER_ENDPOINT=true`. The SDK's documentation doesn't mention the switch. In the SDK's repository it only appears in a test setup (`rust/tests/support/e2e_support.rs`). Microsoft's [TypeAgent](https://github.com/microsoft/TypeAgent) (MIT) relies on the same switch in the same way (`ts/packages/aiclient/src/copilotSettings.ts`). The call itself is marked experimental. If GitHub closes it, Kedge loses all model access at once.
2. **The credential isn't short-lived.** Kedge gets the user's own GitHub OAuth token, the one the Copilot CLI signed in with. No model reported an expiry. Such a token works until someone revokes it or nobody uses it for a year.

## Criteria

| # | Criterion | Windows | Linux |
|---|---|---|---|
| 1 | Sign-in | Pass, with the Copilot CLI's existing sign-in | Open. A sign-in code is issued without a desktop |
| 2 | Tool tasks with Claude, GPT and Gemini | Pass | Open |
| 3 | Switching models in a conversation | Pass | Open |
| 4 | Renewing credentials | Pass after a refusal. Before expiry only with a made-up expiry, since there's no real one | Open |
| 5 | Killing the runtime during a task | Pass | Open |

How they were tested:

- **Tool tasks.** Every file names the next one at random, so the model needs at least five tool calls in a row and can't guess or run them in parallel. The program checks the answer on disk. Passed with Claude Opus 5.6, Haiku 5.5 and Haiku 4.5, GPT-6.2 Sol, GPT-6 Luna, Gemini 4 Neon, Grok 4.7 and MAI Code 2 Flash.
- **Switching.** Claude, GPT, Gemini and Claude again between prompts, then another model after every single reply inside a tool loop. Afterwards each model listed the results of all five tasks correctly.
- **Refused credential.** All three APIs answer 401 to a made-up token in the right format. The spike asks the runtime once more and the task goes on.
- **Killed runtime.** Killed while a reply was streaming and between two tool calls. The task finished with the credential it already had. A new runtime started when a new endpoint was needed. The saved conversation was complete every time.

## What the endpoint reports

| Models | `type` | `wireApi` | Path to call |
|---|---|---|---|
| Claude | `anthropic` | none | `/v1/messages` |
| GPT, Grok, MAI | `openai` | `responses` | `/responses` |
| Gemini | `openai` | `completions` | `/chat/completions` |

- **Transport** isn't reported for any model. The spike uses HTTP with server-sent events. WebSocket isn't tested.
- **The base URL** depends on the user's Copilot plan. Don't hard-code it.
- **`auto`** is in the model list but can't be called directly (400). Kedge has to hide it.
- **The model list** has all that's needed for each model: effort levels, kind of thinking, context size and prices.

## Identity

The SDK returns these headers and says that callers must send them:

| Header | Value |
|---|---|
| `Copilot-Integration-Id` | `copilot-sdk` |
| `Copilot-Harness-Id` | `copilot-sdk` |
| `Editor-Version` | `kedge/0.0.0`, the name Kedge gives when it connects |
| `User-Agent` | `copilot/1.0.130-9 (win32 unknown) term/unknown` |

This is honest: SDK plus Kedge. It depends on which program is started, though. The `copilot` command-line program returns `copilot-developer-cli` instead, which would pass Kedge off as the official CLI. **Kedge should only ever start `copilot-runtime`.**

## Thinking blocks and model switches

One rule worked in every test: **keep one history and send each reply back exactly as it came to every model with the same API. A model with another API gets only the text and the tool calls.**

| | Claude | GPT | Gemini |
|---|---|---|---|
| Form | `thinking` block with a `signature` | `reasoning` item with `encrypted_content` | `reasoning_opaque` in the message |
| Left out | Accepted | Accepted | Accepted |
| Written by another model | Used or silently ignored | Silently ignored | Only one model available |
| Damaged | 400 | 400 | Ignored |
| Something before it changed | See below | Kept | Kept |

**If the system prompt, the tools or an earlier message change,** Opus 5.6 and Sonnet 5.6 lose all thinking after that point. [Anthropic's documentation](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks) announces an error for this. Through Copilot there is none: the thinking just disappears, and only the number of input tokens shows it. The older models tested (Opus 5.5, Sonnet 5.5, Haiku 5.5, Sonnet 5 and Haiku 4.5) keep it.

**There's a way to test for this.** With the header `anthropic-beta: thinking-binding-controls-2026-08-01` and `thinking.block_binding.prefix_mismatch_behavior: "error"`, Haiku 5.5 refuses the request and names what changed. The spike's loop passed this check, including a switch to GPT and back. On Sonnet 5.6 the setting had no effect through Copilot.

Claude's thinking has no readable text unless the request sets `display: "summarized"`.

## Prompt caching

It works on our own requests from the second call on:

| Model | Input tokens, second call | Read from the cache |
|---|---|---|
| Claude Haiku 5.5 | 10,219 | 99% |
| GPT-6 Luna | 6,398 | 99% |
| Gemini 4 Neon | 8,501 | 75% |

- **GPT-6.2 and later never cache `instructions`** ([OpenAI's documentation](https://developers.openai.com/api/docs/guides/prompt-caching)). With the system prompt in that field, GPT-6.2 Sol cached nothing. As a `developer` message at the start of `input`, 99% came from the cache and a call cost 0.10 instead of 1.3 AI credits.
- **Changing the effort** loses part of Claude's cache, but not its thinking.
- **Every reply states its exact cost** in `copilot_usage`. It matched the prices in the model list.

## Credentials

- **Lifetime.** Asking again returns the same token, even after the runtime restarts. One token was used for 40 minutes so far without asking again. That test is still running.
- **Renewal** therefore helps only if the user has signed in again in the meantime. After a second 401, Kedge has to ask the user to sign in.
- **Reach.** The Copilot CLI uses the same token for other GitHub features, so it opens more than model calls. Its exact permissions weren't checked. Kedge should hold it in memory only, keep it out of logs and never give it to extensions.
- **Source.** `COPILOT_GITHUB_TOKEN`, `GH_TOKEN` and `GITHUB_TOKEN` win over the stored sign-in. Without one, the runtime falls back to the GitHub CLI's sign-in. The spike removes these variables.
- **Machines without a keyring.** The runtime asks whether it may save the token as plain text.
- **Many machines.** GitHub keeps ten tokens per user, app and set of permissions. An eleventh sign-in revokes an older one ([documentation](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/token-expiration-and-revocation)).

## The runtime

| Time from start, median (fastest to slowest) | `copilot-runtime` 1.0.130-9 | `copilot` program 1.0.124-3 |
|---|---|---|
| Connected | 0.1 s (0.05 to 0.4) | 2.6 s (0.9 to 18) |
| First endpoint | 1.6 s (1.0 to 2.9) | 3.6 s (1.8 to 31) |
| Each further endpoint | 0.02 s | 0.02 s |

These are 12 starts each on Windows, on an 8-core PC that other builds kept at 100% load. On a quiet PC they should be lower.

- **It can be stopped as soon as it has answered.** A whole task ran without it.
- **One process, 68 MB of memory,** of which 27 MB is private.
- **Two files are enough:** `copilot-runtime` and `runtime.node`, 159 MB. The full package is 400 MB.
- **Older versions work too.** The same SDK version got endpoints from 1.0.115-7, 1.0.119-3, 1.0.124-3 and 1.0.130-9.
- **Starting needs a time limit.** The `copilot` program 1.0.115-7 didn't answer within three minutes. It also unpacks 468 MB into the user's profile. `copilot-runtime` does neither.

**Finding an installed one.** The CLI, the desktop app and SDK programs unpack it for the user, on Windows into `%LOCALAPPDATA%\copilot\pkg\win32-x64\<version>\prebuilds\win32-x64` and `%LOCALAPPDATA%\copilot-sdk\cli\<version>`. These are private folders of other programs and can disappear with an update.

**Downloading the official one.** GitHub publishes `github-copilot-<version>-<platform>.tgz` with checksums in the [Copilot CLI releases](https://github.com/github/copilot-cli/releases), about 160 to 190 MB. The scripts `get-runtime.ps1` and `get-runtime.sh` do this in a few seconds and check a pinned hash.

**Suggestion:** pin one version per Kedge release, download it on first use, check the hash and keep only the two files and the licence.

The runtime's licence would allow shipping unmodified copies inside another application. Not doing so is Kedge's choice.

## What else Phase 1 has to handle

- **Refusals.** Newer Claude models can end a reply with `stop_reason: "refusal"`. It's a normal, billed reply without an error.
- **Missing usage.** GPT replies that hit the output limit sometimes came without token counts.
- **End of stream.** Copilot ends Claude's streams with an extra `[DONE]` line.
- **400 instead of 401.** The server answers 400 to a credential in the wrong format.
- **Leftover sessions.** `getEndpoint` needs a session, and even an unused one leaves a folder in the user's Copilot history. Kedge has to delete it through the SDK. The importer should skip sessions with `client_name: kedge`.
- **Telemetry.** The runtime sends its own unless `COPILOT_TELEMETRY_DISABLED=true` is set.
- **SDK features.** `default-features = false` is enough. It adds no runtime, no download during the build and no OpenSSL. Kedge then starts the process itself. The SDK can't pass Kedge's name that way, so the spike makes the `connect` call by hand.
- **TLS.** `rustls` marks `ring` as deprecated. `aws-lc-rs` passes our licence check too.

## What it means for the design

1. **Decision on model access.** Replace "short-lived credentials" with "the user's GitHub token" and note that the call needs an undocumented switch.
2. **Renewal.** Ask the runtime once after a refusal, then ask the user to sign in. Keep the code that renews before an expiry, in case one is reported later.
3. **Rule 4 stays, for a better reason.** Edited history isn't rejected, it silently costs the newest Claude models their thinking. Check it in tests with Haiku 5.5 in strict mode.
4. **Start only `copilot-runtime`,** never the `copilot` program.
5. **Stop the runtime after use.** Start it when Kedge starts or when a model is used for the first time.
6. **A plan B is missing.** v1 has no other provider if GitHub closes the switch. That's a decision for the owner.

## Licences

`cargo deny check` passes with the root `deny.toml`. Nothing in the spike is under a licence that isn't permissive.

## Not tested

- Billing on plans that count requests instead of tokens. The SDK's headers include `X-Initiator: user` on every call, also inside a tool loop, so each step might count as a request there.
- A token that was really revoked. The refusals used a made-up one.
- A new sign-in on Windows. It would have touched the owner's stored one.
- Accounts on GitHub Enterprise Cloud with data residency, and Microsoft Entra sign-in.
- macOS, images, very long conversations and WebSocket.

## How to reproduce

You need a Copilot subscription and a sign-in through the Copilot CLI, or use `login` below.

```sh
cd spikes/model-access
bash get-runtime.sh        # Windows: .\get-runtime.ps1
export KEDGE_RUNTIME=...   # the script prints this line
cargo run -- task claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- switch claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- renew claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- kill claude-haiku-5.5 gpt-6-luna
```

These four cost about 25 AI credits, nearly all of it for Gemini. `cargo run` without arguments lists the other commands. `login` signs in with a code on a machine without a desktop.
