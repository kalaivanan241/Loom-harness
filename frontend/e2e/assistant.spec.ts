import { expect, test } from "@playwright/test";

// The server runs the assistant with the replay provider and the recorded
// gym transcript (see e2e/run-local.sh), so this is deterministic.
test("build the gym app from a prompt, review, approve and apply it", async ({ page }) => {
  test.setTimeout(90_000);
  await page.goto("/login");
  await page.getByLabel("Email").fill("Administrator");
  await page.getByLabel("Password").fill(process.env.LOOM_ADMIN_PASSWORD ?? "admin");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app$/);

  await page.getByRole("button", { name: "Open assistant" }).click();
  const panel = page.getByRole("dialog");
  await panel.getByRole("button", { name: /New/ }).click();
  await panel.getByRole("button", { name: /I run a small gym/ }).click();
  await panel.getByRole("button", { name: "Send" }).click();

  // Streaming steps, then the summary and the changeset card.
  await expect(panel.getByTestId("tool-step").first()).toBeVisible({ timeout: 30_000 });
  await expect(panel.getByTestId("assistant-text").last()).toContainText("ready for review", { timeout: 30_000 });
  const card = panel.getByTestId("changeset-card");
  await expect(card).toBeVisible();
  await expect(card.getByTestId("changeset-status")).toHaveText("Draft");
  await expect(card.getByText("6 tests pass")).toBeVisible();
  await expect(card.getByText("+ submittable DocType Gym Payment")).toBeVisible();

  await card.getByRole("button", { name: "Approve" }).click();
  await expect(card.getByTestId("changeset-status")).toHaveText("Approved");
  await card.getByRole("button", { name: "Apply" }).click();
  await expect(card.getByTestId("changeset-status")).toHaveText("Applied", { timeout: 20_000 });

  await card.getByRole("link", { name: /Open gym/ }).click();
  await expect(page).toHaveURL(/\/app\/gym$/);
  await expect(page.getByRole("heading", { name: "Gym" })).toBeVisible();
  await expect(page.getByText("Active members")).toBeVisible();
  await expect(page.getByText("Revenue this month")).toBeVisible();

  // The new DocTypes work: create a plan from the workspace.
  await page.goto("/app/Gym%20Plan/new");
  await page.getByLabel("Plan").fill("Monthly");
  await page.getByLabel("Monthly fee").fill("40");
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).toHaveURL(/\/app\/Gym%20Plan\/Monthly$/);
  await expect(page.getByLabel("Monthly fee")).toHaveValue("40.00");
});
