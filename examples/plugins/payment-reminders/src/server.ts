import { definePlugin } from "@loom/plugin-sdk";

export default definePlugin({
  setup(ctx) {
    const settings = ctx.settings.get();
    const terms = settings.payment_terms_days ?? 30;
    const every = settings.remind_every_days ?? 7;

    // An invoice saved without a due date gets one from the payment terms.
    // This runs inside the save's transaction: returning fields changes them.
    ctx.hooks.on("Sales Invoice", "before_save", (invoice) => {
      if (invoice.due_date || !invoice.posting_date) return;
      return { due_date: ctx.date.addDays(invoice.posting_date, terms) };
    });

    // Every morning: email each customer about their overdue, unpaid
    // invoices, at most once every `every` days per invoice.
    ctx.scheduler.daily("remind", "09:00", async () => {
      const today = ctx.date.today();
      const overdue = await ctx.docs.list("Sales Invoice", {
        filters: [
          ["status", "=", "Unpaid"],
          ["due_date", "<", today],
        ],
        fields: ["id", "customer", "due_date", "outstanding_amount"],
        limit: 500,
      });
      for (const invoice of overdue) {
        const [last] = await ctx.docs.list("PAYREM Reminder", {
          filters: { invoice: invoice.id },
          orderBy: "sent_on desc",
          limit: 1,
        });
        if (last?.sent_on && ctx.date.diffDays(last.sent_on, today) < every) continue;

        const customer = await ctx.docs.get("Customer", invoice.customer);
        if (!customer?.email) continue;
        const days = ctx.date.diffDays(invoice.due_date!, today);
        await ctx.email.send({
          to: customer.email,
          subject: `Invoice ${invoice.id} is ${days} days overdue`,
          text:
            `Dear ${customer.customer_name},\n\n` +
            `Invoice ${invoice.id} was due on ${invoice.due_date} and ${invoice.outstanding_amount ?? "an amount"} is still to pay. ` +
            `If you've paid it already, thank you, and please ignore this message.`,
        });
        await ctx.docs.insert({ doctype: "PAYREM Reminder", invoice: invoice.id, customer: customer.id, email: customer.email, sent_on: today });
      }
    });
  },
});
