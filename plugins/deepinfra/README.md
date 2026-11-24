# DeepInfra

Open models hosted by [DeepInfra](https://deepinfra.com) as the site's
language model. Plugins that use `ctx.llm` (and require `llm@1`) get it
through this plugin, which provides `llm.provider.deepinfra` and calls
DeepInfra's OpenAI-compatible chat completions API.

It's built into Loom: install it from **Plugins → Available** in the desk,
then set the API key under **Secrets** on its page. Or from a package:

```sh
loom plugin install deepinfra-1.0.0.loomplugin --site <site>
loom plugin secret deepinfra api_key --site <site>
```

Settings:

- **Model**: the model's name on [deepinfra.com/models](https://deepinfra.com/models),
  used unless a plugin asks for another. It must support function calling
  if the plugin gives the model tools.

When several LLM providers are active, the site setting `llm_provider`
(`deepinfra`) picks this one.

Plugins written and tested with Claude may need their instructions
adjusted for an open model, and smaller models call tools less reliably:
try yours with real conversations before switching a site over. Each model
call may take up to 120 seconds; call `ctx.llm.run` from a job, not a
route.

`src/chat.ts` is the same file as in [openrouter](../openrouter/README.md);
change both.

The desk assistant (the App builder) and Plugin Studio use it too when
the site has no Anthropic model set up (no `assistant` in
`site_config.json`), or when `site_config.json` says
`"assistant": { "provider": "plugin" }`. Add `"model"` there to ask
DeepInfra for a different model than this plugin's setting. Building apps
takes many tool calls, so choose a model that is good at function calling.
