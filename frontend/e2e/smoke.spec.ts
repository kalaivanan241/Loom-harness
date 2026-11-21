import { expect, test, type Page } from "@playwright/test";

const ADMIN = { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" };

async function login(page: Page) {
  await page.goto("/app");
  await expect(page).toHaveURL(/\/login/);
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app$/);
}

async function chooseLink(page: Page, label: string, value: string) {
  await page.getByRole("combobox", { name: new RegExp(label) }).click();
  await page.getByPlaceholder(/Search/).last().fill(value);
  await page.getByRole("option", { name: value, exact: true }).click();
}

test("login shows the installed apps", async ({ page }) => {
  await login(page);
  await expect(page.getByRole("link", { name: "Demo" })).toBeVisible();
  await expect(page.getByRole("link", { name: "System" })).toBeVisible();
});

test("wrong password is refused", async ({ page }) => {
  await page.goto("/login");
  await page.getByLabel("Email").fill("Administrator");
  await page.getByLabel("Password").fill("definitely-wrong");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page).toHaveURL(/\/login/);
});

test("create and edit a document with a child table, then submit, cancel and amend", async ({ page }) => {
  await login(page);
  const customer = `Acme ${Date.now()}`;

  // A customer to link to
  await page.goto("/app/Demo%20Customer/new");
  await page.getByLabel("Customer Name").fill(customer);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).toHaveURL(new RegExp(`/app/Demo%20Customer/${encodeURIComponent(customer).replace(/%20/g, "(%20| )")}`));

  // Invoice with two rows; the server script computes amounts and the total
  await page.goto("/app/Demo%20Invoice/new");
  await chooseLink(page, "Customer", customer);
  const grid = page.locator('[data-field="items"], table').filter({ hasText: "Item" }).first();
  await page.getByRole("button", { name: "Add row" }).click();
  await page.getByRole("button", { name: "Add row" }).click();
  const rows = page.locator("tbody tr");
  await rows.nth(0).locator("td").nth(2).locator("input").fill("Bolt");
  await rows.nth(0).locator("td").nth(3).locator("input").fill("3");
  await rows.nth(0).locator("td").nth(4).locator("input").fill("0.10");
  await rows.nth(1).locator("td").nth(2).locator("input").fill("Nut");
  await rows.nth(1).locator("td").nth(3).locator("input").fill("2");
  await rows.nth(1).locator("td").nth(4).locator("input").fill("0.20");
  await expect(grid).toBeVisible();
  await page.getByRole("button", { name: "Create" }).click();

  await expect(page).toHaveURL(/\/app\/Demo%20Invoice\/INV-\d{5}$/);
  await expect(page.getByLabel("Grand Total")).toHaveValue("0.70");
  await expect(page.locator("tbody tr").nth(0).locator("td").nth(5).locator("input")).toHaveValue("0.30");
  await expect(page.locator("tbody tr").nth(1).locator("td").nth(5).locator("input")).toHaveValue("0.40");
  await expect(page.getByTestId("docstatus")).toHaveText("Draft");

  // Edit a child row and save
  await page.locator("tbody tr").nth(1).locator("td").nth(3).locator("input").fill("5");
  await expect(page.getByText("Not saved")).toBeVisible();
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByLabel("Grand Total")).toHaveValue("1.30");

  // Submit
  await page.getByRole("button", { name: "Submit" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Submit" }).click();
  await expect(page.getByTestId("docstatus")).toHaveText("Submitted");
  await expect(page.getByRole("combobox", { name: /Customer/ })).toBeDisabled();

  // Cancel
  const original = page.url().split("/").pop() ?? "";
  await page.getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Cancel document" }).click();
  await expect(page.getByTestId("docstatus")).toHaveText("Cancelled");

  // Amend into a new draft
  await page.getByRole("button", { name: "Amend" }).click();
  await expect(page).toHaveURL(new RegExp(`/app/Demo%20Invoice/${original}-1$`));
  await expect(page.getByTestId("docstatus")).toHaveText("Draft");
  await expect(page.getByText(`Amended from ${original}`)).toBeVisible();
  await expect(page.getByLabel("Grand Total")).toHaveValue("1.30");
});

test("list view: filters and sort live in the URL", async ({ page }) => {
  await login(page);
  await page.goto("/app/Demo%20Invoice?sort=grand_total&order=asc");
  await expect(page.getByRole("columnheader", { name: /Grand Total/ })).toHaveAttribute("aria-sort", "ascending");
  await page.getByRole("button", { name: /Filter/ }).click();
  await expect(page.getByRole("button", { name: "Add filter" })).toBeVisible();
});
