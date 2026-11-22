import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    ctx.ui.page({ route: "items", title: "Items", entry: "index.html" });
    ctx.ui.widget({ name: "count", title: "Item count", entry: "widget.html", size: "small" });
  },
});
