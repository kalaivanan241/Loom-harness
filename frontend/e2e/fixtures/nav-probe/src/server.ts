import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    ctx.ui.page({ route: "probe", title: "Probe", entry: "index.html" });
  },
});
