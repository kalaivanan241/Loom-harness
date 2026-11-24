# Anthropic

Claude as the site's language model. Plugins that use `ctx.llm` (and
require `llm@1`) get it through this plugin, which provides
`llm.provider.anthropic` and calls the
[Messages API](https://docs.anthropic.com/en/api/messages).

It's built into Loom: install it from **Plugins → Available** in the desk,
then set the API key under **Secrets** on its page. Or from a package:

```sh
loom plugin install anthropic-1.0.0.loomplugin --site <site>
loom plugin secret anthropic api_key --site <site>
```

Settings:

- **Model**: `claude-opus-5-5` unless a plugin asks for another.
- **Effort**: `medium` by default. Higher thinks longer and costs more.

When several LLM providers are active, the site setting `llm_provider`
(`anthropic`) picks this one.

Requests to Claude Fable 5.1, Opus 5.5, Opus 5 and Sonnet 5.5 send
`fallbacks: "default"`, so a request the model declines is re-run on
another model in the same call. Prompt caching is on, so the system prompt
and tools of a multi-turn run are read from cache after the first turn.
Each model call may take up to 120 seconds; call `ctx.llm.run` from a job,
not a route.

The assistant and Studio use Loom's built-in Anthropic client; this plugin
serves `ctx.llm`.
