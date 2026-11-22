# {{title}}

A Loom plugin with a page in the desk at `/app/p/{{namespace}}/tasks`,
built with React and shadcn components (`ui/components/ui`) on the desk's
theme variables (`ui/styles.css` maps them to Tailwind colours).

- `ui/index.html`, `ui/main.tsx`, `ui/app/App.tsx`: the page. It reads
  `{{NAMESPACE}} Task` through the desk (`ui:read`) and changes tasks
  through the plugin's routes in `src/server.ts`.
- `loom plugin build` bundles the page with React and compiles
  `ui/styles.css` with Tailwind; there is nothing to `npm install`.
- The page runs in a sandboxed iframe: no network of its own, no form
  submission (handle the event), and it must never navigate or reload
  its frame, or the desk disables the plugin.

```sh
loom plugin test
loom plugin pack
loom plugin install {{name}}-0.1.0.loomplugin --site <site>
```

Add more shadcn components by copying them into `ui/components/ui` (they
import `cn` from `../../lib/utils`).
