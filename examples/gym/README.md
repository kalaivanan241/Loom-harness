# Gym — an app built by the assistant

This app was not written by hand. It is what Loom's app-building assistant
produced from one request, after a human approved the changeset, exported
to files:

> I run a small gym. Track members, membership plans and monthly payments.
> Members can have one active plan. Show a dashboard of active members and
> revenue this month.

## What's in it

| DocType | Purpose |
|---|---|
| **Gym Plan** | Membership plans: name, monthly fee (Currency), length in months, active flag. Named by plan name. |
| **Gym Member** | Contact details, status (Active / Expired / Cancelled), their one plan, joined on, plan expiry. Named `MEM-#####`. |
| **Gym Payment** | Submittable: member (and their name, fetched), paid on, amount (Currency), payment method. Named `PAY-#####`. Once submitted it cannot be edited (cancel and amend instead). |

Rules, as Rhai scripts with tests (`doctypes/*/*.rhai`, `*.tests.json`):

- An **active member must have a plan**; the plan **expiry date** is the join
  date plus the plan's length.
- Payments are only taken from **active members**; the **amount defaults to
  the plan's monthly fee**, and must be positive.

The workspace (`hooks.toml`) adds a **Gym** tile with Members, Plans,
Payments and a *New payment* shortcut, and a dashboard: active members,
revenue and payments this month (submitted payments only, using the
`@month_start` relative date), members by plan, and revenue by payment
method. Permissions: System Manager has full access; a **Gym Staff** role
can manage members, take and submit payments, and read plans.

## Install it

```sh
cp -r examples/gym apps/gym
loom_cli migrate --apps-dir apps     # creates the tables and loads the scripts
loom_cli serve
```

Open the desk; the Gym tile is on the home page.

## How it was made — and how it stays honest

1. The request went to the assistant. The model's responses are recorded in
   [`crates/loom_tests/fixtures/gym_transcript.json`](../../crates/loom_tests/fixtures/gym_transcript.json):
   it looked at the existing DocTypes, proposed the three DocTypes, two
   scripts with six tests, the workspace and the dashboard, and validated
   the changeset.
2. The changeset was reviewed (diff, migration SQL, test results), approved
   and applied in one transaction.
3. `loom_cli export-app gym --out examples/gym` wrote the app to files.

These files are **generated**. The test
`crates/loom_tests/tests/example_gym.rs` replays the recorded tool calls,
approves and applies the changeset, exports the app and fails if anything
here differs. After changing the transcript or the exporter, regenerate:

```sh
LOOM_UPDATE_EXAMPLES=1 cargo test -p loom_tests --test example_gym
```

The same flow runs end to end through the HTTP API
(`tests/assistant_gym.rs`), through MCP (`crates/loom_mcp/tests/mcp_gym.rs`)
and in the browser (`frontend/e2e/assistant.spec.ts`).
