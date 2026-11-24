// Parity with the Vue desk: the list view. See docs/fork/FRONTEND_PARITY.md.
import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { choose, create, login, unique, user } from "./support";

test("columns come from in_list_view, with status and docstatus badges", async ({ page }) => {
  await login(page);
  const customer = await create(page.request, "Demo Customer", { customer_name: unique("Badge Co") });
  // The invoice's script totals its items.
  const invoice = await create(page.request, "Demo Invoice", {
    customer,
    status: "Unpaid",
    invoice_date: "2026-01-15",
    items: [{ item: "Widget", qty: 2, rate: "617.25" }],
  });
  await page.goto("/app/Demo%20Invoice");
  for (const header of ["ID", "Customer", "Date", "Payment", "Grand Total"]) {
    await expect(page.getByRole("columnheader", { name: header, exact: true })).toBeVisible();
  }
  // Not in_list_view: not a column.
  await expect(page.getByRole("columnheader", { name: "Remarks" })).toHaveCount(0);
  const row = page.getByRole("row").filter({ has: page.getByRole("link", { name: invoice }) });
  await expect(row).toContainText("1,234.50");
  // The status field as a badge, and the docstatus as one too.
  await expect(row.locator('[data-slot="badge"]').filter({ hasText: "Unpaid" })).toBeVisible();
  await expect(row.locator('[data-slot="badge"]').filter({ hasText: "Draft" })).toBeVisible();
});

test("search finds records by their text", async ({ page }) => {
  await login(page);
  const tag = unique("Searchy");
  await create(page.request, "Demo Customer", { customer_name: `${tag} Alpha` });
  await create(page.request, "Demo Customer", { customer_name: unique("Other Beta") });
  await page.goto("/app/Demo%20Customer");
  const search = page.getByRole("textbox", { name: "Search" });
  await search.fill(tag);
  await search.press("Enter");
  await expect(page).toHaveURL(/[?&]q=/);
  await expect(page.getByRole("row").filter({ hasText: `${tag} Alpha` })).toBeVisible();
  await expect(page.getByRole("row").filter({ hasText: "Other Beta" })).toHaveCount(0);
  await expect(page.getByText("1 record", { exact: true })).toBeVisible();
});

test("pagination: pages, rows per page, and the total", async ({ page }) => {
  await login(page);
  for (let i = 0; i < 25; i++) await create(page.request, "Demo Customer", { customer_name: unique(`Paged ${i}`) });
  await page.goto("/app/Demo%20Customer");
  const subtitle = page.getByText(/^[\d,]+ records$/);
  await expect(subtitle).toBeVisible();
  const total = Number((await subtitle.innerText()).replace(/[^\d]/g, ""));
  expect(total).toBeGreaterThanOrEqual(25);
  const body = page.locator("tbody tr");
  await expect(body).toHaveCount(20);
  await expect(page.getByText(`Page 1 of ${Math.ceil(total / 20)}`)).toBeVisible();
  await page.getByRole("button", { name: "Next" }).click();
  await expect(page).toHaveURL(/[?&]page=2/);
  await expect(page.getByText(/^Page 2 of/)).toBeVisible();
  await expect(page.getByRole("button", { name: "Previous" })).toBeEnabled();

  await choose(page, "Rows per page", /^50$/);
  await expect(page).toHaveURL(/[?&]size=50/);
  await expect(page.getByText(`Page 1 of ${Math.ceil(total / 50)}`)).toBeVisible();
  await expect(body).toHaveCount(Math.min(50, total));
});

test("the column picker shows and hides columns, kept in the URL", async ({ page }) => {
  await login(page);
  await page.goto("/app/Demo%20Customer");
  await expect(page.getByRole("columnheader", { name: "Email" })).toBeVisible();
  await page.getByRole("button", { name: "Columns" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Email" }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("columnheader", { name: "Email" })).toHaveCount(0);
  await expect(page).toHaveURL(/[?&]cols=/);
  await page.reload();
  await expect(page.getByRole("columnheader", { name: "Email" })).toHaveCount(0);
  await expect(page.getByRole("columnheader", { name: "Customer Name" })).toBeVisible();
});

test("bulk select: export the selection as CSV, then delete it", async ({ page }) => {
  await login(page);
  const tag = unique("Bulk");
  for (const n of ["one", "two"]) await create(page.request, "Demo Customer", { customer_name: `${tag} ${n}`, email: `${n}@bulk.test` });
  await page.goto(`/app/Demo%20Customer?q=${encodeURIComponent(tag)}`);
  await expect(page.locator("tbody tr")).toHaveCount(2);
  await page.getByRole("checkbox", { name: "Select all" }).click();
  await expect(page.getByText("2 selected")).toBeVisible();

  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export CSV" }).click();
  const csv = readFileSync(await (await download).path(), "utf8");
  expect(csv.split("\n")[0]).toContain("customer_name");
  expect(csv).toContain(`${tag} one`);
  expect(csv).toContain("two@bulk.test");

  await page.getByRole("button", { name: "Delete" }).click();
  await expect(page.getByRole("alertdialog")).toContainText("Delete 2 records?");
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText("Deleted 2 of 2")).toBeVisible();
  await expect(page.locator("tbody tr")).toHaveCount(1);
  await expect(page.getByText("No records match these filters")).toBeVisible();
});

test("saved views: save one as the default, it opens by default, delete it", async ({ page }) => {
  await login(page);
  const tag = unique("Viewed");
  await create(page.request, "Demo Customer", { customer_name: tag });
  const filters = encodeURIComponent(JSON.stringify([["customer_name", "=", tag]]));
  await page.goto(`/app/Demo%20Customer?filters=${filters}&sort=customer_name&order=asc`);
  await page.getByRole("button", { name: "New view" }).click();
  await page.getByRole("menuitem", { name: /^Table/ }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("Just this one");
  await dialog.getByText("Open this view first").click();
  await dialog.getByRole("button", { name: "Create view" }).click();
  await expect(page.getByText("Made the view “Just this one”")).toBeVisible();
  const views = page.getByRole("tablist", { name: "Views" });
  await expect(views.getByRole("tab", { name: "Just this one" })).toBeVisible();

  // Opened with no state, the list applies the default view.
  await page.goto("/app/Demo%20Customer");
  await expect(page).toHaveURL(/[?&]view=[0-9a-f]{32}/);
  await expect(page).toHaveURL(/[?&]sort=customer_name/);
  await expect(page.locator("tbody tr")).toHaveCount(1);
  // "All" leaves it; the view is still there to pick.
  await views.getByRole("tab", { name: "All" }).click();
  await expect(page).not.toHaveURL(/view=/);

  await views.getByRole("button", { name: "Options for Just this one" }).click();
  await page.getByRole("menuitem", { name: "Delete view" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete view" }).click();
  await expect(views.getByRole("tab", { name: "Just this one" })).toHaveCount(0);
  await page.goto("/app/Demo%20Customer");
  await expect(page).not.toHaveURL(/view=/);
});

test("the Setup menu links an admin to the DocType, its form and its permissions", async ({ page, browser }) => {
  await login(page);
  const setup = async (item: string, url: RegExp) => {
    await page.goto("/app/Demo%20Customer");
    await page.getByRole("button", { name: "Setup" }).click();
    await page.getByRole("menuitem", { name: item }).click();
    await expect(page).toHaveURL(url);
  };
  await setup("Edit DocType", /\/app\/DocType\/Demo%20Customer$/);
  await setup("Customize form", /\/app\/customize-form\/Demo%20Customer$/);
  await setup("Permissions", /\/app\/role-permission-manager\/Demo%20Customer$/);

  // Someone who only reads sees neither Setup nor New.
  const viewer = await user(page.request, "viewer@parity.test", ["Demo Viewer"]);
  const other = await browser.newPage();
  await login(other, viewer.email, viewer.password);
  await other.goto("/app/Demo%20Kitchen%20Sink");
  await expect(other.getByRole("heading", { name: "Demo Kitchen Sink" })).toBeVisible();
  await expect(other.getByRole("button", { name: "Setup" })).toHaveCount(0);
  await expect(other.getByRole("button", { name: "New", exact: true })).toHaveCount(0);
  await other.close();
});
