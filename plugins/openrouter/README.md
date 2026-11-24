# OpenRouter

Models from [OpenRouter](https://openrouter.ai) as the site's language
model. Plugins that use `ctx.llm` (and require `llm@1`) get it through this
plugin, which provides `llm.provider.openrouter` and calls OpenRouter's
OpenAI-compatible chat completions API.

It's built into Loom: install it from **Plugins → Available** in the desk,
then set the API key under **Secrets** on its page. Or from a package:

```sh
loom plugin install openrouter-1.0.0.loomplugin --site <site>
loom plugin secret openrouter api_key --site <site>
```

Settings:

- **Model**: the model's id on [openrouter.ai/models](https://openrouter.ai/models),
  used unless a plugin asks for another. Choose one that supports tool
  calling (the models page has a filter for it). Claude through
  OpenRouter behaves as it does with the [anthropic](../anthropic/README.md)
  plugin.

When several LLM providers are active, the site setting `llm_provider`
(`openrouter`) picks this one.

Tool calls become OpenAI `tool_calls` and their results `tool` messages.
Reasoning a model returns (`reasoning_details`) is kept with its answer and
sent back on the next turn, which some models need to keep calling tools.
A model's token use comes from OpenRouter's `usage` and counts towards the
calling plugin's daily quota. Each model call may take up to 120 seconds;
call `ctx.llm.run` from a job, not a route.

`src/chat.ts` is the same file as in [deepinfra](../deepinfra/README.md);
change both.

The desk assistant (the App builder) and Plugin Studio use it too when
the site has no Anthropic model set up (no `assistant` in
`site_config.json`), or when `site_config.json` says
`"assistant": { "provider": "plugin" }`. Add `"model"` there to ask
OpenRouter for a different model than this plugin's setting. Building apps
takes many tool calls, so choose a model that is good at function calling.
