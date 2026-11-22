import { expect, it } from "@loom/plugin-test";

it("reminds about unpaid invoices over 30 days old, once a day", async (t) => {
  const ann = await t.insert({ doctype: "Demo Customer", customer_name: "Ann", email: "ann@example.com" });
  await t.insert({ doctype: "Demo Invoice", customer: ann.id, invoice_date: "2020-01-01", status: "Unpaid" });
  await t.insert({ doctype: "Demo Invoice", customer: ann.id, invoice_date: "2020-01-01", status: "Paid" });
  await t.advance("3m");
  const emails = await t.emails();
  expect(emails.length).toBe(1);
  expect(emails[0].to).toEqual(["ann@example.com"]);
  expect((await t.list("OVERDUE Reminder")).length).toBe(1);
});
