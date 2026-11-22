# Plan review checklist

The seven changes the owner asked for when approving `PLUGIN_PLAN.md`,
and the answers to its open questions Q1–Q10, mapped to the commits that
implement them on `fork/main` (as of P2.1). ✅ done, ⏳ later phase, ❌ not
done.

## The seven changes

| # | Change | Status | Commits | Tested in |
|---|---|---|---|---|
| 1 | Exactly-once schedules through a `__scheduler_run (task_id, slot)` primary-key table, not `dedupe_key` | ✅ | `1075d40` | `queue_scheduling.rs`, `plugin_jobs.rs` |
| 2 | Iframe UI: bundles served with `Access-Control-Allow-Origin: *`; the CSP tested in a null-origin page; a separate subdomain when possible | ✅ | `f617e7c` (CORS `*`, CSP, `plugin_ui_origin`, null-origin browser test); `a0a6d6a` (sandbox `allow-scripts` only, `form-action 'none'`) | `plugin_ui.rs`, `frontend/e2e/plugin-ui.spec.ts` |
| 3 | In-transaction `after_save`, `on_submit`, `on_cancel` hooks in v1 (`InTransaction` phase) | ✅ | `21af10f` | `plugin_hooks.rs` |
| 4 | Separate executors for interactive and background work; a 5 s wall clock for in-transaction hooks | ✅ | `a6b97c6` (two executors, `IN_TRANSACTION` limits); `daf2b0c` (phase policy) | `crates/loom_plugin/tests/sandbox.rs`, `plugin_hooks.rs` |
| 5 | A settings change re-runs `setup` in every process (NOTIFY, then reactivate) | ✅ | `a231a27` (reactivation); `027689d` (admin settings, `NOTIFY loom_plugins_changed`) | `plugin_admin.rs` |
| 6 | `<namespace>_<field>` names reserved for future custom fields | ✅ | `9e1f37a` (`reserved_field_prefix`); `38a974b` (enforced on changesets) | `plugin_changesets.rs` |
| 7 | Stop after P1 commit 3 and report the `rquickjs` spike before building on it | ✅ | `1075d40` was commit 3; `b862d79` (spike results in the plan) | (a review stop) |

## Q1–Q10

| Q | Answer | Status | Commits |
|---|---|---|---|
| 1 | Disabling outside changesets: yes, plus a lightweight "re-enable the same version" changeset | ✅ | `027689d` (disable now, audited; breaker); `38a974b` (`SetPluginState`: enable at the installed version with the permissions it has); `d551bba` (the breaker also emails) |
| 2 | `after_commit` and the outbox in P1 | ✅ | `1075d40` (`__outbox`); `a7f5111` (delivery) |
| 3 | Build sandbox: subprocess (`unshare -n`, rlimits), Docker when configured | ⏳ | Nothing builds on the server yet: `loom plugin build` runs on the developer's machine. Server-side builds start with Studio (P3), which will add the sandbox. The builder already refuses Node built-ins and unlisted packages and never runs `npm install` (`0acc0ab`). |
| 4 | The Rust Anthropic adapter stays the assistant's and Studio's provider; the Anthropic plugin is the dogfood example and serves `ctx.llm` | ✅ | `1bc8b97` (the built-in adapter is unchanged) |
| 5 | Outbound `http`: HTTPS only, no dev-mode exception | ✅ | `617abf4` |
| 6 | Well-known interface keys any plugin may implement, conflicts resolved by the admin at install; other keys `<namespace>.<name>`; a site setting picks the LLM provider | ✅ / ⏳ | `9e1f37a` (key rules); `1bc8b97` (`llm_provider`); `5a12c90` (a second provider of a key is refused at review). Choosing between providers at install: P4, as agreed in P2.1. |
| 7 | Packages in the database, 20 MB cap, deduplicated by SHA-256 | ✅ | `2d207f3`; `28cd057` (signatures) |
| 8 | Uninstall keeps data by default, and offers an export before deleting | ✅ | Keeping data by default: `38a974b`, with migrations' `down()` run on delete in `6ffb0e8`. The export (`GET /api/plugins/<name>/export`, Export data on the plugin's page, offered by the delete review): the first P3 commit. |
| 9 | Real-site sample data in Studio off by default, per session | ⏳ | Studio is P3. |
| 10 | Currency in `ctx.docs` as strings, `ctx.decimal` for arithmetic | ✅ | `daf2b0c` (strings in and out, and `ctx.decimal`); `c140459` (its API entries and types) |

## P2.1

| Item | Commit |
|---|---|
| `docs.applyWorkflowAction`, with tests | `1144f68` |
| Circuit-breaker alerts by email, from the core | `d551bba` |
| A second provider of a key refused at install, tested | `5a12c90` |
| `ui:read:<DocType>`; a read-only bridge limited to it; a second frame load closes the page, disables the plugin and audits it; the `ui:page` warning; sandbox `allow-scripts` only and `form-action 'none'` | `a0a6d6a` |
| Trusted mounts must return unmount, called on page change and disable; a leak test | `a0a6d6a` |
| A plugin widget falls back to the base field type when disabled or untrusted | `a0a6d6a` |
| `loom plugin new --template ui` with React and shadcn on the theme variables | `fe4afa8` |
| The test-database cleanup matches only its own databases, with tests | `5f0bb2e` |
