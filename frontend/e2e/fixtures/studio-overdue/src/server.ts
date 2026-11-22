import { definePlugin } from "@loom/plugin-sdk";

/** Unpaid invoices more than 30 days old: one reminder a day each. */
export default definePlugin({
  setup(ctx) {
    ctx.scheduler.every("remind", "1m", async () => {
      const today = ctx.date.today();
      const cutoff = ctx.date.addDays(today, -30);
      const unpaid = await ctx.docs.list("Demo Invoice", {
        filters: { status: "Unpaid" },
        fields: ["id", "customer", "invoice_date"],
        limit: 500,
      });
      for (const invoice of unpaid) {
        if (!invoice.invoice_date || invoice.invoice_date >= cutoff) continue;
        const sent = await ctx.docs.list("OVERDUE Reminder", { filters: { invoice: invoice.id, sent_on: today }, limit: 1 });
        if (sent.length > 0) continue;
        const customer = await ctx.docs.get("Demo Customer", invoice.customer);
        if (!customer?.email) continue;
        await ctx.email.send({
          to: customer.email,
          subject: `Invoice ${invoice.id} is overdue`,
          text: `Invoice ${invoice.id} of ${invoice.invoice_date} is still unpaid.`,
        });
        await ctx.docs.insert({ doctype: "OVERDUE Reminder", invoice: invoice.id, customer: invoice.customer, sent_on: today });
      }
    });
  },
});
