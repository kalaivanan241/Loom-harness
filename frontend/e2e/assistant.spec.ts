import { expect, test } from "@playwright/test";
import { login } from "./support";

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

  // The summary, the steps folded into one line, and the changeset card.
  await expect(panel.getByTestId("assistant-text").last()).toContainText("ready for review", { timeout: 30_000 });
  await panel.getByRole("button", { name: /\d+ steps/ }).click();
  await expect(panel.getByTestId("tool-step").filter({ hasText: "Proposed a DocType: Gym Member" })).toBeVisible();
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
  await expect(panel).toBeHidden();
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

// The same conversation afterwards: in the history, searchable, opened in
// the full page with what it proposed, renamed, archived and restored.
test("the conversation is kept in the App builder's history", async ({ page }) => {
  await login(page);
  await page.getByRole("button", { name: "Open assistant" }).click();
  const panel = page.getByRole("dialog");
  await panel.getByRole("button", { name: "Conversations" }).click();
  const gym = panel.getByRole("button", { name: /^I run a small gym/ });
  await expect(gym).toBeVisible();
  await expect(panel.getByRole("listitem").filter({ has: page.getByRole("button", { name: /^I run a small gym/ }) })).toContainText("Applied");
  await panel.getByLabel("Search conversations").fill("bakery");
  await expect(panel.getByText("Nothing matches “bakery”.")).toBeVisible();
  await panel.getByLabel("Search conversations").fill("membership plans");
  await gym.click();
  await expect(panel.getByTestId("changeset-row")).toContainText("Applied");

  // The full page: the list beside the conversation.
  await panel.getByRole("button", { name: "Open in a full page" }).click();
  await expect(page).toHaveURL(/\/app\/builder\/[0-9a-f]{32}$/);
  await expect(panel).toBeHidden();
  const main = page.getByRole("region", { name: "Conversation" });
  await expect(page.getByTestId("conversation-title")).toHaveText(/^I run a small gym/);
  await expect(page.getByText(/1 changeset, 1 applied/)).toBeVisible();
  await expect(page.getByRole("separator").filter({ hasText: "Today" })).toBeVisible();
  const row = main.getByTestId("changeset-row");
  await row.click();
  await expect(main.getByTestId("changeset-status")).toHaveText("Applied");
  await main.getByRole("button", { name: "Fold the changeset" }).click();
  await expect(row).toBeVisible();

  // Rename, archive (it leaves the list), restore.
  await main.getByRole("button", { name: /^Actions for/ }).click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  await page.getByLabel("Title").fill("Gym app");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByTestId("conversation-title")).toHaveText("Gym app");
  const list = page.getByRole("complementary", { name: "Conversations" });
  await expect(list.getByRole("button", { name: /^Gym app/ })).toBeVisible();
  await main.getByRole("button", { name: /^Actions for/ }).click();
  await page.getByRole("menuitem", { name: "Archive" }).click();
  await expect(page).toHaveURL(/\/app\/builder$/);
  await expect(list.getByRole("button", { name: /^Gym app/ })).toHaveCount(0);
  await list.getByRole("button", { name: "Archived" }).click();
  await list.getByRole("button", { name: /^Gym app/ }).click();
  await main.getByRole("button", { name: /^Actions for/ }).click();
  await page.getByRole("menuitem", { name: "Restore" }).click();
  await list.getByRole("button", { name: "Archived" }).click();
  await expect(list.getByRole("button", { name: /^Gym app/ })).toBeVisible();
});
