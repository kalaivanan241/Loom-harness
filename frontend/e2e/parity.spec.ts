import { expect, test, type Page } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/login");
  await page.getByLabel("Email").fill("Administrator");
  await page.getByLabel("Password").fill(process.env.LOOM_ADMIN_PASSWORD ?? "admin");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app$/);
}

test("realtime: a list updates when another session creates a record", async ({ page, browser }) => {
  await login(page);
  await page.goto("/app/Demo%20Customer");
  const name = `Realtime ${Date.now()}`;
  const other = await browser.newPage();
  await login(other);
  const res = await other.request.post("/api/resource/Demo%20Customer", { data: { customer_name: name } });
  expect(res.ok()).toBeTruthy();
  await expect(page.getByRole("link", { name })).toBeVisible({ timeout: 10_000 });
  await other.close();
});

test("activity timeline: comments are posted and listed", async ({ page }) => {
  await login(page);
  const name = `Commented ${Date.now()}`;
  const res = await page.request.post("/api/resource/Demo%20Customer", { data: { customer_name: name } });
  expect(res.ok()).toBeTruthy();
  await page.goto(`/app/Demo%20Customer/${encodeURIComponent(name)}`);
  await page.getByLabel("Comment").fill("Called the customer");
  await page.getByRole("button", { name: "Comment" }).click();
  await expect(page.getByRole("region", { name: "Activity" }).getByText("Called the customer")).toBeVisible();
  await expect(page.getByRole("region", { name: "Activity" }).getByText(/created/)).toBeVisible();
});

test("command palette opens with Ctrl+K and navigates", async ({ page }) => {
  await login(page);
  await expect(page.getByRole("button", { name: /Search or jump/ })).toBeVisible();
  await page.keyboard.press("Control+k");
  await page.getByPlaceholder(/Search apps/).fill("Report");
  await page.getByRole("option", { name: /Report Builder/ }).click();
  await expect(page).toHaveURL(/report-builder/);
});

test("DocType builder creates a DocType that can be used immediately", async ({ page }) => {
  await login(page);
  const dt = `E2e Note ${Date.now() % 100000}`;
  await page.goto("/app/DocType/new");
  await page.getByLabel("Name", { exact: true }).fill(dt);
  await page.getByRole("tab", { name: /Fields/ }).click();
  await page.getByRole("button", { name: "Add field" }).first().click();
  await page.getByLabel("Label", { exact: true }).fill("Title");
  await expect(page.getByLabel("Fieldname")).toHaveValue("title");
  await page.getByRole("checkbox", { name: "Show in list" }).click().catch(() => undefined);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).toHaveURL(new RegExp(`/app/DocType/${encodeURIComponent(dt).replace(/%20/g, "(%20| )")}$`));

  await page.goto(`/app/${encodeURIComponent(dt)}/new`);
  await page.getByLabel("Title").fill("First note");
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).toHaveURL(new RegExp(`/app/${encodeURIComponent(dt).replace(/%20/g, "(%20| )")}/[0-9a-f]{10}$`));
});

test("DocType builder refuses invalid fieldnames before saving", async ({ page }) => {
  await login(page);
  await page.goto("/app/DocType/new");
  await page.getByLabel("Name", { exact: true }).fill("Bad Names");
  await page.getByRole("tab", { name: /Fields/ }).click();
  await page.getByRole("button", { name: "Add field" }).first().click();
  await page.getByLabel("Fieldname").fill("select");
  await expect(page.getByText("'select' is a reserved SQL word")).toBeVisible();
});

test("workspace: add a chart widget to an app dashboard", async ({ page }) => {
  await login(page);
  await page.goto("/app/demo");
  await page.getByRole("button", { name: "Customize" }).click();
  await page.getByRole("button", { name: "Add widget", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Type", { exact: true }).click();
  await page.getByRole("option", { name: "Number card" }).click();
  const label = `Customers ${Date.now()}`;
  await dialog.getByLabel("Label", { exact: true }).fill(label);
  await dialog.getByLabel("DocType", { exact: true }).click();
  await page.getByRole("option", { name: "Demo Customer" }).click();
  await dialog.getByRole("button", { name: "Add" }).click();
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByText(label)).toBeVisible();
  await page.reload();
  await expect(page.getByText(label)).toBeVisible();
});

test("theme can be switched to dark", async ({ page }) => {
  await login(page);
  await page.getByRole("button", { name: "Theme" }).click();
  await page.getByRole("menuitemradio", { name: "Dark" }).click();
  await expect(page.locator("html")).toHaveClass(/dark/);
});
