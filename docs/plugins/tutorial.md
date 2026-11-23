# Tutorial: payment reminders

This builds a plugin from an empty folder to an installed one, step by step.
It does two things for a shop:

- When a sales invoice is saved without a due date, it sets one from your
  payment terms.
- Every morning it emails customers about overdue, unpaid invoices, at most
  once a week per invoice, and keeps a record of each reminder.

The finished plugin is
[`examples/plugins/payment-reminders`](https://github.com/kalaivanan241/Loom-harness/tree/main/examples/plugins/payment-reminders),
and CI builds and tests it, so every snippet here works.

## Before you start

You need:
- a development site (see the README's *Develop locally*) with
  `developer_mode` on;
- Node.js 18 or later, and `npm ci` run once in `packages/plugin-builder`;
- the shop app, which has the `Customer` and `Sales Invoice` DocTypes this
  plugin works with:

  ```bash
  mkdir -p apps && cp -r examples/shop apps/shop
  loom install-app shop
  ```

## 1. Create the plugin

```bash
loom plugin new payment-reminders --namespace payrem
cd payment-reminders
```

This writes a plugin from the *hook* template: `plugin.json`,
`src/server.ts`, a DocType of its own in `doctypes/`, and a test in
`tests/`. Replace `plugin.json` with:

```json
{
  "name": "payment-reminders",
  "version": "1.0.0",
  "title": "Payment reminders",
  "description": "Sets invoice due dates from your payment terms, and emails customers about overdue invoices once a week.",
  "loom_api": "^1.0",
  "namespace": "payrem",
  "requires": ["docs@1", "hooks@1", "scheduler@1", "email@1"],
  "permissions": [
    "doc:read:Sales Invoice",
    "doc:write:Sales Invoice",
    "doc:read:Customer",
    "doc:read:*",
    "doc:write:*",
    "email:send"
  ],
  "settings": "doctypes/payrem_settings.json",
  "limits": { "emails_per_day": 500 }
}
```

| Field | What it says |
|---|---|
| `requires` | The [services](concepts.md#services) the plugin uses. |
| `permissions` | Exactly what it may touch. The administrator approves this list when installing it. `doc:read:*` and `doc:write:*` mean *the plugin's own DocTypes* only. |
| `namespace` | `payrem` prefixes everything the plugin owns. Its DocTypes are named `PAYREM …`. |
| `limits` | Caps the emails it can send in a day. |

## 2. Its own DocTypes

Each reminder is recorded, so a customer isn't emailed about the same
invoice every day. Delete the template's DocType and add
`doctypes/payrem_reminder.json`:

```json
{
  "name": "PAYREM Reminder",
  "module": "Payment reminders",
  "naming_rule": "hash",
  "fields": [
    { "fieldname": "invoice", "fieldtype": "Link", "label": "Invoice", "options": "Sales Invoice", "reqd": true, "in_list_view": true },
    { "fieldname": "customer", "fieldtype": "Link", "label": "Customer", "options": "Customer", "in_list_view": true },
    { "fieldname": "email", "fieldtype": "Data", "label": "Sent to" },
    { "fieldname": "sent_on", "fieldtype": "Date", "label": "Sent on", "in_list_view": true }
  ],
  "permissions": [
    { "role": "System Manager", "read": true, "write": true, "create": true, "delete": true },
    { "role": "Sales User", "read": true }
  ]
}
```

The plugin's settings are a DocType too, `doctypes/payrem_settings.json`.
An administrator fills it in on the plugin's page:

```json
{
  "name": "PAYREM Settings",
  "module": "Payment reminders",
  "naming_rule": "hash",
  "is_single": true,
  "fields": [
    { "fieldname": "payment_terms_days", "fieldtype": "Int", "label": "Payment terms (days)", "default": "30" },
    { "fieldname": "remind_every_days", "fieldtype": "Int", "label": "Remind again after (days)", "default": "7" }
  ],
  "permissions": [{ "role": "System Manager", "read": true, "write": true }]
}
```

A plugin's DocTypes belong to a module named after its title, and they're
created when it's installed.

## 3. Type it against your site

```bash
loom plugin types --site mysite.localhost
```

This writes:
- `loom-site.d.ts`: your site's DocTypes, the plugin's own, and its
  settings, as TypeScript;
- a `tsconfig.json` for your editor.

Each DocType becomes a type: Currency fields are `Money` (exact decimal
strings), Select fields a union of their options, and required fields are
required. `ctx.docs.get("Sales Invoice", name)` then returns a typed
invoice, and a misspelt field is an error before anything runs. Run it
again whenever your DocTypes change.

## 4. The hook

`src/server.ts`:

```ts
import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    const settings = ctx.settings.get();
    const terms = settings.payment_terms_days ?? 30;
    const every = settings.remind_every_days ?? 7;

    // An invoice saved without a due date gets one from the payment terms.
    // This runs inside the save's transaction: returning fields changes them.
    ctx.hooks.on("Sales Invoice", "before_save", (invoice) => {
      if (invoice.due_date || !invoice.posting_date) return;
      return { due_date: ctx.date.addDays(invoice.posting_date, terms) };
    });
  },
});
```

`setup` only registers things. It runs once for each of the plugin's
runtimes, and again when the settings change, so register the same things
every time.

The hook runs inside the invoice's transaction. That's why it can change
the document. It's also why it can't send email or call other services:
if the save failed, the email would already be gone. A throw here blocks
the save with its message and rolls everything back. See
[Transactions](concepts.md#transactions).

Settings an administrator hasn't filled in are `undefined`, so give each
one a default in code.

## 5. Test the hook

`tests/reminders.test.ts`:

```ts
import { describe, expect, it } from "@loom/plugin-test";

describe("due dates", () => {
  it("are set from the payment terms", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann" });
    const invoice = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2026-03-01", grand_total: "120.00" });
    expect(invoice.due_date).toBe("2026-03-31");
  });

  it("are left alone when the invoice has one", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann" });
    const invoice = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2026-03-01", due_date: "2026-03-10" });
    expect(invoice.due_date).toBe("2026-03-10");
  });
});
```

```bash
loom plugin test --site mysite.localhost
```

Tests don't run in Node. They run in Loom's own runtime, against a
temporary copy of your site's schema, with the plugin installed and its
permissions. `t.insert` saves through Loom, so the hook really runs, with
the real permission checks. Each test starts from an empty site.

## 6. The daily reminders

Add a schedule to `setup`, after the hook:

```ts
    // Every morning: email each customer about their overdue, unpaid
    // invoices, at most once every `every` days per invoice.
    ctx.scheduler.daily("remind", "09:00", async () => {
      const today = ctx.date.today();
      const overdue = await ctx.docs.list("Sales Invoice", {
        filters: [
          ["status", "=", "Unpaid"],
          ["due_date", "<", today],
        ],
        fields: ["id", "customer", "due_date", "outstanding_amount"],
        limit: 500,
      });
      for (const invoice of overdue) {
        const [last] = await ctx.docs.list("PAYREM Reminder", {
          filters: { invoice: invoice.id },
          orderBy: "sent_on desc",
          limit: 1,
        });
        if (last?.sent_on && ctx.date.diffDays(last.sent_on, today) < every) continue;

        const customer = await ctx.docs.get("Customer", invoice.customer);
        if (!customer?.email) continue;
        const days = ctx.date.diffDays(invoice.due_date!, today);
        await ctx.email.send({
          to: customer.email,
          subject: `Invoice ${invoice.id} is ${days} days overdue`,
          text:
            `Dear ${customer.customer_name},\n\n` +
            `Invoice ${invoice.id} was due on ${invoice.due_date} and ${invoice.outstanding_amount ?? "an amount"} is still to pay. ` +
            `If you've paid it already, thank you, and please ignore this message.`,
        });
        await ctx.docs.insert({ doctype: "PAYREM Reminder", invoice: invoice.id, customer: customer.id, email: customer.email, sent_on: today });
      }
    });
```

- **Schedules** run in the background as the plugin's own service user.
  That user has exactly the permissions you listed, and nothing else.
- **Times are in UTC.** A schedule fires once per day however many servers
  you run.
- **Email is queued**, sent from the site's address, and retried if the
  mail server is down.
- **A schedule that throws** is reported in the plugin's log.
- **The circuit breaker** disables a plugin that keeps failing, and tells
  the System Managers.

## 7. Test the reminders

```ts
describe("reminders", () => {
  it("email customers about overdue unpaid invoices, once a week", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann", email: "ann@example.com" });
    const overdue = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2020-01-01", status: "Unpaid", outstanding_amount: "120.00" });
    await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2020-01-01", status: "Paid" });

    await t.advance("1d");
    const emails = await t.emails();
    expect(emails.length).toBe(1);
    expect(emails[0]).toMatchObject({ to: ["ann@example.com"] });
    expect(emails[0]!.subject).toContain(`Invoice ${overdue.id} is`);
    expect(emails[0]!.text).toContain("120.00 is still to pay");
    const reminders = await t.list("PAYREM Reminder");
    expect(reminders.length).toBe(1);
    expect(reminders[0]).toMatchObject({ invoice: overdue.id, customer: ann.id });

    // The next morning: not again so soon.
    await t.advance("1d");
    expect((await t.emails()).length).toBe(1);
  });

  it("skip customers without an email address", async (t) => {
    const bob = await t.insert({ doctype: "Customer", customer_name: "Bob" });
    await t.insert({ doctype: "Sales Invoice", customer: bob.id, posting_date: "2020-01-01", status: "Unpaid" });
    await t.advance("1d");
    expect(await t.emails()).toEqual([]);
    expect(await t.list("PAYREM Reminder")).toEqual([]);
  });
});
```

- **`t.advance("1d")`** moves the test's clock on a day, so the schedule
  runs, along with any jobs that fall due.
- **`t.emails()`** shows what the plugin sent. Nothing leaves the machine.
- **Coverage is checked.** The test report lists any hook, route, job or
  schedule that no test ran. A plugin can't be installed until there are
  none.

`t` can do much more: act `as` another user, call routes, run jobs, set
secrets, mock HTTP, script the language model, and show every host call
the plugin made. See [Tests](reference.md#tests-loomplugin-test).

## 8. Try it on your site

```bash
loom api-key create Administrator --site mysite.localhost    # once; prints key:secret
loom plugin dev --token <key:secret>
```

On a site in developer mode, this loads the plugin into the running
server, in memory, and rebuilds and reloads it on every save. Save an
invoice without a due date in the desk and watch it get one. Nothing is
installed, and a restart forgets it.

## 9. Install it

```bash
loom plugin pack
loom plugin install payment-reminders-1.0.0.loomplugin --site mysite.localhost
```

- **`pack`** builds and writes the `.loomplugin` package: the built code,
  the DocTypes, the tests and the source.
- **`install`** uploads it and drafts a [changeset](../concepts/changesets.md).

Then, in the desk:
1. Open the changeset and review the permissions (in plain language) and
   the new DocTypes.
2. **Run tests.** The server runs the plugin's tests itself; a report
   inside a package is never trusted.
3. Approve, then apply. The plugin is installed and enabled on every
   server.

To publish it for other sites, sign it
(`loom plugin keygen`, then `loom plugin pack --sign <key>`). The install
review then shows who signed it.

## 10. Change it

Edit, bump the version in `plugin.json`, and pack and install again. The
changeset shows it as an upgrade, with what changed in its permissions
and DocTypes. If a DocType change would need existing rows moved (a field
renamed, say), the build tells you to add a migration. See
[Migrations and versioning](versioning.md).

## Where next

- [How plugins work](concepts.md): services, lifecycle, registrations,
  permissions and transactions.
- [SDK reference](reference.md): every method and type.
- [Plugin Studio](studio.md): describe a plugin and have it built, tested
  and proposed for you.
- [Security model](security.md): what a plugin can and can't do.
- The [WhatsApp Assistant](https://github.com/kalaivanan241/Loom-harness/tree/main/examples/plugins/whatsapp-assistant)
  example: a webhook, jobs, the language model with scoped tools, a page,
  a sidebar and a service, with its tests.
