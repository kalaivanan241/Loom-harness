import { describe, expect, it } from "@loom/plugin-test";

describe("due dates", () => {
  it("are set from the payment terms", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann" });
    const invoice = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2026-03-01", grand_total: "120.00" });
    expect(invoice.due_date).toBe("2026-03-31");
  });

  it("are left alone when the invoice has one", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann" });
    const invoice = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2026-03-01", due_date: "2026-03-10" });
    expect(invoice.due_date).toBe("2026-03-10");
  });
});

describe("reminders", () => {
  it("email customers about overdue unpaid invoices, once a week", async (t) => {
    const ann = await t.insert({ doctype: "Customer", customer_name: "Ann", email: "ann@example.com" });
    const overdue = await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2020-01-01", status: "Unpaid", outstanding_amount: "120.00" });
    await t.insert({ doctype: "Sales Invoice", customer: ann.id, posting_date: "2020-01-01", status: "Paid" });

    await t.advance("1d");
    const emails = await t.emails();
    expect(emails.length).toBe(1);
    expect(emails[0]).toMatchObject({ to: ["ann@example.com"] });
    expect(emails[0]!.subject).toContain(`Invoice ${overdue.id} is`);
    expect(emails[0]!.text).toContain("120.00 is still to pay");
    const reminders = await t.list("PAYREM Reminder");
    expect(reminders.length).toBe(1);
    expect(reminders[0]).toMatchObject({ invoice: overdue.id, customer: ann.id });

    // The next morning: not again so soon.
    await t.advance("1d");
    expect((await t.emails()).length).toBe(1);
  });

  it("skip customers without an email address", async (t) => {
    const bob = await t.insert({ doctype: "Customer", customer_name: "Bob" });
    await t.insert({ doctype: "Sales Invoice", customer: bob.id, posting_date: "2020-01-01", status: "Unpaid" });
    await t.advance("1d");
    expect(await t.emails()).toEqual([]);
    expect(await t.list("PAYREM Reminder")).toEqual([]);
  });
});
