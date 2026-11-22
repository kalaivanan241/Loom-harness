import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    // Before a note is saved: trim its title, capitalise it, and refuse an
    // empty one. A before_save hook returns the fields it changes.
    ctx.hooks.on("{{NAMESPACE}} Note", "before_save", (doc) => {
      const title = String(doc.title ?? "").trim();
      if (!title) throw new Error("A note needs a title");
      return { title: title[0].toUpperCase() + title.slice(1) };
    });
  },
});
