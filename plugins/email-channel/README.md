# Email notifications

Sends notifications by email. It provides the notify channel `email`, so a
plugin with `"notify:email"` in its permissions can call

```ts
await ctx.notify.send({ channel: "email", to: "ann@example.com", title: "Stock is low", body: "Reorder today.", link: "/app/item/BOLT" });
```

Each person gets a plain-text and HTML email from the site's address,
sent through the SMTP server in `site_config.json`:

```json
"email": { "smtp_host": "smtp.example.com", "smtp_port": 587, "username": "loom", "password": "…", "from": "Acme <noreply@example.com>" }
```

Set **Site URL** (e.g. `https://erp.example.com`) so desk links in
notifications open from the inbox; without it they're left out.
