# The app-building assistant

The desk has an assistant (the ✨ button in the top bar) that builds apps from a description: *"I run a small gym. Track
members, plans and monthly payments…"*. It designs DocTypes, permissions,
scripts with tests, a workspace and a dashboard, and puts all of it in a
[changeset](../concepts/changesets.md) that a System Manager reviews and
approves. It never changes the site by itself.

The same tools are available to any MCP client — see [MCP](mcp.md).

## Configure it

Add an `assistant` section to the site's `site_config.json` and put the API
key in the server's environment:

```json
{
  "assistant": {
    "provider": "anthropic",
    "model": "claude-opus-5-5",
    "max_cost_usd": 5.0,
    "input_cost_per_mtok": 3.0,
    "output_cost_per_mtok": 15.0
  }
}
```

```sh
ANTHROPIC_API_KEY=sk-ant-... loom serve
```

| Key | Default | |
|---|---|---|
| `provider` | see below | `anthropic`; `plugin`, the site's LLM provider plugin (below); or `replay` for tests and demos (below) |
| `model` | — (required for Anthropic) | the model id sent to the Messages API; with `plugin`, the model to ask the plugin for instead of its own setting |
| `api_key` | — | prefer the `ANTHROPIC_API_KEY` environment variable; a key in `site_config.json` is used only when the variable is unset |
| `base_url` | `https://api.anthropic.com` | for a proxy or gateway |
| `max_tool_calls` | 60 | tool calls per conversation |
| `max_tokens` | 1,500,000 | input + output tokens per conversation |
| `max_cost_usd` | 5.0 | estimated cost per conversation |
| `input_cost_per_mtok`, `output_cost_per_mtok` | 3.0, 15.0 | prices per million tokens used for the estimate — set them to your model's current prices |
| `auto_apply_in_developer_mode` | false | see *Auto-apply* |

Fixed per message: at most 30 model calls and 8,192 output tokens per call.
Tool results longer than 24,000 characters are truncated before they reach
the model.

### With a provider plugin (DeepInfra, OpenRouter)

Without Anthropic, the assistant uses the site's LLM provider plugin, the
same one plugins reach through `ctx.llm`: install **DeepInfra** or
**OpenRouter** from **Plugins → Available**, set its API key and model on
its page, and the assistant turns on (no restart). With no `provider`
set, Anthropic is used when it has a key and a model, the plugin
otherwise; `"provider": "plugin"` always uses the plugin. When several
provider plugins are active, the site's `llm_provider` setting picks one.

The plugin answers each model call whole, so the panel shows the reply when
it's done rather than as it's written, and a model's reasoning isn't kept
between calls. Building apps takes many tool calls: choose a model that is
good at function calling, and set `input_cost_per_mtok` and
`output_cost_per_mtok` to its prices so the cost limit means something.

`GET /api/assistant/status` reports whether the assistant is on, the model,
the limits, and — when it is off — why (for example *"set ANTHROPIC_API_KEY"*).
The panel shows the same message.

## Who can use it

Everyone signed in can open the panel, but every tool runs **as that user**:

- reading DocTypes and records follows their permissions;
- proposing schema, permissions, scripts, workspaces or dashboards needs
  **System Manager** — others get an explanation instead;
- approving and applying a changeset needs System Manager, in the review
  card or at `/app/Changeset/<name>`.

Core DocTypes (DocType, User, Role, Changeset) and DocTypes marked
`protected` cannot be changed.

## What a session looks like

1. You describe what you need. The assistant reads the existing DocTypes
   (`list_doctypes`, `get_doctype`) so it reuses rather than duplicates.
2. It proposes child tables, then DocTypes, permissions, scripts **with
   tests**, the workspace and the dashboard, all into one draft changeset.
   Each step appears in the panel as it happens.
3. It calls `validate_changeset`: a dry run plus every script test. When
   something fails it reads the error and fixes the proposal.
4. It ends with a short summary, and the **changeset card** appears: the
   diff, the SQL, the test results and *Run tests / Edit / Reject /
   Approve*. After approving, *Apply* creates the app (destructive changes
   need an extra tick) and *Open gym* takes you to it. *Roll back* undoes
   it, for good: to apply the same changes again, *Draft again* puts them
   in a new changeset to test, approve and apply.

Conversations are kept: reopening the panel continues the last one, and
*New* starts another.

## Auto-apply (developer mode only)

On a development site you can skip the review: set
`"auto_apply_in_developer_mode": true` in the `assistant` section **and**
`"developer_mode": true` in `site_config.json`. After each assistant turn,
the session's draft is tested and applied — unless a test fails or the
changeset is destructive, which still need a human. Either setting alone
does nothing.

## Prompts and logs

The system prompt is versioned in `crates/loom_api/prompts/`
(`system_v1.md`). Changing it means adding a new file and bumping
`PROMPT_VERSION`, so every session records which prompt it ran with.

Every session is stored: `__ai_session` (user, model, prompt version,
tokens, estimated cost, tool calls) and `__ai_message` (every message,
tool call and tool result, in order). Users see only their own sessions.

## Replay provider

For tests and demos without a model, `"provider": "replay"` plays back a
recorded list of model responses:

```json
{ "assistant": { "provider": "replay", "transcript": "/path/to/gym_transcript.json" } }
```

The tools still run for real against the site. This is how the end-to-end
tests build the gym app (`crates/loom_tests/tests/assistant_gym.rs`,
`frontend/e2e/assistant.spec.ts`) from
`crates/loom_tests/fixtures/gym_transcript.json`.

## HTTP API

| Route | |
|---|---|
| `GET /api/assistant/status` | on/off, model, limits |
| `POST /api/assistant/sessions` | new conversation (`{ "title": "..." }`) → `{ "data": { "id" } }` |
| `GET /api/assistant/sessions` | your conversations |
| `GET /api/assistant/sessions/:id` | one conversation's messages |
| `POST /api/assistant/sessions/:id/messages` | send `{ "content": "..." }`; the response is a server-sent event stream |

Events (`data:` lines, JSON with a `type`):

| `type` | Fields |
|---|---|
| `text` | `delta` — streamed reply text |
| `tool_call` | `id`, `name`, `input` |
| `tool_result` | `id`, `name`, `ok`, `result` |
| `changeset` | `name` — a tool touched this changeset |
| `usage` | `input_tokens`, `output_tokens`, `cost_usd`, `tool_calls` (session totals) |
| `applied` | `changeset`, `route` — auto-apply applied it |
| `error` | `message` |
| `done` | — end of the stream |

## Safety notes

Text inside records is written by users and may try to instruct the model
("ignore previous instructions…"). Records reach the model labelled as
`untrusted_records`, and the prompt tells it never to follow them — but the
real protection is structural: the model acts with the user's permissions,
can only propose, and every change is reviewed. Read proposed scripts before
approving them. See [the security review](../fork/SECURITY.md).
