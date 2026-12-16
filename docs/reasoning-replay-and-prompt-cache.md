# Reasoning replay and the prompt cache

How Wisp shapes OpenAI-compatible chat requests so that thinking models keep
working across turns and the provider's prompt cache keeps hitting, and the
measurements behind those rules. Code: `OpenAiProvider::sanitize` and
`replays_reasoning` in `crates/wisp-llm/src/openai.rs`; `inject_standing`,
`inject_user` and `pin_turn_context` in `crates/wisp-core/src/context.rs`.

## Rules

1. **Reasoning is replayed on every assistant message or on none.** Replaying
   only the turn in flight rewrites those messages when the next user turn
   starts, so the first request of every turn misses the cache from there on.
2. **DeepSeek in thinking mode replays `reasoning_content`.** The official API
   rejects a request with tools whose earlier assistant turns lack it (`400 The
   reasoning_content in the thinking mode must be passed back to the API`,
   [#1773](https://github.com/xuzhougeng/wisp-science/issues/1773)). The key is
   sent on every assistant message, as `""` when the turn has no stored
   reasoning; DeepSeek itself returns `""` for a tool call made without
   thinking. A DeepSeek endpoint is the public host or a `deepseek-*` model ID,
   including the last segment of a gateway ID such as `deepseek/deepseek-flash`.
3. **Thinking switched off replays nothing.** That is `reasoning_effort: none`
   on a profile, or the Reader's `thinking: disabled`.
4. **Every other endpoint replays nothing.** Kimi K3 and K3.1 Pro accept both
   shapes and measured the same either way; other hosts may reject the field.
5. **A request must start with the previous request.** Anything inserted before
   already-sent messages, removed from them, or reordered ends the cached
   prefix at that point. Tool schemas and the system prompt come first and
   must not change within a conversation.
6. **Context the host sends ahead of a user message stays there.** It is not
   saved in the transcript, but later requests in the same conversation keep
   it in the same place (see below).

## Host context sent with a turn

Before each desktop turn the host gives the model context that is not part of
the saved conversation. There are two kinds:

| Kind | Call | Examples | Later turns |
|---|---|---|---|
| Standing state | `inject_standing(key, content)` | global memory, research archive index, compute hosts, exploration scope, project write freeze, assistant policies, MCP App state | Sent once. The same content under the same key is not sent again; changed content is sent with the turn that sees the change. `retract_standing(key, note)` tells the model it ended (memory switched off, freeze lifted, no MCP App open). |
| Attached to the turn | `inject_user(content)` before `prefix_runtime_injections_to_user()` | `@` references, hook output, mandate brief, lab context, the assistant's local-time note | Stays in front of the message it came with. |

Both kinds keep the place they were first sent in. Context queued after the
turn started (image observations, review corrections, plan reminders) goes at
the end of the request and is dropped when the turn ends, as before.

Pinned context lives in the running agent, not in the database:

- A compaction drops all of it; standing state the current turn still queues is
  sent again.
- A rewind or any other rewrite of the history drops what was pinned to the
  messages that changed.
- An application restart, or anything else that rebuilds the conversation's
  agent, drops all of it. The next turn sends standing state again and the
  cache misses once.
- A turn that answers lab mail is sent without any context pinned by the
  user's own earlier turns (`withhold_earlier_context`), so the user's memory
  and attachments stay out of a reply nobody reviews.
- A turn cancelled before its first request leaves nothing behind.

Context usage and the compaction trigger count pinned context. Attached
context now stays in the model's view after its turn (an `@` file is still
there for the follow-up question) and occupies context until the next
compaction.

The headless server (`wisp-server`) rebuilds its agent from the database for
every turn, so nothing is pinned there and its per-turn context still moves:
the cache loss measured below applies to it unchanged.

## Measurements (2026-12-07)

All numbers come from `scripts/llm_bench` run through a local Magpie gateway
against the providers' own APIs (`api.deepseek.com`, `api.kimi.com`), with
`reasoning_effort: high`, five tools and a 5.5K-token system prompt. One
conversation is three user questions over a small synthetic dataset, each
answered through tool calls and checked against a computed answer. Sample
sizes are small (6 to 8 conversations per cell, one task), so read differences
within one standard deviation as none.

Replay policies: **none** strips all reasoning (Wisp before this change),
**turn** keeps it for the assistant messages after the last user message,
**all** keeps it everywhere. Mean ± SD per conversation:

| Model | Replay | n | Correct | Reasoning tokens | Latency (s) | Cache hit | Cost (USD ×1000) |
|---|---|---|---|---|---|---|---|
| deepseek-flash | none | 8 | 24/24 | 5422 ± 1225 | 23 ± 4 | 89.0% | 5.54 ± 0.83 |
| deepseek-flash | turn | 8 | 24/24 | 3088 ± 373 | 17 ± 2 | 88.8% | 4.26 ± 0.32 |
| deepseek-flash | all | 8 | 23/24 | 2144 ± 301 | 14 ± 1 | 90.0% | 3.54 ± 0.20 |
| deepseek-v4-pro | none | 8 | 24/24 | 8125 ± 2111 | 68 ± 15 | 87.9% | 24.93 ± 4.59 |
| deepseek-v4-pro | turn | 8 | 24/24 | 5150 ± 757 | 48 ± 5 | 87.2% | 20.01 ± 1.66 |
| deepseek-v4-pro | all | 8 | 24/24 | 3978 ± 858 | 40 ± 5 | 90.7% | 16.50 ± 1.53 |
| kimi k3 | none | 6 | 17/18 | 2267 ± 379 | 81 ± 15 | 89.5% | 96.43 ± 9.73 |
| kimi k3 | turn | 6 | 15/18 | 2005 ± 253 | 89 ± 15 | 83.2% | 107.37 ± 2.07 |
| kimi k3 | all | 6 | 18/18 | 2096 ± 643 | 75 ± 16 | 87.6% | 100.72 ± 12.83 |
| kimi k3.1-pro | none | 6 | 18/18 | 1339 ± 138 | 82 ± 27 | 90.3% | 54.10 ± 4.37 |
| kimi k3.1-pro | turn | 6 | 15/18 | 1434 ± 223 | 68 ± 5 | 84.5% | 60.27 ± 3.09 |
| kimi k3.1-pro | all | 6 | 17/18 | 1225 ± 176 | 64 ± 8 | 88.2% | 53.30 ± 2.23 |

Cache hit includes the first request of each conversation, which is always
cold. Cost uses the gateway's list prices for uncached input, cached input and
output.

- **DeepSeek:** replaying all reasoning cut reasoning tokens by 60% (Flash) and
  51% (V4 Pro), latency by about 40% and cost by about 35%, with the same
  accuracy and cache hit rate. No request failed, because the gateway repairs
  tool turns that lack reasoning before they reach DeepSeek; "none" is
  therefore what Wisp behind Magpie did before this change, not what a direct
  connection does (that one fails with the 400).
- **Kimi:** none and all are indistinguishable in tokens, cost and accuracy.
  No request was rejected for missing reasoning.
- **turn** is the worst policy on Kimi (cache hit 83% against 88 to 90%, cost
  +11%, 30/36 correct against 35/36 for each of the others) and in between on
  DeepSeek.
- **Thinking off** (`reasoning_effort: none`, 3 conversations each): Flash 4/9
  correct, V4 Pro 7/9, K3 9/9. It is a workaround, not a default.

Replaying one recorded conversation under each request shape isolates the
cache effect (same content, fresh cache lineage per shape; hit rate of the
first request of turns 2 and 3):

| Model | none | turn | all | none + moved injection | none + fixed injection |
|---|---|---|---|---|---|
| deepseek-flash | 97%, 97% | 97%, 94% | 98%, 98% | 66%, 86% | 97%, 97% |
| deepseek-v4-pro | 98%, 98% | 74%, 94% | 98%, 99% | 0%, 65% | 99%, 99% |
| kimi k3 | 99%, 99% | 71%, 94% | 99%, 99% | 64%, 86% | 99%, 99% |
| kimi k3.1-pro | 99%, 99% | 72%, 94% | 99%, 99% | 64%, 84% | 99%, 99% |

"Moved injection" inserts a 630-token context block before the last user
message of each request and drops it on the next turn, which is how the
desktop sent per-turn context before rule 6. The whole previous turn was then
billed as uncached input once per user turn: uncached tokens rose 37 to 120%
over "fixed injection", the same block left where it was first sent. These two
columns were measured with the benchmark's own request shaping, not through
the desktop application.

Idle gaps: Kimi K3 and K3.1 Pro still served the whole cached prefix after
15 minutes idle, with and without `prompt_cache_options: {"mode": "implicit",
"ttl": "1h"}`, so Wisp does not send that option. DeepSeek Flash still served
it after 25 minutes.

## Probing the cache in the product

The measurements above were taken with the benchmark's own request shaping.
The cache probe measures the requests Wisp itself sends, in the desktop app,
the CLI and `wisp-server`. Code: `crates/wisp-llm/src/cache_probe.rs`.

Set `WISP_CACHE_PROBE` to a file path before starting the process. Every model
request built through `wisp_llm::build` (the conversation, subagents, review,
follow-up and memory calls) then appends one JSON line to that file. The probe
is off without the variable. A record holds sizes, positions and token counts,
and no prompt text.

```sh
WISP_CACHE_PROBE=target/cache-probe.jsonl cargo run -p wisp-cli -- run "Inspect this project"
WISP_CACHE_PROBE=target/cache-probe.jsonl cargo tauri dev
cargo run -p wisp-cli -- cache-report target/cache-probe.jsonl          # Markdown
cargo run -p wisp-cli -- cache-report --json target/cache-probe.jsonl   # wisp.cache-probe-summary.v1
```

The probe cuts each request body into ordered segments in the order the
provider reads the prompt: one per tool schema, the system prompt, then one
per message (per content block for Anthropic, per input item for Responses).
It compares them with the requests the same process already sent to the same
endpoint and model:

| Field | Meaning |
|---|---|
| `relation` | Against the earlier request of the same conversation that shares the longest prefix: `first`, `extends` (starts with all of it, rule 5 holds), `diverges` (shares part of it), `unrelated` (shares nothing; a side call with its own prompt). |
| `divergence` | For `diverges`: position and kind (`tool`, `system`, `user`, `assistant`, `tool_result`) of the first segment that no longer matched, the parent bytes after it (`dropped_bytes`), and the bytes after it that the parent also carried (`resent_bytes`). |
| `reusable_prefix_bytes` | Longest prefix shared with any earlier request, from any conversation. This is what the provider could serve from cache. |
| `expected_cached_tokens`, `resent_tokens` | The provider's input token count scaled by the byte share of the reusable prefix and of `resent_bytes`. Estimates: bytes are not tokens, and images weigh more in bytes. |
| `verdict` | `cold` (nothing reusable), `too_small` (reusable prefix under 1,024 tokens), `hit` (at least 80% of it came from cache), `partial`, `miss` (under 20%), `unreported` (no input token count), `failed`. |
| `idle_ms` | Time since the request that supplied the reusable prefix finished. |

`cache-report` adds these up per provider, endpoint and model:

- **Hit** is cached input over all input, the number the provider bills by.
- **Reusable** is the ceiling the request shapes allow. A low value with many
  `diverges` requests is a request shaping problem; the divergence table says
  which kind of segment moved and how many tokens were billed again.
- **Captured** is cached over reusable. A low value with `extends` requests is
  a provider effect: an expired entry (see "misses after 5 minutes idle"), a
  minimum cacheable size, or a cache that needs an option Wisp does not send.
  The Anthropic Messages API is such a case: it caches only what a request
  marks with `cache_control`, and Wisp sends none, so a direct Anthropic
  endpoint reports nothing cached.
  It can exceed 100% when the provider still holds a prefix from an earlier
  run, which the probe has not seen.
- **Resent** is input that an earlier request of the conversation already
  carried and that sits behind the changed segment.

A divergence is expected after a compaction, a rewind, and for a side call
that shares the conversation's tools and system prompt. Context queued after a
turn started is dropped when the turn ends and shows as a small divergence at
the next turn. The probe remembers eight requests per conversation and 64 per
endpoint and model, and nothing across restarts: the first request after a
restart is `first` even when the provider still has the conversation cached.

## Running the benchmark

The scripts use only the Python standard library and call a live endpoint:
the Magpie connection in `~/.config/wisp-science/magpie.json`, or
`LLM_BENCH_BASE_URL` and `LLM_BENCH_API_KEY`. They spend real tokens (about
80K input tokens per conversation, mostly cached).

```sh
cd scripts/llm_bench
python3 task.py deepseek/deepseek-flash all 1 out     # one conversation; mode none|turn|all
python3 task.py deepseek/deepseek-flash none 1 off none   # thinking off
python3 report.py out                                   # Markdown table
python3 replay.py out/deepseek_deepseek-flash__all__1.json replay.json \
  none+off,turn+off,all+off,none+transient,none+sticky
python3 ttl.py kimi/k3 330 1h                           # idle-gap probe
```

`report.py` prices only the models in its `PRICE` table. Each conversation
starts its system prompt with a random ID, so runs never share a cache entry.
