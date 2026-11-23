// Parity with the Vue desk: the tools (Report Builder, Customize Form,
// Role Permission Manager) and the app dashboard. See
// docs/fork/FRONTEND_PARITY.md.
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { choose, create, login, unique, user } from "./support";

test("Report Builder: pick columns, filter, order, limit, run and export", async ({ page }) => {
  await login(page);
  const tag = unique("Report").replace(/\s+/g, "");
  for (const n of ["c", "a", "b"]) {
    await create(page.request, "Demo Customer", { customer_name: `${tag} ${n}`, email: `${n}@${tag.toLowerCase()}.test` });
  }
  await page.goto("/app/report-builder");
  await choose(page, "DocType", "Demo Customer");
  await expect(page.getByText("Run the report to see results")).toBeVisible();

  // in_list_view columns start ticked; untick Status, keep Email.
  await expect(page.getByRole("checkbox", { name: "Customer Name" })).toBeChecked();
  if (await page.getByRole("checkbox", { name: "Status" }).isChecked()) await page.getByRole("checkbox", { name: "Status" }).click();
  if (!(await page.getByRole("checkbox", { name: "Email" }).isChecked())) await page.getByRole("checkbox", { name: "Email" }).click();

  await page.getByRole("button", { name: /^Filter/ }).click();
  await choose(page, "Field", "Customer Name");
  await choose(page, "Condition", "contains");
  await page.getByRole("textbox", { name: "Value" }).fill(tag);
  await page.getByRole("button", { name: "Add filter" }).click();
  await page.keyboard.press("Escape");

  await page.getByLabel("Order by").fill("customer_name desc");
  await page.getByLabel("Limit").fill("2");
  await page.getByRole("button", { name: "Run" }).click();

  const rows = page.locator("tbody tr");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toContainText(`${tag} c`);
  await expect(rows.nth(1)).toContainText(`${tag} b`);
  await expect(page.getByRole("columnheader", { name: "Email" })).toBeVisible();
  await expect(page.getByRole("columnheader", { name: "Status" })).toHaveCount(0);

  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "CSV" }).click();
  const csv = readFileSync(await (await download).path(), "utf8").trim().split("\n");
  expect(csv[0]).toContain("email");
  expect(csv).toHaveLength(3);
  expect(csv[1]).toContain(`c@${tag.toLowerCase()}.test`);
});

test("Customize Form: hide, require and default a field, then reset", async ({ page }) => {
  await login(page);
  const url = "/api/customize/Demo Customer";
  const before = ((await (await page.request.get(url)).json()).data ?? null) as Record<string, unknown> | null;
  try {
    await page.goto("/app/customize-form/Demo%20Customer");
    await page.getByRole("checkbox", { name: "email hidden" }).click();
    await page.getByRole("checkbox", { name: "status reqd" }).click();
    await page.getByRole("textbox", { name: "status default" }).fill("Inactive");
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByText("Customization saved")).toBeVisible();

    // The form follows: Email gone, Status required with its new default.
    await page.goto("/app/Demo%20Customer/new");
    await expect(page.getByLabel("Customer Name")).toBeVisible();
    await expect(page.getByLabel("Email")).toHaveCount(0);
    await expect(page.getByRole("combobox", { name: /Status/ })).toHaveText("Inactive");
    await expect(page.getByText("Status *").or(page.getByText(/^Status\s*\*$/))).toBeVisible();

    // Reset clears every override once saved.
    await page.goto("/app/customize-form/Demo%20Customer");
    await expect(page.getByRole("checkbox", { name: "email hidden" })).toBeChecked();
    await page.getByRole("button", { name: "Reset" }).click();
    await expect(page.getByRole("checkbox", { name: "email hidden" })).not.toBeChecked();
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByText("Customization saved")).toBeVisible();
    await page.goto("/app/Demo%20Customer/new");
    await expect(page.getByLabel("Email")).toBeVisible();
  } finally {
    await page.request.put(url, {
      data: { overrides: before?.overrides ?? {}, client_script: before?.client_script ?? "", server_script: before?.server_script ?? "" },
    });
  }
});

test("Role Permission Manager: a rule added by DocType takes effect, and reset restores the app's", async ({ page, browser }) => {
  await login(page);
  const auditor = await user(page.request, "auditor@parity.test", ["Demo Auditor"]);
  const id = await create(page.request, "Demo Customer", { customer_name: unique("Audited") });
  const asAuditor = await browser.newPage();
  await login(asAuditor, auditor.email, auditor.password);
  // No rule for the role yet.
  expect((await asAuditor.request.get(`/api/resource/Demo Customer/${encodeURIComponent(id)}`)).status()).toBe(403);

  try {
    await page.goto("/app/role-permission-manager");
    await choose(page, "DocType", "Demo Customer");
    await expect(page).toHaveURL(/\/app\/role-permission-manager\/Demo%20Customer$/);
    await expect(page.getByText("App defaults")).toBeVisible();
    const rows = page.locator("tbody tr");
    const count = await rows.count();
    await page.getByRole("button", { name: "Add rule" }).click();
    await expect(rows).toHaveCount(count + 1);
    const added = rows.last();
    await added.getByRole("combobox", { name: "Role" }).click();
    // Known roles are offered, the auditor's included.
    await page.getByRole("option", { name: "Demo Auditor" }).click();
    await expect(added.getByRole("checkbox", { name: "read" })).toBeChecked();
    await page.getByRole("button", { name: "Save" }).click();
    await expect(page.getByText("Permissions saved")).toBeVisible();
    await expect(page.getByText("Customized")).toBeVisible();
    await expect.poll(async () => (await asAuditor.request.get(`/api/resource/Demo Customer/${encodeURIComponent(id)}`)).status()).toBe(200);

    // By role shows the same rule.
    await page.getByRole("tab", { name: "By role" }).click();
    await page.getByPlaceholder("Role name, e.g. Accounts User").fill("Demo Auditor");
    await page.getByRole("button", { name: "Load" }).click();
    await expect(page.locator("tbody tr").filter({ hasText: "Demo Customer" })).toBeVisible();

    await page.getByRole("tab", { name: "By DocType" }).click();
    await page.getByRole("button", { name: "Reset" }).click();
    await expect(page.getByText("Reset to the app's defaults")).toBeVisible();
    await expect(page.getByText("App defaults")).toBeVisible();
    await expect.poll(async () => (await asAuditor.request.get(`/api/resource/Demo Customer/${encodeURIComponent(id)}`)).status()).toBe(403);
  } finally {
    await page.request.delete("/api/role-permission/Demo Customer").catch(() => undefined);
    await asAuditor.close();
  }
});

test("dashboard: every chart type renders; a widget is edited, resized and removed", async ({ page }) => {
  await login(page);
  // Something to chart, and the app's own dashboard (hooks.toml).
  const customer = await create(page.request, "Demo Customer", { customer_name: unique("Charted"), status: "Active" });
  await create(page.request, "Demo Customer", { customer_name: unique("Charted"), status: "Inactive" });
  for (const status of ["Unpaid", "Paid"]) await create(page.request, "Demo Invoice", { customer, status });
  await page.request.put("/api/settings/dashboard:demo", { data: { widgets: null } });
  await page.goto("/app/demo");
  for (const label of ["Invoices by status (bar)", "Customers by status (columns)", "Invoices by status (line)", "Customers by status (donut)"]) {
    await expect(page.getByRole("img", { name: `${label} chart` })).toBeVisible();
  }
  await expect(page.getByRole("img", { name: "Invoices by status (line) chart" }).locator(".recharts-line")).toHaveCount(1);
  await expect(page.getByRole("img", { name: "Customers by status (donut) chart" }).locator(".recharts-pie")).toHaveCount(1);
  await expect(page.getByRole("img", { name: "Invoices by status (bar) chart" }).locator(".recharts-bar")).toHaveCount(1);

  const card = (label: string) => page.locator("div.group").filter({ has: page.getByText(label, { exact: true }) });
  await expect(card("Customers")).toHaveClass(/md:col-span-1/);

  await page.getByRole("button", { name: "Customize" }).click();
  // Edit the number card: a new label, full width.
  await page.getByRole("button", { name: "Edit Customers", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Label", { exact: true }).fill("All customers");
  await dialog.getByLabel("Width").click();
  await page.getByRole("option", { name: "Full width" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  // Turn the line chart into a donut.
  await page.getByRole("button", { name: "Edit Invoices by status (line)" }).click();
  await dialog.getByLabel("Chart", { exact: true }).click();
  await page.getByRole("option", { name: "Donut" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  // Remove one.
  await page.getByRole("button", { name: "Remove Customers by status (columns)" }).click();
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByText("Dashboard saved")).toBeVisible();

  // Kept after a reload.
  await page.reload();
  await expect(card("All customers")).toHaveClass(/md:col-span-4/);
  await expect(page.getByRole("img", { name: "Customers by status (columns) chart" })).toHaveCount(0);
  await expect(page.getByRole("img", { name: "Invoices by status (line) chart" }).locator(".recharts-pie")).toHaveCount(1);
  await page.request.put("/api/settings/dashboard:demo", { data: { widgets: null } });
});
