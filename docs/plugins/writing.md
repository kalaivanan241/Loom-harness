# Writing plugins

How to do the common things: start a plugin, type it, test it, run it
while you work, install, sign, add pages and desk code, use secrets and
email. For a first plugin from start to finish, follow the
[tutorial](tutorial.md). Every method is in the [reference](reference.md).

You need Node.js 18 or later and, once per Loom checkout,
`npm ci` in `packages/plugin-builder`.

## Start from a template

```bash
loom plugin new note-tidy                         # a hook (the default)
loom plugin new hooks-in --template integration   # a signed webhook and a job
loom plugin new team-tasks --template ui          # a page: React and shadcn on the desk's theme
```

`note-tidy/` holds `plugin.json`, `src/server.ts`, a DocType of its own in
`doctypes/`, and a test in `tests/`.

## Type it against your site

```bash
cd note-tidy
loom plugin types --site mysite
```

This writes `loom-site.d.ts`, with the site's DocTypes as types (Currency
fields are `Money`, Select fields a union of their options, required
fields required), and a `tsconfig.json` for your editor. `ctx.docs.get("Sales Invoice", name)`
then returns a typed document, and a misspelt DocType or field is a type
error.

## Write it

```ts
import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    ctx.hooks.on("NOTETIDY Note", "before_save", (doc) => {
      const title = String(doc.title ?? "").trim();
      if (!title) throw new Error("A note needs a title");
      return { title: title[0].toUpperCase() + title.slice(1) };
    });
  },
});
```

`setup` only registers. Each service you use goes in `requires`
(`hooks@1`), and each thing you touch in `permissions`
(`doc:read:*` and `doc:write:*` cover the plugin's own DocTypes). See the
[reference](reference.md) for everything on `ctx`.

## Test it

```ts
import { describe, expect, it } from "@loom/plugin-test";

describe("notes", () => {
  it("capitalises the title", async (t) => {
    const note = await t.insert({ doctype: "NOTETIDY Note", title: " buy milk " });
    expect(note.title).toBe("Buy milk");
  });
});
```

```bash
loom plugin test --site mysite
```

Tests run in Loom's runtime against a temporary copy of the site's
schema, with the plugin installed and its permissions, so they go through
the real hooks and checks. `t` can `insert`, `list`, `fire` hooks without
saving, `request` routes, `runJob`, `advance` the clock (schedules and
queued jobs run), set `secrets` and `settings` (setup runs again with
them, as when they're saved in the desk; each test starts with none), act
`as` another user, and show the
`calls` the plugin made. `mockHttp` answers outbound requests (and
`httpRequests` shows them), `mockLlm` scripts the model's replies to
`ctx.llm.run` (the plugin's tools really run, and `llmRequests` shows what
the model was sent), `hmacSha256` signs a webhook body as the sender
would, `callTool` and `callService` call the plugin's tools and the
services it provides, and `emails` and `notifications` show what it sent;
nothing leaves the machine. The report
lists the hooks, routes, jobs and services no test ran.

## Run it while you work

On a site with `developer_mode`:

```bash
loom api-key create Administrator --site mysite   # once
loom plugin dev --token <key:secret>
```

Every save rebuilds and loads the plugin into the running server, in
memory, and prints its log. Nothing is installed; a restart forgets it.

## Install it

```bash
loom plugin pack
loom plugin install note-tidy-0.1.0.loomplugin --site mysite
```

`install` uploads the package and drafts a changeset (**Upload package**
on the desk's Plugins page does the same). Open it in the desk, review the permissions and the DocTypes, run the tests, approve and
apply. An upgrade is the same with a higher version; the review shows
what changed, including what it does to the site's existing data.

An upgrade whose DocType changes existing rows would need moved for (a
field removed or renamed, a type or Link target changed, fewer decimals,
a field made unique or required without a default, Select options
removed) needs `migrations/<version>.ts` on any site with rows in that
DocType. `loom plugin build` compares with the last package in the
folder (`<name>-<version>.loomplugin`) and warns of each such change
when the new version has no migration. It warns whatever your own data,
because some site may have rows.

## Pages and widgets

A plugin can add pages to the desk (at `/app/p/<namespace>/<route>`) and
widgets to its home page. Each is an HTML file in `ui/`, registered in
setup and approved with `ui:page` or `ui:widget`:

```ts
ctx.ui.page({ route: "orders", title: "Orders", entry: "index.html" });   // ui:page
ctx.ui.widget({ name: "late", title: "Late orders", entry: "late.html", size: "small" });
ctx.api.post("/orders/:id/hold", (req) => ctx.docs.update("Sales Order", req.params.id, { on_hold: 1 }));
```

with `"ui:read:Sales Order"` in permissions for what the pages may read.

```html
<!-- ui/index.html -->
<ul id="orders"></ul>
<script type="module" src="./main.ts"></script>
```

```ts
// ui/main.ts
import { connect } from "@loom/plugin-ui";

const loom = await connect();
const orders = await loom.docs.list("Sales Order", { fields: ["name", "customer"] });
await loom.api.post(`/orders/${orders[0].name}/hold`);
loom.listen("orders.changed", () => render());
```

The page runs in an iframe sandboxed with `allow-scripts` only: no network
of its own, no forms, popups or top-level navigation. It **reads** the
DocTypes in its `ui:read:<DocType>` permissions through `loom.docs` (as
the person using the desk, within the plugin's grant) and **changes** data
through `loom.api`, the plugin's own routes, where its server code
decides. Messages come through `loom.listen` (`ctx.realtime.publish`). The
desk's theme variables (`--background`, `--primary`, …) are applied to the
page and follow the desk's light or dark mode.

A page must never load another document in its frame (navigate, reload,
submit a form): the desk takes that as the page leaving the plugin's
files, closes it and **disables the plugin**, with an audit entry. Use
`loom.navigate("/app/…")` to move the desk, and re-render instead of
reloading.

`loom plugin build` bundles each page's scripts; inline scripts and
scripts from elsewhere are refused, because the page's CSP would block
them. React, react-dom and what shadcn components use
(class-variance-authority, clsx, tailwind-merge, radix-ui, lucide-react)
come with the builder, and a `ui/*.css` that imports Tailwind is compiled.
`loom plugin new --template ui` starts a page with shadcn components whose
colours are the desk's theme variables.

## Code in the desk (trusted plugins)

Pages are isolated. Slots and field types are not: they run in the desk
itself, so the desk loads them only for a plugin a System Manager has
trusted on its page in **Plugins** (a separate, audited step; no changeset
can set it, and an upgrade clears it).

```ts
ctx.ui.slot("form.header.actions", { entry: "ping.js" });   // ui:slot:form.header.actions
ctx.ui.fieldType("stars", { entry: "stars.js" });            // ui:fieldtype
```

Slots are `navbar.right`, `form.header.actions`, `form.sidebar` and
`list.row.actions`. Each entry is a top-level `ui/*.ts` module exporting
`mount(element, props)`, which **must** return how to unmount it: a
function, or `{ update(props), unmount() }`. The desk calls it when the
page changes and when the plugin is disabled or no longer trusted, and a
module that doesn't return one isn't mounted. It works with any framework
or none.
Form slots get `{ doctype, name, isNew, doc }`, list rows `{ doctype, doc }`,
and all of them `navigate`, `toast` and `request`. A field uses a field type
by naming it in its `widget` (`"widget": "shop.stars"`); the editor gets
`{ value, onChange, field, readOnly }`, and the value is stored as the
field's `fieldtype` says. While the plugin is disabled or not trusted, the
field's own control is used.

## Sign it

```bash
loom plugin keygen --name "Acme" --out ~/.loom/acme-signing.key
loom plugin pack --sign ~/.loom/acme-signing.key
```

`keygen` prints the public key as a `plugin_publishers` entry for a site's
`site_config.json`. The signature covers `CHECKSUMS`, and so every file.
The install review shows *Signed by Acme*, *signed with a key this site
doesn't trust*, or *unsigned*; a package whose signature doesn't match its
files can't be uploaded at all.

## Secrets

```bash
printf %s "$TOKEN" | loom plugin secret hooks-in webhook_secret --site mysite
```

Or set it on the plugin's page in the desk, under **Secrets**. The plugin
reads it with `ctx.secrets.get("webhook_secret")` (it needs
`secret:webhook_secret`). Values are encrypted under the site's
`encryption_key` and scrubbed from the plugin's logs and errors.

## Email and notifications

`ctx.email.send` (with `email:send`) sends from the site's address,
through the SMTP server in `site_config.json`:

```json
"email": {
  "smtp_host": "smtp.example.com",
  "smtp_port": 587,
  "security": "starttls",
  "username": "loom",
  "password": "…",
  "from": "Acme <noreply@example.com>"
}
```

`security` is `starttls` (the default), `tls` (port 465) or `none` (a
relay on the same network). Mail is queued with the change that sent it
and delivered in the background; a failed delivery is tried again after
1, 2, 4 and 8 minutes. Without `email`, messages wait in `__email_queue`
and each delivery says why it failed.

`ctx.notify.send` tells people something. The channel `inapp` (the
default, with `notify:inapp`) puts it in the desk's notifications. Other
channels are plugins that provide `notify.channel.<name>`; the
first-party `email-channel` plugin provides `email`:

```ts
await ctx.notify.send({ channel: "email", role: "Stock Manager", title: "Stock is low", link: "/app/item/BOLT" });
```
