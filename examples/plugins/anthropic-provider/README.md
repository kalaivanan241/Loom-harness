# Anthropic (Claude) for plugins

Gives plugins that use `ctx.llm` (such as the
[WhatsApp Assistant](../whatsapp-assistant/README.md)) a language model: it
provides `llm.provider.anthropic`, sending each request to Anthropic's
[Messages API](https://docs.anthropic.com/en/api/messages).

This is separate from the desk's AI app builder, which is configured in
`site_config.json` (`assistant`).

## Set up

1. Install it from this folder with `loom plugin types && loom plugin pack && loom plugin install anthropic-provider-1.0.0.loomplugin`, then approve the changeset in the desk.
2. Set the API key, read from stdin so it isn't in your shell history:
   ```bash
   loom plugin secret anthropic-provider anthropic_api_key
   ```
3. Optionally pick the default model in the plugin's settings (`claude-opus-5-5` unless set). A plugin can still name its own in `ctx.llm.run({ model })`.

If more than one `llm.provider.*` plugin is active, set the site's
`llm_provider` setting to `anthropic`.

## Notes

- Each call counts towards the calling plugin's daily token quota
  (`limits.llm_tokens_per_day` in its manifest), and Anthropic bills it.
- Requests time out after the plugin's `timeout` setting (120 seconds at most,
  ctx.http's limit). Rate limits (429) and overload (529) are reported as
  `Busy`, so a queue job that called `ctx.llm.run` is retried.
- It never logs requests or answers.
