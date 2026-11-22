import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    ctx.ui.page({ route: "items", title: "Items", entry: "index.html" });
    ctx.ui.widget({ name: "count", title: "Item count", entry: "widget.html", size: "small" });
    // Pages only read; they change data through the plugin's routes.
    ctx.api.post("/items", async (req) => {
      const title = String((req.json as { title?: unknown } | null)?.title ?? "").trim();
      if (!title) return { status: 400, body: "give a title" };
      return await ctx.docs.insert({ doctype: "SHOPUI Item", title });
    });
    // Trusted only: these run in the desk itself.
    ctx.ui.slot("navbar.right", { entry: "badge.js" });
    ctx.ui.slot("form.header.actions", { entry: "ping.js" });
    ctx.ui.fieldType("stars", { entry: "stars.js", title: "Stars" });
  },
});
