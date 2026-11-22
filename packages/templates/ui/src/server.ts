import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    // /app/p/{{namespace}}/tasks: ui/index.html, built into dist/ui.
    ctx.ui.page({ route: "tasks", title: "Tasks", entry: "index.html" });

    // The page reads tasks through the desk (ui:read); it changes them here,
    // as the person using it.
    ctx.api.post("/tasks", async (req) => {
      const title = String((req.json as { title?: unknown } | null)?.title ?? "").trim();
      if (!title) return { status: 400, body: "give the task a title" };
      return await ctx.docs.insert({ doctype: "{{NAMESPACE}} Task", title });
    });
    ctx.api.post("/tasks/:id/done", async (req) => {
      return await ctx.docs.update("{{NAMESPACE}} Task", req.params.id, { done: true });
    });
  },
});
