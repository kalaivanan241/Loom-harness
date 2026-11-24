# Plugins

Plugins extend a Loom site in TypeScript. Each one runs in Loom's
sandbox, can only do what an administrator approved, and is installed,
upgraded and removed through reviewed changesets. A plugin can add:
- document hooks;
- routes and webhooks;
- background jobs and schedules;
- integrations with other services;
- AI tools;
- pages in the desk;
- services for other plugins.

| | |
|---|---|
| [How plugins work](concepts.md) | Services, lifecycle, registrations, permissions and transactions: the model behind everything else. |
| [Tutorial](tutorial.md) | Build a plugin step by step, from an empty folder to an installed one. |
| [Writing plugins](writing.md) | How to: templates, types, tests, developer mode, pages, desk code, signing, secrets, email. |
| [SDK reference](reference.md) | Every method on `ctx`, every type, the test library and the page library. Generated from the host's definitions. |
| [Plugin Studio](studio.md) | Describe a plugin in the desk and have it written, tested, dry-run and proposed for you. |
| [Security model](security.md) | What holds a plugin in, and how to write one that can't be turned against the site. |
| [Migrations and versioning](versioning.md) | Versions, upgrades, the changes that need a data migration, writing one, rolling back. |

## Examples

| | |
|---|---|
| [WhatsApp Assistant](https://github.com/kalaivanan241/Loom-harness/tree/main/examples/plugins/whatsapp-assistant) | The reference plugin. A signed webhook, idempotent jobs, an AI assistant with tools scoped to one customer, staff handover, an inbox page, a customer sidebar, and a service for other plugins. Built through Plugin Studio. |
| [Payment reminders](https://github.com/kalaivanan241/Loom-harness/tree/main/examples/plugins/payment-reminders) | The tutorial's plugin: a hook, a daily schedule, email and its own DocType. |
| [Shopify](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/shopify) | A store integration: orders, shipments and stock synced by GraphQL paging and signed webhooks, actions that change Shopify first, a three-tab page, low stock alerts and assistant tools. First-party, built into Loom. |
| [`plugins/anthropic`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/anthropic), [`plugins/openrouter`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/openrouter), [`plugins/deepinfra`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/deepinfra), [`plugins/email-channel`](https://github.com/kalaivanan241/Loom-harness/tree/main/plugins/email-channel) | First-party plugins: the site's language model for `ctx.llm` (Claude, any model on OpenRouter, or an open model on DeepInfra), and email as a notification channel. |
| `loom plugin new --template hook \| integration \| ui` | Starting points: a hook with its own DocType, a signed webhook with a job, a page built with React and shadcn on the desk's theme. |

CI builds every example and runs its tests (`crates/loom_tests/tests/example_plugins.rs`).

## Installing from the desk

**Plugins → Available** lists the first-party plugins, which are built into
Loom. **Install** shows what the plugin may do and the DocTypes it adds,
then drafts a changeset: run its tests, approve and apply it. **Upload
package** does the same with any `.loomplugin` file. Then set the plugin up
on its page under **Plugins**: the settings form, and its secrets (API
keys), which can be set, replaced or cleared but never read back. Only a
System Manager can do any of this.
