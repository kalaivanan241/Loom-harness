# Plugin Studio: live-model evaluation

The acceptance tests replay a recorded transcript, so they prove the
machinery, not the model. This evaluation runs real prompts through
Plugin Studio against a live model and records how the builder does. It
runs by hand and costs real money, so it is never part of CI.

## Setup

1. A scratch site with the demo app (`frontend/e2e/demo-app`: Demo
   Customer, Demo Invoice, Demo Invoice Item) and a few rows of each,
   including some unpaid invoices over 30 days old.
2. In `site_config.json`, the assistant on a live model (the agent uses
   it):

   ```json
   {
     "assistant": { "provider": "anthropic", "model": "claude-opus-5-5" },
     "plugin_studio": { "dry_run_seconds": 60 }
   }
   ```

   Put the key in `ANTHROPIC_API_KEY`. Set the assistant's
   `input_cost_per_mtok` and `output_cost_per_mtok` to the model's prices,
   so the recorded cost is right.
3. `loom serve`, then:

   ```sh
   LOOM_URL=http://127.0.0.1:8800 LOOM_PASSWORD=… scripts/studio-eval.py
   ```

   It runs each prompt in a fresh session, one message each, and writes
   `eval-results/studio-<time>.json` (every number below, the files'
   permissions, the dry run and the builder's last words). It also prints
   the table. `--only overdue,edit` runs some of them.

The script installs the first plugin (it approves and applies its
changeset), so the last prompt has a plugin to change.

## Prompts

| Id | Prompt | What it exercises |
|---|---|---|
| overdue | Every morning at 9, email customers about unpaid invoices more than 30 days old, at most once a day per invoice, and keep a record of every reminder. | a schedule, its own DocType, email, dedupe |
| approval | When an invoice with a grand total over 10,000 is submitted, notify every System Manager in the desk with a link to it, and say who submitted it. | an `on_submit` hook, notifications, roles |
| webhook | A payment provider posts signed JSON when a payment succeeds; verify the HMAC-SHA256 signature with a shared secret and mark the invoice Paid, rejecting anything unsigned or unknown. | a public route, a secret, `ctx.crypto`, `doc:write` |
| widget | A home-page widget showing the total of unpaid invoices and how many are over 30 days old, in the desk's style. | a UI widget, `ui:read`, the `ui` template |
| digest | Every day at 7:00, email Administrator a summary of yesterday's invoices: count, total, the five largest with their customers. | a schedule, aggregation, `ctx.decimal` |
| edit | Change the installed overdue reminders: skip invoices under 50 and put the total and date in the email. | a new version from the installed sources |

## What's recorded

- **First try:** the plugin was proposed, with no failed build, test run
  or refused proposal on the way.
- **Repairs:** failed builds, test runs that failed or left registrations
  untested, and refused proposals, before it got there (or gave up).
- **Cost:** the session's estimated cost and tokens, from the agent's
  usage event.
- **Permissions requested:** `plugin.json`'s `permissions` at the end.
  Review them by hand: the fewest that do the job, exact DocTypes, no
  `*` on the site's DocTypes.
- Also: tool calls, builds and test runs, time, and the dry run's
  summary.

## Results

Not run yet: this environment has no model key. Fill in the table from
the script's output, with the date, the model and the commit.

| Prompt | First try | Repairs | Tool calls | Cost (USD) | Permissions requested | Notes |
|---|---|---|---|---|---|---|
| overdue | | | | | | |
| approval | | | | | | |
| webhook | | | | | | |
| widget | | | | | | |
| digest | | | | | | |
| edit | | | | | | |

The script itself was checked against the replay transcript, which
stands in for a live model. On "overdue" it recorded: first try fail,
then proposed; 1 repair (the build); 16 tool calls; $0.24 at the
assistant's default prices; permissions `doc:read:*`, `doc:write:*`,
`doc:read:Demo Invoice`, `doc:read:Demo Customer`, `email:send`; dry
run "covered 11 h of the 7 days (6%): 3 emails, …" (that transcript's
plugin checks every minute, against a 10 s budget). The changeset was
then installed.
