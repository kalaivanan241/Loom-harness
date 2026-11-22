# {{title}}

A Loom plugin that receives signed webhooks at
`/api/public/{{namespace}}/webhook` and records each delivery as a
`{{NAMESPACE}} Event` in a background job. Set its secret with
`loom plugin secret {{name}} webhook_secret --site <site>`.

```sh
loom plugin test
loom plugin pack
loom plugin install {{name}}-0.1.0.loomplugin --site <site>
```
