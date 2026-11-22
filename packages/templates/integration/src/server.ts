import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    // POST /api/public/{{namespace}}/webhook, from the other service. Check
    // its signature, answer at once, and do the work in a job.
    ctx.api.post(
      "/webhook",
      async (req) => {
        const secret = await ctx.secrets.get("webhook_secret");
        const expected = ctx.crypto.hmacSha256(secret ?? "", req.body ?? "");
        const given = req.headers["x-signature"] ?? "";
        if (!secret || !ctx.crypto.timingSafeEqual(expected, given)) {
          return { status: 401, body: "bad signature" };
        }
        const delivery = req.headers["x-delivery-id"] ?? ctx.crypto.randomId();
        await ctx.queue.enqueue("record", { delivery, payload: req.json }, { dedupeKey: delivery });
        return { status: 202 };
      },
      { auth: "public" },
    );

    ctx.queue.handle<{ delivery: string; payload: unknown }>("record", async ({ delivery, payload }) => {
      await ctx.docs.insert({ doctype: "{{NAMESPACE}} Event", delivery, payload });
    });
  },
});
