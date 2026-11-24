# Migrations and versioning

## Versions

Three kinds of version matter to a plugin.

| | What it is | Rule |
|---|---|---|
| **The plugin's** | `version` in `plugin.json` | [Semver](https://semver.org). Each upgrade needs a later version; going back is a rollback (below). |
| **The plugin API's** | `loom_api` in `plugin.json`, a range such as `"^1.0"` | The host implements API 1.0.0. An install is refused if the range doesn't include it. API v1 only grows: new methods and options, never a change to an existing one. |
| **A service's** | `key@major` in `requires` (`docs@1`, `acme.crm@2`), and `{ key, version }` in `provides` | `requires: ["acme.crm@2"]` takes any 2.x provider. A provider that changes its interface incompatibly ships a new major version. |

To change a service's interface without breaking the plugins that use it:
1. Provide both versions for a while: `acme.crm` 2.x and 3.x, from one
   plugin or two.
2. Move the users across.
3. Drop the old version in a later release.

## Upgrading

An upgrade is a changeset, like an install. Pack the new version and
install it (or propose it from Plugin Studio). The changeset's review
shows:

- **What changed in its permissions.** New ones are marked and flagged
  for a second look; removed ones are listed.
- **Its DocTypes, as a schema diff.**
- **What it does to the site's existing data** (*Existing data*). That's
  which changes touch rows, and how many each touches.
- **What waits while it applies** (*While this applies*):
  - tables whose columns change are locked, so reads and writes wait;
  - tables whose data is only checked have writes paused, and reads go on.

  Apply big upgrades when the site is quiet.
- **Its tests,** which must pass on the server before it can be approved.

What carries over:
- The plugin's settings, key-value store and secrets carry over.
- Trust for desk code (slots and field types) is cleared: a System Manager
  trusts the new version again.
- Running invocations finish on the old version, and new ones start on the
  new.

The review describes the data as it was when the changeset was drafted.
Applying checks again, inside the apply's transaction. If rows were added
or removed since in a way that changes the result, applying is refused:
draft the changeset again, so it's tested and reviewed as things are.

## Changes that need a migration

Some changes to a plugin's DocTypes would lose or break existing rows:

- a field **removed**, or **renamed** (which is a remove and an add);
- a field's **type** changed;
- a Link field's **target** changed;
- **fewer decimals** for a number field;
- a field made **unique**, or **required without a default**;
- **Select options removed** that rows use.

An upgrade with any of these needs a **migration** that moves the data,
on any site that has rows.

- **`loom plugin build`** compares with the last package in the folder
  (`<name>-<version>.loomplugin`) and warns of each such change the new
  version has no migration for. It warns whatever your own data is, since
  some other site may have rows.
- **In Plugin Studio,** each build of a new version lists these changes,
  with how many rows each touches on your site (counts only, never data).
  The builder can check any time with `check_upgrade`.
- **Proposing** an upgrade that needs a migration it doesn't have is
  refused, and says which change needs it.

## Writing a migration

A migration is `migrations/<version>.ts`, named for the version that
introduces the change. It exports `up(ctx)` and, ideally, `down(ctx)`:

```ts
// migrations/1.1.0.ts: 1.1.0 adds `first_name` and `last_name`, filled
// from `name` (which 1.2.0 will remove).
import type { Context, Doc } from "@loom/plugin-sdk";

/** Every contact, 500 at a time, in a stable order (updates change `modified`). */
async function each(ctx: Context, visit: (row: Doc<"ACME Contact">) => Promise<void>) {
  for (let offset = 0; ; offset += 500) {
    const rows = await ctx.docs.list("ACME Contact", { orderBy: "creation asc, id asc", limit: 500, offset });
    if (rows.length === 0) return;
    for (const row of rows) await visit(row);
  }
}

export async function up(ctx: Context) {
  await each(ctx, async (row) => {
    const [first, ...rest] = String(row.name ?? "").split(" ");
    await ctx.docs.update("ACME Contact", row.id, { first_name: first, last_name: rest.join(" ") });
  });
}

export async function down(ctx: Context) {
  // 1.0.0 had only `name`, which 1.1.0 kept: nothing to undo but the new
  // fields, which rolling back the schema removes.
}
```

- **One migration per version.** The builder bundles each into
  `dist/migrations/<version>.js`.
- **Upgrading runs every `up` in order,** for each version after the
  installed one up to the new one.
- **The schema changes first.** The `up`s run after it, in the changeset's
  transaction. If one throws, nothing of the upgrade is applied.
- **Rollback runs the `down`s in reverse,** before the schema goes back.
  Uninstalling with *delete data* runs every `down` first.
- **Migrations run as the plugin's service user,** with the new version's
  approved permissions, and with the job CPU limit.
- **No outside calls, no hooks.** They can't make outside calls (they're
  in a transaction), and document hooks don't run during them.

The schema changes before `up` runs, so a field the same version removes
may already be gone. To rename or restructure a field:
1. In one version, add the new field, with a migration that fills it from
   the old one (as above).
2. Remove the old field in a later version.

## Rolling back and uninstalling

- **Rolling back** an upgrade's changeset returns to the previous version
  and its schema. It runs the `down`s of the migrations the upgrade ran,
  so no data is lost when every migration has a `down`.
- **Uninstalling** removes the plugin. By default its DocTypes and data
  are kept. With *delete data*:
  - its DocTypes, settings, key-value store and secrets are deleted, after
    its migrations' `down`s;
  - the review says so, and suggests *Export data* on the plugin's page
    first.
- **A plugin whose services others require** can't be uninstalled until
  those plugins are.
