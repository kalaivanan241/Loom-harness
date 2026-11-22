# {{title}}

A Loom plugin. `src/server.ts` registers a `before_save` hook on its own
DocType, `{{NAMESPACE}} Note` (`doctypes/`).

```sh
loom plugin types --site <site>   # type the site's DocTypes (loom-site.d.ts)
loom plugin test                  # run tests/ in Loom's runtime
loom plugin pack                  # build {{name}}-0.1.0.loomplugin
loom plugin install {{name}}-0.1.0.loomplugin --site <site>   # a changeset to review
```
