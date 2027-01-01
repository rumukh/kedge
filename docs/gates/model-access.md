# Model access: result

Tested on 25 and 26 December 2026 with Copilot SDK 2.0.17-preview.9 and Copilot runtime 1.0.130-9, on Windows 11 and on Ubuntu 26.04 in WSL 2 without a desktop, a browser or a keyring. The code is in [`spikes/model-access`](../../spikes/model-access).

**Verdict: passes on Windows and Linux.**

Two facts differ from what the design assumes. The owner should accept them before anything is built on this:

1. **The call is off by default.** Without a switch, the runtime refuses `session.provider.getEndpoint` with this message: `To enable this API, set COPILOT_ALLOW_GET_PROVIDER_ENDPOINT=true`. The SDK's documentation doesn't mention the switch. In the SDK's repository it only appears in a test setup (`rust/tests/support/e2e_support.rs`). Microsoft's [TypeAgent](https://github.com/microsoft/TypeAgent) (MIT) relies on the same switch in the same way (`ts/packages/aiclient/src/copilotSettings.ts`). The call itself is marked experimental. If GitHub closes it, Sepulkit loses all model access at once.
2. **The credential isn't short-lived.** Sepulkit gets the user's own GitHub OAuth token, the one the Copilot CLI signed in with. No model reported an expiry. Such a token works until someone revokes it or nobody uses it for a year.

The runtime also has a bug that matters for Sepulkit's headless Linux host: **without a keyring it can't sign out,** and the token stays on disk as plain text. See [Signing out](#signing-out).

## Criteria

| # | Criterion | Windows | Linux |
|---|---|---|---|
| 1 | Sign-in | Pass, with the Copilot CLI's existing sign-in | Pass, with a code entered in a browser on another system |
| 2 | Tool tasks with Claude, GPT and Gemini | Pass | Pass |
| 3 | Switching models in a conversation | Pass | Pass |
| 4 | Renewing credentials | Pass after a refusal. Before expiry only with a made-up expiry, since there's no real one | Same |
| 5 | Killing the runtime during a task | Pass | Pass |

How they were tested:

- **Tool tasks.** Every file has a random name and names the next one, so the model needs at least five tool calls in a row and can't guess or run them in parallel. The program checks the answer on disk. Passed with Claude Opus 5.6, Haiku 5.5 and Haiku 4.5, GPT-6.2 Sol, GPT-6 Luna, Gemini 4 Neon, Grok 4.7 and MAI Code 2 Flash. On Linux with Opus 5.6, Haiku 5.5, GPT-6 Luna and Gemini 4 Neon. The Claude models did it with thinking blocks in the conversation.
- **Switching.** Claude, GPT, Gemini and Claude again between prompts, then another model after every single reply inside a tool loop. Afterwards each model listed the results of all five tasks correctly.
- **Refused credential.** All three APIs answer 401 to a made-up token in the right format. The spike asks the runtime once more and the task goes on.
- **Killed runtime.** Killed while a reply was streaming and between two tool calls. The task finished with the credential it already had. A new runtime started when a new endpoint was needed. The saved conversation was complete every time.

## What the endpoint reports

| Models | `type` | `wireApi` | Path to call |
|---|---|---|---|
| Claude | `anthropic` | none | `/v1/messages` |
| GPT, Grok, MAI | `openai` | `responses` | `/responses` |
| Gemini | `openai` | `completions` | `/chat/completions` |

- **Transport** isn't reported for any model. HTTP with server-sent events works for all of them. For GPT see [WebSocket](#websocket-for-gpt).
- **The base URL** depends on the user's Copilot plan. Don't hard-code it.
- **`auto`** is in the model list but can't be called directly (400). Sepulkit has to hide it.
- **The model list** has all that's needed for each model: effort levels, kind of thinking, context size and prices.

## Identity

The SDK returns these headers and says that callers must send them:

| Header | Value |
|---|---|
| `Copilot-Integration-Id` | `copilot-sdk` |
| `Copilot-Harness-Id` | `copilot-sdk` |
| `Editor-Version` | `sepulkit/0.0.0`, the name Sepulkit gives when it connects |
| `User-Agent` | `copilot/1.0.130-9 (win32 unknown) term/unknown` |

This is honest: SDK plus Sepulkit. It depends on which program is started, though. The `copilot` command-line program returns `copilot-developer-cli` instead, which would pass Sepulkit off as the official CLI. **Sepulkit should only ever start `copilot-runtime`.**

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

## Ending a reply early

Tested in December 2026, for prompts that [steer](../design.md#agent-loop). The stream was closed after a finished piece. The next request had everything that was finished by then, and a new prompt.

| | If that was only a thought |
|---|---|
| Claude Opus 5.6 and Haiku 5.5 | Kept, also in strict mode |
| GPT-6 Luna, GPT-5.6 Luna and Grok 4.7 | Kept |
| MAI Code 2 and MAI Code 2 Flash | Accepted, but the server removes all thinking before a new prompt |
| Gemini 4 Neon | Not possible. The thinking is only sealed with the first call, or at the end |

- **Finished calls** are kept by all of them, with a result that says why they didn't run.
- **Claude refuses to talk about a thought** that no answer has followed yet. "What have you worked out so far?" was refused in 6 of 6 tries with Haiku 5.5 and in the only one with Opus 5.6, with the category `reasoning_extraction`. After a whole reply with a text, it was 0 of 3. A note before the prompt that asks for results instead of thoughts was enough after a short thought: both models answered this and similar questions in 11 of 11 tries, and only "Answer only from what you've worked out so far" was still refused. A refusal costs only the input.
- **After a long thought, that note has to be on both sides of the prompt.** With the same request of Sepulkit to Haiku 5.5, 8 of 17 were refused with the note only before the prompt, 5 of 8 with it only behind, and 0 of 16 with both.
- **Words can take the place of a thought.** With its readable summary in a note, and without the thought itself, nothing was refused in 41 tries. But the words matter: a note that called this "what you had thought" was refused in 4 of 9. And Sonnet 5.5 refused when it got both the thought and the words for it. So any change of these notes needs a try with real models.
- **The end of a reply** came at most 0.24 seconds after its last piece, and the next piece at most 0.03 seconds after the one before.
- **OpenAI's `response.steer`** doesn't work. Copilot refuses it.

## Recordings

Tried in January 2027 with one small request for each line. Whatever a server refuses costs nothing.

- **Of Copilot's models, only GPT-6.3 Astra can hear.** To the same request, GPT-5.6 to 6.2 and MAI say `Audio input is not supported by this model.` or `Audio input is not available.` Claude and Gemini don't know such a part, and Grok's provider refuses it. The model list says nothing about it.
- **The part is `{"type": "input_audio", "audio_url": "data:audio/ogg;base64,…"}`** of `/responses`. It also works in a `function_call_output`, so what a tool returns needs no message of its own.
- **These formats work:** WAV, also with 24 bits, as floating point or with 16 channels, Ogg with Vorbis or Opus, MP3, M4A and WebM. FLAC, AIFF and bare AAC don't. With the wrong type, or only half of a file, it's `We couldn't read the audio input.`
- **50 ms are enough, 10 ms aren't.** For one recording, OpenAI's documentation allows 20 minutes, and for all in one request about 23. Nobody has tried that here.
- **A second has 20 tokens,** so a minute costs about a credit with this model.
- **The whole request may have 32 MiB,** as with every other content. 33.5 MB still work with Claude, GPT, Grok and MAI, and 33.6 MB don't. For Gemini, that's 5.2 and 5.3 MB. All of them say 413.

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
- **Haiku 5.5 gets five times as expensive** when the input exceeds 100,000 tokens. Other models have such steps, too, and Sepulkit [stays below them](../design.md#context) unless the user wants something else.

## WebSocket for GPT

It works with the endpoint and headers the SDK returns: tool tasks, refused credentials, and switching to Claude and back. Tested with GPT-6 Luna, GPT-5.6 Luna and GPT-6.2 Sol.

| Time to the first word | HTTP | WebSocket, whole history | WebSocket, only what's new |
|---|---|---|---|
| 7,000 tokens | 457 ms | 419 ms | 382 ms |
| 105,000 tokens | 554 ms | 463 ms | 411 ms |

Medians of 25 requests each with GPT-6 Luna without thinking, over 99% of the input cached, connections already open. It was a release build, and the three ways took turns because the PC was busy.

**It saves about 0.1 s per request,** a little more in long conversations. The prompt cache matters far more and works the same either way.

It also makes things more complicated:

- **The SDK doesn't say which models offer it.** `transport` is never set, even if the session allows WebSocket, and the SDK's model list leaves it out. Only the server's own list has it (`/models` at the same base URL, field `supported_endpoints`). There it's `ws:/responses` for all GPT and MAI models, but not for Grok. The SDK's documentation doesn't describe that call.
- **Just trying isn't safe.** Grok accepts the connection and then answers `internal server error`.
- **One connection per model.** Copilot answers `the model cannot be changed after a WebSocket connection is established`.
- **Idle connections end after 5 minutes,** 299 s in both tests. OpenAI's documentation also limits each one to 60 minutes. After a reconnect, the whole history has to be sent once. The prompt cache still applies.
- **Errors can contain the user's quota.** Sepulkit shouldn't log them as they are.

**Suggestion:** build Phase 1 on HTTP, which every model supports. Add WebSocket for GPT later, with HTTP as the fallback.

## Credentials

- **Lifetime.** Asking again returns the same token, even after the runtime restarts. One token kept working for 80 minutes without asking again, until the test ended.
- **Renewal** therefore helps only if the user has signed in again in the meantime. After a second 401, Sepulkit has to ask the user to sign in.
- **Reach.** The Copilot CLI uses the same token for other GitHub features, so it opens more than model calls. Its exact permissions weren't checked. Sepulkit should hold it in memory only, keep it out of logs and never give it to extensions.
- **Source.** `COPILOT_GITHUB_TOKEN`, `GH_TOKEN` and `GITHUB_TOKEN` win over the stored sign-in. Without one, the runtime falls back to the GitHub CLI's sign-in. The spike removes these variables.
- **Many machines.** GitHub keeps ten tokens per user, app and set of permissions. An eleventh sign-in revokes an older one ([documentation](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/token-expiration-and-revocation)).

### Signing in without a desktop

The runtime issues a code (`account.authenticate`), and the user enters it at `github.com/login/device` on any device. The Linux runtime noticed the approval by itself within a minute. An unused code expires after 15 minutes with `Device code expired before authorization completed`, and Sepulkit has to ask for a new one.

Without a keyring, the runtime asks whether it may save the token as plain text. If allowed, it goes into `~/.copilot/config.json`, which only that user can read. Later starts of the runtime were signed in without asking.

### Signing out

**Without a keyring it fails.** All three sign-out calls of the SDK end with `Failed to remove token: Keychain error`, and the token stays in `config.json`. The setting `storeTokenPlaintext` doesn't change that. To see it without a real sign-in, put a made-up token into `config.json` in an empty folder, set `COPILOT_HOME` to that folder and call `account.logout`. For this test the file was deleted by hand. The runtime was signed out after that, and a search found no other copy of the token.

**It doesn't revoke the token.** GitHub still accepted it afterwards. Users can [revoke the app](https://docs.github.com/en/apps/oauth-apps/using-oauth-apps/reviewing-your-authorized-oauth-apps) in their GitHub settings, but that ends its sign-ins on all their machines. GitHub also has a [call that revokes a single token](https://docs.github.com/en/rest/credentials/revoke), which wasn't tested.

**Account details stay too.** The runtime keeps the login, organisations, plan and quota in `~/.cache/copilot`.

**A separate folder would help.** `COPILOT_HOME` and `COPILOT_CACHE_HOME` are documented and together move everything into one folder. Without a keyring, deleting it removes the sign-in and the account details. Helper sessions also stay out of the user's Copilot history. The price is one more sign-in, because the Copilot CLI's isn't found there. The runtime still falls back to the GitHub CLI's.

## The runtime

| `copilot-runtime` 1.0.130-9, median (fastest to slowest) | Windows | Linux |
|---|---|---|
| Connected | 0.04 s (0.04 to 1.2) | 0.02 s (0.02 to 0.03) |
| First endpoint | 0.9 s (0.9 to 3.3) | 0.7 s (0.7 to 0.8) |
| Each further endpoint | 0.01 s | 0.01 s |
| Memory while idle | 68 MB, 27 MB of it private | 112 MB, 22 MB of it private |
| Size of the files it needs | 159 MB | 180 MB |

These are 12 starts each, on an 8-core PC at about half load. The slowest start was the first one after a break of several hours, so expect that after a restart of the PC.

- **The `copilot` program is slower.** With the PC at full load it needed 3.6 s to the first endpoint, up to 31 s. `copilot-runtime` needed 1.6 s, up to 2.9 s.
- **It can be stopped as soon as it has answered.** A whole task ran without it.
- **Two files are enough:** `copilot-runtime` and `runtime.node`. The full package is 400 MB.
- **On Linux it asks for glibc 2.28 or later.**
- **Older versions work too.** The same SDK version got endpoints from 1.0.115-7, 1.0.119-3, 1.0.124-3 and 1.0.130-9.
- **Starting needs a time limit.** The `copilot` program 1.0.115-7 didn't answer within three minutes. It also unpacks 468 MB into the user's profile. `copilot-runtime` does neither.

**Finding an installed one.** The CLI, the desktop app and SDK programs unpack it for the user, on Windows into `%LOCALAPPDATA%\copilot\pkg\win32-x64\<version>\prebuilds\win32-x64` and `%LOCALAPPDATA%\copilot-sdk\cli\<version>`. These are private folders of other programs and can disappear with an update.

**Downloading the official one.** GitHub publishes `github-copilot-<version>-<platform>.tgz` with checksums in the [Copilot CLI releases](https://github.com/github/copilot-cli/releases), about 160 to 190 MB. The scripts `get-runtime.ps1` and `get-runtime.sh` do this in a few seconds and check a pinned hash.

**Suggestion:** pin one version per Sepulkit release, download it on first use, check the hash and keep only the two files and the licence.

The runtime's licence would allow shipping unmodified copies inside another application. Not doing so is Sepulkit's choice.

## What else Phase 1 has to handle

- **Refusals.** Newer Claude models can end a reply with `stop_reason: "refusal"`. It's a normal, billed reply without an error.
- **Missing usage.** GPT replies that hit the output limit sometimes came without token counts.
- **End of stream.** Copilot ends Claude's streams with an extra `[DONE]` line.
- **400 instead of 401.** The server answers 400 to a credential in the wrong format.
- **Leftover sessions.** `getEndpoint` needs a session, and even an unused one leaves a folder in the user's Copilot history. Sepulkit has to delete it through the SDK. The importer should skip sessions with `client_name: sepulkit`.
- **Telemetry.** The runtime sends its own unless `COPILOT_TELEMETRY_DISABLED=true` is set.
- **SDK features.** `default-features = false` is enough. It adds no runtime, no download during the build and no OpenSSL. Sepulkit then starts the process itself. The SDK can't pass Sepulkit's name that way, so the spike makes the `connect` call by hand.
- **TLS.** `rustls` marks `ring` as deprecated. `aws-lc-rs` passes our licence check too.

## What it means for the design

1. **Decision on model access.** Replace "short-lived credentials" with "the user's GitHub token" and note that the call needs an undocumented switch.
2. **Renewal.** Ask the runtime once after a refusal, then ask the user to sign in. Keep the code that renews before an expiry, in case one is reported later.
3. **Rule 4 stays, for a better reason.** Edited history isn't rejected, it silently costs the newest Claude models their thinking. Check it in tests with Haiku 5.5 in strict mode.
4. **Start only `copilot-runtime`,** never the `copilot` program.
5. **Stop the runtime after use.** Start it when Sepulkit starts or when a model is used for the first time.
6. **Signing out on the Linux host needs Sepulkit's own code.** Suggestion: give the runtime a separate folder there and delete it when the user signs out. Tell the user that GitHub accepts the token until it's revoked.
7. **Transport.** The endpoint doesn't report one, so Sepulkit has to choose. HTTP works for everything, WebSocket is a later improvement for GPT.
8. **A plan B is missing.** v1 has no other provider if GitHub closes the switch. That's a decision for the owner.

## Licences

`cargo deny check` passes with the root `deny.toml`. Nothing in the spike is under a licence that isn't permissive.

## Not tested

- Billing on plans that count requests instead of tokens. The SDK's headers include `X-Initiator: user` on every call, also inside a tool loop, so each step might count as a request there.
- A token that was really revoked. The refusals used a made-up one.
- A new sign-in on Windows. It would have touched the owner's stored one.
- Completing a sign-in with a separate folder, and refusing to save the token as plain text.
- Linux with a desktop and a keyring.
- Accounts on GitHub Enterprise Cloud with data residency, and Microsoft Entra sign-in.
- macOS, and conversations beyond 105,000 tokens.

## How to reproduce

You need a Copilot subscription and a sign-in through the Copilot CLI, or use `login` below.

```sh
cd spikes/model-access
bash get-runtime.sh        # Windows: .\get-runtime.ps1
export SEPULKIT_RUNTIME=...   # the script prints this line
cargo run -- task claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- switch claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- renew claude-haiku-5.5 gpt-6-luna gemini-4-neon
cargo run -- kill claude-haiku-5.5 gpt-6-luna
```

These four cost about 25 AI credits, nearly all of it for Gemini. `cargo run` without arguments lists the other commands.

`login` signs in with a code on a machine without a desktop. `ALLOW_PLAINTEXT=1` allows it to save the token as plain text. `logout` signs out and then looks for what's left of the token. It doesn't run on Windows, because it would also sign out the Copilot CLI.
