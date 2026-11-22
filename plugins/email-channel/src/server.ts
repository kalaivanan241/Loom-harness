import { definePlugin } from "@loom/plugin-sdk";
import { absolute, render } from "./render";

interface Settings {
  site_url?: string;
}

export default definePlugin({
  setup(ctx) {
    const settings = ctx.settings as Settings;

    ctx.provide("notify.channel.email", {
      async send({ to, title, body, link }) {
        // People are known by their email address; Administrator has none.
        if (!to.includes("@")) throw new Error(`${to} has no email address`);
        const { text, html } = render(title, body, absolute(link, settings.site_url));
        await ctx.email.send({ to, subject: title, text, html });
        return null;
      },
    });
  },
});
