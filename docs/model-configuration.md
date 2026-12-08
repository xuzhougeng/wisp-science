# Model configuration

## On-demand senior experts / 按需求助高级模型

In **Settings → Models**, enable **Expert model (on-demand help)** on one or
more chat profiles. API provider rows and existing subscription models support
this setting. Existing profiles default to off. Adding an expert keeps the
everyday default selected; marking the current default chooses another everyday
model. Keep at least one ordinary chat profile. Experts are excluded from
automatic default fallback and the ordinary delegation model pool. Explicitly
choosing one as a conversation model or assigning it to another specialist still
uses that model for that purpose.

The built-in main Agent receives `consult_expert` when experts are configured.
It can escalate during a turn when repeated attempts fail, evidence conflicts,
or important reasoning remains uncertain, or when the user asks for expert help.
The decision is made by the main Agent; this is not a deterministic failure
counter or an end-of-turn hook. The tool requires the question, escalation reason,
and a self-contained handoff with the user's goal, constraints, attempts and
evidence. It also attaches a bounded transcript of the latest four user turns.
The first expert in the Models list is the default; the Agent may name another
configured expert profile. There is no fallback to an unmarked model.

The expert is an isolated, tool-free subagent. It returns diagnosis and suggested
checks to the parent, which evaluates the advice and continues under the user's
existing instructions. The expert cannot run commands, change files, authorize
actions, or start further subagents. Its context contains supplied text, not
unsupplied files or image attachments. Its result and provider-reported token
counts are saved in the tool transcript; **Agents** shows the escalation reason,
model and advice. These token counts are not yet included in the Usage dashboard.

Each main turn allows one paid consultation attempt, including provider failures.
There is no automatic retry or model rotation. Input is capped at 24,000 bytes
plus the expert instructions, output at 8,192 tokens, and both shrink to fit the
profile and exact catalog limits. Requests time out after five minutes; **Stop**
cancels the pending request. Cancellation cannot undo provider charges already
incurred. Conversation subagents and external ACP agents do not receive this tool.
Automatic review keeps its existing trigger and reviewer settings.

在 **设置 → 模型** 中勾选 **高级专家模型（按需求助）**，可设置多个高价模型。
主 Agent 在反复失败、证据冲突或关键推理拿不准时，可携带问题、求助原因、已尝试的方法
和近期对话证据调用专家；也可以直接告诉 Agent「请高级专家帮忙诊断」。专家只给出诊断
与建议，由主 Agent 判断后继续工作。每轮最多调用一次，失败不自动重试；可在 **Agents**
面板查看模型和结果。新增专家不会替换日常默认模型，仍需保留至少一个普通对话模型。
这与回合结束后的自动审查是两个独立功能。

Manual smoke check (with a configured provider): mark a second chat profile as
an expert, keep the ordinary model active, and ask the built-in Agent to consult
it about a concrete problem. Check the tool result and Agents detail, then try
Stop during a pending request. Reopen Settings to confirm the expert flag persists.

In General settings, **Suggest follow-up questions** is enabled by default.
After a completed reply, Wisp uses that conversation's current model to offer
three optional next questions. That secondary call reads only the four most
recent user turns, so completing a long, tool-heavy conversation does not load
and duplicate its full history. The suggestion panel can be hidden per reply,
or the setting can be turned off to skip the extra model call entirely. Wisp
does not request suggestions for failed, cancelled, paused, or tool-only turns;
the current turn must contain a visible final answer. Suggestions are produced
by the app after the turn ends, so turns started from the queue, IM channels,
or scheduled tasks get them as well.

The desktop transcript also treats ordinary tool output as a preview: tool
results are limited to 4,000 characters and streamed terminal output to 64 KiB
(with carriage-return progress updates folded in place). Complete answer, plan,
and question cards are not clipped. The durable model transcript is unchanged;
these limits apply to the WebView presentation and its replay data.

Long conversations use the same bounded tail whether they stay open or are
reopened. After a live transcript grows past 40 completed user turns, the
WebView unloads older reactive rows and keeps the latest 20; **Load earlier
messages** restores the durable history from SQLite. This presentation limit
does not change model context, exports, artifacts, or the saved transcript.

wisp-science calls remote LLM APIs through model profiles. Desktop users
configure these in **Settings -> Models**. **Add API access** is bring-your-own-key:
enter the shared **Base URL** and API key first, then add every chat and image
model that key can call. Each model row independently selects its **Protocol**,
model ID, optional endpoint suffix, display name, and capabilities. Models
created in one **Add API access** form share that form's Base URL and key, even
when their protocols or endpoint suffixes differ. Leave the key blank to reuse
a key already stored for that Base URL. Paste a different key to keep the new
models on a separate credential — the same host can have several keys, each
with its own model batch. Use distinct **display names** when two batches use
the same model IDs. Changing a stored key on one profile updates other profiles
that currently share that same key and Base URL; it does not overwrite a
different key on the same host.

Adding API access never replaces a working default: the first new chat model
becomes the default only while there is none yet, for example on a fresh
install, whose single placeholder row reads **Not configured** (no model,
Base URL or key) until it is filled in. A blank display name shows the model
ID in the list, the composer picker and reply badges; the old placeholder name
"Default" is treated the same way. Each list row also shows the API address it
belongs to, so two rows with the same model ID on different gateways stay
distinguishable.

The add and edit forms keep **Base URL**, **API key**, **Protocol**, **Model
ID** and **Display name** in view; endpoint suffix, token limits, reasoning
effort, Fast mode, expert/image/video roles, the network route and request
headers sit in a collapsed **Advanced** section. **Save** and **Test
connection** check every required field at once: each missing or invalid field
is outlined (and marked `aria-invalid`), the first one is focused (opening
**Advanced** when needed), and one status line names them all. A successful
test reads like `Connection OK · OpenAI Chat Completions · deepseek-v4-flash`.

A local gateway on `localhost`, `127.0.0.1` or `[::1]` (for example Magpie's
`http://127.0.0.1:3425/v1`) can be saved without an API key; the request then
carries no `Authorization` / `x-api-key` header. Any placeholder key also works.
Remote hosts still require a key, which is stored in the OS keyring, never in
SQLite.

**Fetch models** beside Model ID calls the endpoint's own `GET {Base URL}/models`
(through the endpoint's network route and stored key) and offers the returned
IDs as Model ID suggestions. When the catalog below has no exact entry for the
chosen ID and the endpoint's list reports facts for that exact ID —
`context_length` / `max_input_tokens`, `max_output_tokens`, `reasoning_levels`
— they prefill **Context window**, **Max output tokens** and the reasoning
effort choices (also in the composer's effort pill). A limit you typed in the
form is never overwritten, and an exact catalog entry still wins. A successful
**Test connection** on an uncatalogued model fetches the list quietly.

A models.dev catalog baked in at build time maps exact model IDs to the
vendor's documented ceilings: for a catalog-known model the form auto-fills
**Max output tokens** and **Context window** and shows the ceiling next to the
inputs. Saving a max-output value above the documented ceiling is rejected with
an inline error instead of failing mid-turn with a provider 400, and a context
window above the ceiling is clamped down on save. Models absent from the
catalog keep manually entered values.

The catalog namespace is chosen from the Base URL host first, then from the
protocol. Any host that models.dev lists as a provider's API base URL resolves
to that provider's namespace automatically, so a gateway model such as
`deepseek/deepseek-v4.1-flash` or `claude-opus-5-5` on Command Code
(`https://api.commandcode.ai/provider/v1`) gets its documented ceilings and
reasoning-effort levels without a Wisp release. When several namespaces share
a host, the one whose published API path is the longest prefix of your Base
URL path wins: `https://open.bigmodel.cn/api/coding/paas/v4` picks the Zhipu
coding plan over the general `/api/paas/v4` namespace, and `api.z.ai`,
`api.minimax.io`, `api.stepfun.com` and `ark.cn-beijing.volces.com` behave the
same way. Loopback hosts (`localhost`, `127.0.0.1`) are never mapped, since
every local server claims them. A small built-in table still covers hosts
models.dev publishes no base URL for (Anthropic, OpenAI, xAI, DeepSeek,
Moonshot) and public routes that differ from the published one (Kimi Code,
OpenCode Go/Zen). Any other host only sees the namespace of its protocol
(`openai` or `anthropic`). Side tasks that turn thinking off (Reader,
Archivist, Recap) recognize DeepSeek models by host or by the last segment of
a `vendor/deepseek-*` gateway ID.

When editing a chat model, **Max output tokens** and **Context window** support
continuous typing and deletion without losing focus. Changes take effect when
you save the profile; the same catalog ceilings still apply.

The composer model picker binds the selected HTTP model to the current
conversation. Switching one populated conversation asks for confirmation and
does not change any other conversation. The confirmation highlights the target
model above the cache notice, with **Cancel**, **Switch model**, and **Don't ask
again** in the footer (stacked in narrow windows). Empty conversations switch immediately
without a warning. The active profile in Settings remains the default for new
conversations. In **Settings → AI configuration → Models**, choose **Set as
default** to save that default immediately; **Default** identifies the selected
profile. The list has no Save/Cancel footer. Add/edit forms still require Save,
and cancelling an edit does not undo an earlier default change.

Conversation deletion uses a dedicated confirmation with a red **Delete**
action. Associated-file and child-conversation options are grouped above the
footer; expanded previews scroll while Cancel and Delete remain accessible.
Escape cancels the confirmation without deleting the conversation.

The model picker only switches models. It shows one display name per HTTP
profile; profiles sharing a name show their provider and model ID underneath
for disambiguation. Hovering a model shows its full name, provider and model ID.
There is no per-row reasoning-effort editor or hover badge.

Use the reasoning-effort pill beside the model picker (brain icon, current
level, dropdown) to adjust the selected profile. The footer reads context
usage, model, reasoning effort, Fast, send. The menu uses localized labels and
only effort values declared by the baked models.dev catalog for the exact
provider/endpoint/model ID (including gateway vendor/model IDs). The model form
uses the same source. Model-family guessing and the unknown-model full-list
fallback are removed. Unknown models, lookup failures and entries without effort
values offer only Default. A saved value absent from the catalog is preserved
and marked unverified, but is not offered as a selectable level. Late lookups
for a previous model or endpoint cannot replace the current choices.
Choosing a level saves the profile default, shared by conversations using that
profile unless they have an explicit override. Choosing **Default** clears the
value so the provider decides. Models without declared effort values offer only Default
(DeepSeek profiles also offer Thinking off, below);
ACP agents hide the pill because the agent owns its configuration. Fast remains
a separate lightning toggle between the pill and the send button.

**DeepSeek thinking off.** DeepSeek's API (V4 Flash and Pro) thinks by default.
For an OpenAI Chat Completions profile that Wisp recognizes as DeepSeek — Base
URL on `deepseek.com`, or a model ID whose last `/` segment starts with
`deepseek-` (so `deepseek/deepseek-v4.1-flash` on a gateway counts) — the model
form and the effort pill always offer **Thinking off**, even when neither the
catalog nor the endpoint's model list reports that level. It is saved as
`reasoning_effort: none` on the profile, like any other level, and it is the
same DeepSeek check the client uses when it builds the request. Thinking off is
faster and cheaper but noticeably less accurate on multi-step work: in a
2026-12-07 check, `deepseek-flash` got 4 of 9 turns right with thinking off
against 24 of 24 with thinking on. It is never the default — new DeepSeek
profiles start on **Default**, which leaves thinking on. Other providers list
`none` (shown as **None**) only when the catalog or endpoint reports it.

The model and effort menus share typography, spacing and selection marks. Their
width and scrollable height fit the available window space, including at larger
UI scales. Escape or clicking outside dismisses the open menu; resizing the
window also dismisses it so reopening uses the new available space.

The add/edit model page includes collapsed **Request headers (advanced)**
(请求附加信息（高级）). It explains that these settings add HTTP request headers
to requests sent to the model service, including connection validation. Keep the
defaults unless the service requires specific values. Each header has its own
explanation, editable field, and live example of `Header-Name: value`; switching
it off replaces the example with an explicit “will not be sent” state.

**Send client identifier (User-Agent)** is on by default. The **Client identifier
(User-Agent value)** field lets you customize the application identifier sent
to the service.
Turn the switch off to omit the header entirely. While enabled, leave the field
blank to send `wisp-science`, or enter a client
identifier such as `research-client/1.0` using printable ASCII characters.
The value is saved per model and used for connection validation, chat and vision
requests, auxiliary model calls, and image/video model requests. When adding
several models under one API access, each receives the entered value; you can
then edit them independently. Clearing the field restores the default.

For **OpenCode**, choose the **OpenCode** preset in Settings → Models. It
prefills only the Base URL, defaulting to Go at
`https://opencode.ai/zen/go/v1`. To use Zen, change it to
`https://opencode.ai/zen/v1`.

The model row starts empty. Paste your API key, enter the model ID you want,
and select its API protocol before validating and saving. You can add more
rows yourself. Wisp does not preconfigure an OpenCode model list or a fixed
model-to-protocol mapping; changing between Go and Zen preserves your entries.
Consult the current [Go](https://opencode.ai/docs/go/#api-endpoints) or
[Zen](https://opencode.ai/docs/zen/#endpoints) endpoint documentation for the
model ID and protocol supported by your chosen service.

**ChatGPT** (official Sign in with ChatGPT) is the first card in **Settings →
Models → Subscription accounts**. **Sign in** opens ChatGPT's consent page: pick
the account, name the agent (prefilled **Wisp Science**), and allow it to use
your ChatGPT plan's usage. OpenAI registers each Wisp installation as one
connected agent, identified by a stable id kept in the OS keyring, and returns
the client id it issued in the redirect to `http://127.0.0.1:1455/auth/callback`.
If that redirect cannot reach this machine, paste the **full** redirect URL
from the address bar (it must include `client_id`). There is no device-code
option for this sign-in. Wisp stores the access token, refresh token, expiry
and issued client id in the OS keyring and refreshes the token automatically.
One sign-in serves every ChatGPT model on the card. Chat requests go to the
ordinary `https://api.openai.com/v1/responses` endpoint with that token (no API
key), streamed and without `max_output_tokens`. When the plan's limit for
connected apps is reached, the error points to
`https://chatgpt.com/settings/usage`. Quota bars and multiple accounts are
available only on the legacy card below. `wisp-science login chatgpt` stores
the same sign-in for the CLI and this page.

**ChatGPT Codex (legacy)** borrows the Codex CLI's public client instead. Keep it
for existing models or when only device-code sign-in works. Sign in to your account,
save the account, then use **Add model**. After authorization, **Save account** is the primary
action beside **Cancel** and **Sign in again**. It shows **Saving account…**
and disables the actions while saving; a save failure keeps authorization
available so you can retry without signing in again. Each model asks for its ID
and an optional alias. You can add multiple models using the same account. The account card reports saved credentials; it
does not guarantee current entitlement or network access. Subscription models
are listed here and in the conversation model picker, separately from API models.
Subscription is an authentication method, not a conversation protocol: Wisp
manages the Responses connection and all other model parameters. The Models page
has three peer tabs: API models, ACP Agents and Subscription accounts. Editing a
subscription model exposes its ID, alias and on-demand expert flag; API and advanced controls are absent.
Browser sign-in opens ChatGPT and listens on `127.0.0.1:1455` for the
redirect. Enable device-code login in ChatGPT security settings or workspace
permissions before using the one-time-code alternative when the browser
cannot reach this machine, including SSH and WSL. Paste the final redirect URL
if the local callback does not arrive. Wisp stores the access token, refresh
token, expiry, and ChatGPT account id in the OS keyring, refreshes the access
token automatically, and sends chat requests to
`https://chatgpt.com/backend-api/codex/responses`. The model ID is whatever
that subscription can call, such as `gpt-5.5`. A sign-in from
`wisp-science login codex` is stored on the same machine and can be reused
from this page.

You can save several ChatGPT accounts. Once signed in, the card's first button
reads **Add account**: signing in with a different ChatGPT account adds it and
makes it active, while signing in to a saved account updates its tokens. The
**Accounts** list shows each account's email (or account id), plan and quota.
Exactly one account is active; every ChatGPT model uses it. **Use this
account** switches all ChatGPT models to another account; each conversation's
next turn uses it. Remove any account, including the only saved account, with
the trash button; its tokens are deleted from the OS keyring after confirmation.
Removing the active account selects the next saved account when available.
Removing the last account signs out and clears its model credentials while
preserving model settings; sign in again to reconnect those models.

Quota comes from ChatGPT's read-only `https://chatgpt.com/backend-api/wham/usage`
endpoint (the one Codex CLI and CLIProxyAPI read) and does not consume quota.
Each account shows its short (usually 5-hour) and weekly windows as bars with
the percentage used and the time until reset, turning amber at 80% and red at
100%; **Limit reached** marks an exhausted account. Quota loads when the page
opens; **Refresh usage** reloads it. An expired access token is refreshed first.
Quota requests use the **Subscription sign-in** network route. A failed request
is shown on that account only.

**Import local sign-in** adds ChatGPT sign-ins already saved on this machine:
Codex CLI's `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`) and
CLIProxyAPI's `~/.cli-proxy-api/codex-*.json`. API-key sign-ins are skipped.
The first imported account becomes active only when no ChatGPT account is
signed in; an already-saved account is updated only when the local copy is
newer. Importing shares the refresh token with that tool: once Wisp refreshes
it, Codex CLI or CLIProxyAPI may ask you to sign in again, and vice versa. Sign
in from Wisp instead when both tools must stay signed in.

ChatGPT subscription requests use the service-managed output limit: Wisp does
not send the public API's `max_output_tokens` parameter, which the subscription
endpoint rejects with HTTP 400. API-key Responses profiles still send their
configured output limit. Recognized unsupported-parameter errors name the
request field without exposing the raw service response or credentials.

On Windows, long ChatGPT and xAI credentials are split across protected
Credential Manager entries to stay within its per-entry size limit. Saving
and token refresh publish the new credential only after every fragment is
written; existing short credentials remain readable. No token is stored in
the project database. If a saved credential is incomplete or damaged, sign in
again to replace it.

Canceling or leaving the sign-in page cancels the attempt. An HTML 403 is
reported as a web access/verification response with network and proxy guidance,
without displaying the HTML. It is not treated as a successful login or as
indefinite device authorization. A 401 asks you to sign in again.
See the [official authentication guide](https://learn.chatgpt.com/docs/auth)
for account and device-code requirements.

Subscription sign-in and token refresh use **Settings → Network →
Subscription sign-in**. Model requests continue to use **Model API**, independently.
The new sign-in setting defaults to System, including when upgrading a configuration
that previously set Model API to Direct. Active sign-in attempts keep the client
route they started with; save the new setting and start a new sign-in. **Direct** explicitly disables the system and
environment proxies, even if your browser uses a proxy. If the browser opens
but Wisp's token exchange fails, check this route; select **System** to follow
the environment/system proxy, or configure the intended proxy explicitly, save,
and start a new sign-in. Wisp reports OpenAI's
`unsupported_country_region_territory` response as a network-location rejection,
not evidence that the account lacks Codex access. Use a network location
supported by the provider. xAI must fetch OIDC metadata and a device code before
it has a verification URL to open; a discovery transport failure therefore
occurs before browser launch. Transport errors include the underlying cause
(such as timeout, TLS, or proxy connection failure).

For a credential-free manual network check, run
`cargo run -p wisp-llm --example auth_network_probe` (system/environment route),
or append `-- none` / `-- http://host:port` for an explicit route. The check
fetches public xAI discovery metadata and sends an intentionally invalid OpenAI
authorization code: a normal OAuth 400/401 means validation was reached, not
that a real account was signed in. This manual example is not an automated
external-service test and never reads the keyring.

**SuperGrok / X Premium+ (xAI)** is also a subscription login, separate from an
xAI API key. In **Settings → Models → Subscription accounts**, choose **SuperGrok**. Wisp starts an
xAI device-code sign-in and opens the `accounts.x.ai` page. Approve it there,
and enter the one-time code if the page asks for it. This works over SSH and
WSL because no local callback is needed. Wisp stores the access token, refresh
token, expiry, and xAI token endpoint in the OS keyring, refreshes the access
token automatically, and sends chat requests to
`https://api.x.ai/v1/chat/completions`. The token is only ever sent to HTTPS
hosts on `x.ai`. The default model is `grok-4.6`. xAI may refuse some
subscription tiers with HTTP 403 even after a successful sign-in. In that case,
use an xAI API key instead. A sign-in from `wisp-science login xai` can be
reused from this page.

Use the bare API model ID, without OpenCode's client-side provider prefix.
Context and output ceilings continue to come from Wisp's baked models.dev
catalog, using exact model IDs and the appropriate Go or Zen namespace.

**Send conversation identifier** controls the session header for every HTTP model. It defaults
to enabled for OpenCode's `/zen` routes and disabled elsewhere. You can explicitly
enable or disable it per model, including custom gateways. **Header name for the conversation ID**
defaults to `x-opencode-session` when blank; enter another valid HTTP header name
if your service requires one. Authentication and transport header names cannot
be replaced. Turning either sending switch off retains its configured text but
omits that header from model requests and connection validation.

The session header's value is generated by Wisp, not entered in the model form.
Desktop conversations retain their ID across turns, retries, model switches,
and restarts. Vision, compaction, Reader, Reviewer, and other conversation
helpers carry the same identity; independent child conversations have their
own IDs. Connection validation uses a temporary identity for that operation.
CLI/RPC retain theirs in `.wisp/session-id` alongside `.wisp/session.json`;
CLI `/new` rotates it. A local HTTP proxy does not change these identities.
For a custom gateway, enable **Send conversation identifier** and set the header name expected
by that gateway. The same controls apply to image/video model validation,
generation, and status polling; session headers are not attached to generated
media download URLs.

Leave User-Agent blank to identify the client as `wisp-science`. Do not enter
`x-opencode-session` in that field: it changes only User-Agent, not other HTTP
headers. Configure session sending separately; API keys continue to use the
existing keyring storage.

In the model editor, reasoning guidance sits directly below its selector.
Image input and analysis share a group; image and video generation each have
their own group with the explanation below the checkbox. These groups stack
vertically in narrow windows.

OpenAI Chat Completions and Responses profiles also have a **Fast mode** toggle
on the model form, next to reasoning effort. Off uses the provider default and
omits the field; on sends top-level `service_tier: "priority"` on ordinary
turns, tool calls, retries, and continue-generation. It is independent of
reasoning effort and may increase quota usage. The model toggle is the default
for new conversations. A lightning button beside the composer model picker
shows the effective state and stores an independent per-conversation override;
turning it back to the profile default clears that override. The button is
disabled during a running turn and hidden for unsupported providers and ACP
Agents. ACP Fast Mode remains a separate Agent session configuration.

Two more built-in specialists draft documents rather than chat, so only their
model binding is configurable and they never appear in the session or workflow
specialist pickers: **Archivist** writes research archive drafts (unbound: the
archived session's model) and **Recap** writes daily research recaps (unbound:
the active model). Both turn off extra reasoning for their JSON output.

The built-in Reader used by `#` session references inherits that profile's
model, not its reasoning effort. Retrieval turns disable DeepSeek thinking
(the V4 default is thinking-on at `high`) and cap each transcript chunk well
below a 1M context window so a long session from another project cannot fill
a single JSON-extraction call. The first pass is capped at 2048 output tokens
and asks for short summaries and exact quotes. Reader accepts a complete JSON
result from either the answer or thinking field. If the result is missing,
malformed, or incomplete, it retries the same transcript once with stricter
length limits, even when the provider reports a normal stop or omits the stop
reason. The retry uses the profile's full output budget when it is larger;
otherwise it uses the original budget. Progress shows the retry within the
same transcript chunk, and returned quotes still go through source grounding.
Network/API errors, timeouts, and cancellation do not trigger this JSON retry.
If all chunks still fail, a head-and-tail excerpt of the cited transcript is
injected so the main turn can still use the reference; partial failures retain
a coverage warning.

Model profiles describe model access and capabilities for the **built-in Wisp
agent**. External coding agents (Codex / Claude via ACP) are configured under
**Settings → Models → ACP Agents** — see [ACP Agents](acp-agents.md). Do not put
an ACP launch command in an HTTP model profile.

For image workflows, mark an API profile as **Supports image input** and
optionally **Use for image analysis**. Image attachments are sent directly to a
visual input model. When the input model is non-visual, Wisp first calls the
assigned vision model and passes its text observations to the input model.
`view_image` and image reads use the assigned vision model in the same way.
Raster image input supports PNG, JPEG, GIF, and WebP. New attachments and image
reads are decoded and their actual format is checked before model input. Files
up to 5 MiB with both sides at most 2048 pixels keep their original bytes.
Images with a longer side automatically receive a proportional JPEG input copy
bounded to 2048 pixels, even when the compressed file is small. For files above
5 MiB, Wisp pauses before the model request and asks
whether to create a temporary JPEG input copy with a longest edge of 2048
pixels. The project file is never modified, and the confirmation warns that
fine details may be lost. Automatic resizing also includes a size-change and
detail-loss notice in the image's model-visible label. Inspect smaller crops
when fine details matter. Invalid image data is rejected locally. Source images
above 50 MiB remain rejected. This applies to new image input, not images already
stored in conversation history.

When switching a populated conversation to a non-visual model, the confirmation
explains that previously sent images will be omitted from future requests to
that model. This substitution happens only while preparing the API request; it
does not delete or rewrite the saved conversation. A new image attached after
the switch is analyzed through the assigned vision model. Without an assigned
vision model, Wisp rejects that new image before starting the main model turn.

Image generation is a separate model role. Create an OpenAI-compatible or
**Gemini (Image generation)** profile with the exact model ID supplied by your
provider, then enable **Use for image generation**. Custom IDs and gateway
aliases (for example `gpt-image-2.5`, `vendor/custom-image-v3`, or a future
Gemini image ID) are accepted without a Wisp model-name allowlist; availability
and supported parameters remain the provider's responsibility. Known model names
are only auto-selection hints, not acceptance gates. The edit form for image
profiles hides chat-only fields (max output tokens, context window, reasoning
effort, and vision) and shows image defaults instead: size and quality for
OpenAI-compatible models, aspect ratio, resolution, and quality for
`grok-imagine-image-2.0`, or aspect ratio and resolution (`auto`, `1K`, `2K`,
`4K`) for Gemini image models (`gemini-2.5-flash-image`,
`gemini-3-pro-image-preview`, `gemini-3.1-flash-image-preview`, etc., or any
profile using the **Gemini (Image generation)** protocol). `generate_image` uses
those defaults when a request does not specify size or quality. Custom IDs use
a minimal Images API request by default; GPT-Image-specific `output_format` and
automatic size/quality values are not forced onto unknown models. For xAI, use
Base URL `https://api.x.ai` and the OpenAI Chat Completions protocol. For Google
AI Studio or a Gemini-native proxy, use Base URL
`https://generativelanguage.googleapis.com` and the **Gemini (Image generation)**
protocol: Wisp sends `x-goog-api-key` to
`/v1beta/models/{model}:generateContent` with `responseModalities` and optional
`imageConfig` (`aspectRatio`, `imageSize`), and validates via `GET
/v1beta/models/{model}` without generating a billable image. For Gemini image
models accessed through an OpenAI-compatible gateway (such as Google's
`/v1beta/openai` endpoint or OpenRouter), use the OpenAI Chat Completions
protocol: Wisp calls `/images/generations` with `response_format: "b64_json"`
and automatically falls back to `/chat/completions` with
`modalities: ["image", "text"]` and `image_config` when the gateway does not
expose `/images/generations`. The built-in **Scientific Illustrator** calls the
configured image-generation API and saves a PNG under `figures/` when that role
is assigned and PNG or image-model generation is requested. An explicit
SVG/vector/editable request always uses the specialist's direct-SVG path, even
when an image model is configured: it writes SVG, renders that exact SVG to a
PNG preview, inspects the preview, and iterates on the SVG. An explicit PNG
request requires the configured image-generation model; it is not silently
replaced with SVG. The configured generation tool is also available in ordinary
built-in-agent conversations, so a direct request for the Scientific
Illustrator, `gpt-image-2`, `grok-imagine-image-2.0`, or `gemini-2.5-flash-image`
can generate the image without preselecting the specialist. While the request
runs, the conversation shows an image placeholder and replaces it with the
generated PNG. When the user does not specify a format, the specialist uses the
assigned image-generation profile to create PNG if present. Otherwise it uses
the same SVG -> PNG preview -> SVG correction workflow and delivers SVG under
`figures/`. Image-only profiles do not appear in chat, Reviewer, specialist,
delegation, or side-chat model pickers.

The persistent `image_generation_capable` role is separate from the currently
assigned image profile: deselecting an image profile does not accidentally make
it a chat model. The list always shows an **Image-only** type badge, separately
from the **Image generation** assignment badge. For a chat model mistakenly
assigned to image generation, open the profile, choose **Restore as chat model**,
optionally enable **Supports image input** / **Use for image analysis**, and
save. This keeps the profile ID, model ID, and stored credentials; no deletion or
temporary model rename is needed. Known dedicated image/video IDs cannot be
restored as chat models.

Role edits remain local to the form until Save; Cancel discards them. The profile
and its role assignments/default are persisted together. Converting the default
chat profile to image-only selects another chat profile; sessions bound to it
fall back on their next use. Restoring chat eligibility does not automatically
change the current default or sessions that have already switched: choose
**Set as default** or select the restored model in the relevant conversation.

Renaming a profile to a different model resets the old role
unless image generation is explicitly selected for the new ID. Existing
profiles without the new marker retain backwards-compatible known-name and
assignment hints. Chat catalog limits still use exact model-ID matching.

The **Validate** action sends the form's image role to the backend and performs
authenticated `GET /models/{id}` (falling back to `GET /models` when the
individual lookup is unavailable). It never probes image-only models with
`/chat/completions` or `/responses`, and does not generate a billable image.
Successful metadata validation confirms model visibility, not successful image
generation. A gateway without compatible model metadata may still fail this
non-generating check; Wisp does not hide that failure or fabricate success.

An image-generation assignment does not also provide image analysis.
These image models may consume an input image for editing, but their Image API
returns generated pixels rather than the textual observations required by
`view_image` and a non-visual chat model. Configure a chat/Responses profile
with **Supports image input** and **Use for image analysis** for that role; it
may use the same provider credentials, but it remains a separate API
capability.

The **Validate** action checks image-model access through the provider's model
metadata endpoint. If a compatible gateway does not implement the single-model
route and returns `404` or `405`, Wisp checks its model-list endpoint instead.
It does not send the image-only model to Responses/Chat Completions and does not
generate a billable validation image.

Video generation is another separate model role. Create an OpenAI-compatible
profile with model ID `grok-imagine-video`, `grok-imagine-video-1.5`, or
`grok-imagine-video-1.5-preview`, then enable **Use for video generation**.
The edit form shows video defaults instead of chat-only fields: duration
(1–15 seconds, default 5), aspect ratio (`16:9`, `9:16`, `1:1`, `4:3`, `3:4`,
default `16:9`), and resolution (`480p`, `720p`, `1080p`, default `720p`).
A call without overrides uses those profile defaults.

Video generation is asynchronous. The `generate_video` tool submits the job to
the provider's `/v1/videos/generations` endpoint, receives a `request_id`,
then polls `/v1/videos/{request_id}` every 5 seconds (up to 10 minutes) until
the status is `done`, and downloads the temporary `video.url` immediately
before it expires. A `failed` or `expired` status surfaces as a tool error.
Transient `auth_unavailable` / `503` submission failures are retried up to
three times. The finished MP4 is saved under `media/` (for example
`media/clip.mp4`) and the tool result references that path so the final answer
can link to it. Generation usually takes 1–2 minutes. Video-only profiles do
not appear in chat, Reviewer, specialist, delegation, or side-chat model
pickers, and the **Validate** action probes them through the same model
metadata endpoint as image models — no billable video is generated.

## API protocols

| Protocol | Use when | Per-model fields |
| --- | --- | --- |
| OpenAI Chat Completions | DeepSeek, GLM, local gateways, or any `/chat/completions` compatible endpoint | Protocol, Model ID, optional endpoint suffix, optional Fast default |
| OpenAI Responses | Reasoning/tool-call models through `/v1/responses` | Protocol, Model ID, optional endpoint suffix, optional Fast default |
| Anthropic | Claude-compatible models through `/v1/messages` | Protocol, Model ID, optional endpoint suffix |
| Gemini (Image generation) | Google AI Studio or Gemini-native relays through `/v1beta/models/{model}:generateContent` | Protocol, Model ID, optional endpoint suffix, aspect ratio & resolution defaults |

Enter the API root as the shared Base URL, with or without `/v1` (for example
`https://api.deepseek.com` or `http://127.0.0.1:3425/v1`). Do not append
`/chat/completions`, `/responses`, or `/v1/messages`; Wisp adds the matching
request path for the selected protocol: a Base URL ending in `/v1` gets
`/chat/completions` (or `/responses`, `/messages`) directly, so
`http://127.0.0.1:3425/v1` requests `http://127.0.0.1:3425/v1/chat/completions`.
An endpoint suffix must be a URL path such as `/anthropic` (letters, digits,
`- . _ ~` and `/`); other text is rejected on save instead of being
percent-encoded into a request URL no gateway serves. If a service exposes one protocol or a
specific image model below a distinct path, put that path in the model's
optional **Endpoint suffix**. Wisp joins the suffix to the Base URL first, then
adds the selected protocol's request path. For OpenAI-compatible services, Wisp
tries both `/chat/completions` and `/v1/chat/completions` when the base URL has
no explicit version or endpoint path. It only falls back when the first route
is missing or returns an obvious non-API response, so authentication and
rate-limit failures are not duplicated.

For example, one DeepSeek API key can be represented by the shared Base URL
`https://api.deepseek.com`. Models using OpenAI Chat Completions or OpenAI
Responses leave the endpoint suffix blank. A model using DeepSeek's Anthropic
entry selects the Anthropic protocol and sets its endpoint suffix to
`/anthropic`, producing the effective Base URL
`https://api.deepseek.com/anthropic` before Wisp adds `/v1/messages`.
To put a second DeepSeek key on the same host, open **Add API access** again,
keep `https://api.deepseek.com`, and paste the other key instead of leaving
it blank.

OpenAI-compatible reasoning streams are normalized into one reasoning channel.
Empty `content` placeholders sent alongside Alibaba/DashScope
`reasoning_content` chunks are ignored, so a continuous thought process remains
one disclosure in the conversation. If a compatible relay resends the full
`content` or `reasoning_content` snapshot on every SSE chunk instead of a
fragment, Wisp keeps only the new suffix so the assembled reply and live UI
events stay linear. When a provider alternates between reasoning and visible
text within one message, the desktop chat joins the text fragments into one
Markdown reply and groups the reasoning above it. Reopening the conversation
applies the same grouping to saved events.

DeepSeek models in thinking mode get their earlier `reasoning_content` back on
every request, which the official API requires once tools are involved; a
profile whose reasoning effort is `none` and every other endpoint are sent
history without it. See
[Reasoning replay and the prompt cache](reasoning-replay-and-prompt-cache.md)
for the rules and the measurements behind them.

If a provider ends a turn after returning only reasoning tokens—without visible
text or a tool call—Wisp reports a resumable error instead of showing the turn
as silently processed. Completed tool results remain in the conversation; use
**Resume** to request the missing final reply without replaying those tools. If
this repeats in a long conversation, send `/compact` before resuming to fold old
turns while preserving an archive of the full history.

Wisp also treats an SSE `error` payload and a Responses API status other than
`completed` as a failed, resumable turn, even when a compatible relay keeps the
HTTP status at 200 or appends a `[DONE]` marker. Partial output is not committed
as a final answer, completed tool results remain available, and follow-up
questions are not generated for that interrupted turn.

**Settings → Session → Automatically compact long conversations** is enabled by
default. Following mangopi-cli's model-boundary approach, Wisp checks the
estimated context before every native-agent model call, including later calls
after large tool results and ephemeral host/reviewer injections. At 80% it
archives the complete pre-compact history and targets the trigger minus an
adaptive headroom (twice the measured per-iteration growth, at least ~16K
tokens, at most 20% of the window), so slow conversations keep more context
while fast tool loops still land well clear of the next trigger. Older tool
output, reasoning, and images are safely pruned first without shortening user
messages or visible assistant answers — protection is counted in agent rounds
(user messages and tool-call batches), so a single instruction followed by
hundreds of tool calls still leaves old rounds prunable; oversized recent tool
payloads become bounded excerpts that point to the archive. If semantic turns
must be removed, Wisp summarizes a sanitized projection of the original
history, then retains one incrementally updated summary checkpoint plus at
most two recent turns in an 8K-token tail. The compacted working set is
appended as a new context epoch; earlier message rows stay frozen so rewind,
branch, and file-undo anchors still resolve. Raw images and large tool
results are not replayed to the summary model. The internal summary
instruction is never added to the conversation, and a failed compaction
leaves the previous epoch as head and stops before Wisp can send the
known-oversized main request; after such a failure, automatic retries are
suppressed until the estimate grows by another tenth of the window, so a
doomed compaction is not repaid at every model boundary. Tool
results are also capped to a 16 KiB head/tail excerpt when they enter model
context (the full result is still shown in the tool event), preventing one
read, grep, browser, or MCP response from consuming the whole window. The
full text is also saved under `.wisp/tool-output/` so the agent can read it
back; if that save takes longer than 5 seconds (a project on iCloud Drive, a
network share, or a sleeping disk), the turn continues with the excerpt alone
instead of waiting on the disk. Each
automatic or manual compaction leaves a persistent **Context automatically
compacted** / **Context compacted** flag in the conversation with the before
and after request-token estimates and the new epoch number. Turning the setting off keeps the warning,
manual `/compact`, and overflow recovery dialog available. ACP agents are not
modified because their remote transcripts are owned by the ACP process.

After a native-agent reply, the composer footer shows the estimated percentage
of the active model's context window. The limit tracks the model the session
is currently bound to: switching models or editing a profile's context window
re-bases the gauge immediately, without waiting for the next reply. Open it
for a detail card aligned to the
composer width that splits the same calibrated request estimate into system
prompt, built-in tool definitions, rules, selected Skills, MCP and other
dynamic tools, subagent definitions, and conversation content. These buckets
are mutually exclusive and sum to the value used by automatic compaction.
Select any bucket except Conversation to inspect the exact prompt/rule text or
the tool, Skill, MCP, and subagent definitions included in the latest native
request. Conversation remains a size-only category so the usage card does not
duplicate the chat transcript.
Older native usage rows that only stored a total attribute that window to
Conversation until the next reply refreshes the full breakdown. ACP sessions
expose only the total reported by the remote agent, so Wisp labels that value
as an agent-reported total instead of inventing a breakdown it cannot observe.
See [conversation history](conversation-history.md#model-view) for the model-view
toggle and the in-context marks on compacted turns.

## Usage dashboard

**Settings → Usage** shows global input, output, reasoning, and cached-token
totals, a 53-week activity chart with **Daily**, **Weekly**, and **Cumulative**
views, an input-plus-output token share by model, and a ranked list of SKILL
(`use_skill`) and MCP (`mcp:*`) tool calls beneath the model chart. Usage is
grouped by project workspace. Open a workspace to inspect its sessions, which
are loaded 20 at a time with Previous/Next pagination; sub-agent rounds remain
folded into their root session.

New usage rounds persist the model and timestamp used for that request. Older
usage events did not contain those fields, so their dashboard model falls back
to the session's saved model binding and their activity date falls back to the
session's latest activity date.

When the provider explicitly rejects a built-in Wisp-agent request for
exceeding its context window, the conversation opens a recovery dialog instead
of leaving the raw error as a dead end. **Compact and continue** archives the
full history, folds older turns, and resumes after the retained tool results.
**Continue in a new conversation** starts a clean session and attaches a
bounded Reader summary of the old conversation as context. **Pause
conversation** preserves the error and completed work without making another
request. Pressing Escape immediately after the dialog opens is equivalent to
pausing; it closes only this recovery surface.

For OpenAI-compatible and Responses API profiles, Wisp sends its internal
`python` REPL tool as `wisp_python` and maps returned calls back to `python`.
This avoids the reserved `python` function-name collision on Codex models,
including when the request is translated by gateways such as CLIProxyAPI.

API keys are stored in the OS keyring. They are not stored in SQLite.

The desktop app stores model profile metadata in `.wisp/wisp.sqlite`. Existing single-model installs are migrated into a `default` model profile the first time settings are loaded.

## Decision model

**Settings → Models → Decision model** configures one fast decision model: a
model that answers typed yes/no, choice, and score questions with a calibrated
probability per option instead of writing text, over the System One protocol
(`POST /v1/systemone`). `map_items` offers its `decide` step and
`desktop_autopilot` is registered only while one is enabled and usable.

| Service | Defaults | Key |
| --- | --- | --- |
| TypeSafe Jev | `https://api.typesafe.ai`, `jev-latest`, 10 s | Required |
| StartLux (hosted on Bamboo) | `https://api.bamboonode.dev`, `startlux-decision-27b-autothink`, 60 s | Required (a Bamboo key) |
| StartLux (self-hosted) | `http://127.0.0.1:8090`, server's model, 60 s | Only if started with `--api-keys-file` |
| Custom System One server | your URL (root, `/v1`, or full path) | Optional |

Each service's key is kept separately in the OS keyring; a TypeSafe key saved
under Credentials by an earlier version is the TypeSafe service's key and turns
the decision model on until you change it. **Think mode** (`auto`, `never`,
`always`) is sent only when set, for servers that think when unsure such as
StartLux AutoThink; Instant models reject anything but the default or `never`.
The timeout applies per request. **Test connection** asks one fixed question
with the form's values and saves nothing. Saving rebuilds idle conversations'
tools so the next turn uses the new endpoint. StartLux weights are licensed
CC BY-NC 4.0; check the license before commercial use.

## Headless CLI

The `wisp-science` headless CLI uses environment variables and supports the
same API protocols. `wisp-science login chatgpt` uses the official Sign in with
ChatGPT (browser, or paste the full redirect URL); after that,
`WISP_PROVIDER=openai_chatgpt` uses the stored sign-in and does not need
`WISP_API_KEY`. The legacy `wisp-science login codex` signs in through the Codex
CLI client (`--method device` for a one-time code) for
`WISP_PROVIDER=openai_codex`. `wisp-science login xai` does the same for a SuperGrok or
X Premium+ subscription with an xAI device code; then use
`WISP_PROVIDER=xai_oauth`.

```powershell
$env:WISP_PROVIDER = "openai"           # openai, openai_responses, openai_chatgpt, openai_codex, xai_oauth, or anthropic
$env:WISP_API_URL  = "https://api.deepseek.com"
$env:WISP_MODEL    = "deepseek-v4-flash"
$env:WISP_API_KEY  = "<your provider key>"
# Optional dedicated vision model when the primary chat model cannot see images:
$env:WISP_VISION_PROVIDER = "openai"
$env:WISP_VISION_API_URL  = "https://api.openai.com/v1"
$env:WISP_VISION_MODEL    = "gpt-4o-mini"
# Optional decision model for map_items' decide step and desktop_autopilot:
$env:TYPESAFE_API_KEY      = "<typesafe key>"
# or any System One server instead, for example StartLux on Bamboo:
# $env:WISP_DECISION_API_URL = "https://api.bamboonode.dev"
# $env:WISP_DECISION_API_KEY = "<bamboo key>"
cargo run -p wisp-cli
```

The full CLI environment-variable table, eval/RPC commands, and bundled MCP
launch flags are in [development](development.md). Desktop setup, including
ACP agents and remote MCP connections, is in
[basic configuration](basic-configuration.md).

## Magpie

[Magpie model connection](magpie.md) uses a separate `magpie.json` file to select
the built-in HTTP agent model. Restart after connection, model changes, or
disconnection. Personal model profiles, validation, and credentials are preserved.
While connected, the composer's reasoning-effort menu offers the Magpie model's
levels and stores the choice on the conversation, not on a profile. The model
pickers offer only `Magpie · <model>` (and ACP agents); switch models in Magpie.
