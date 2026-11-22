// Acceptance tests P3.1 and P3.4 in Chromium: the overdue-invoices prompt
// in Plugin Studio's builder, with the model replaying a recorded
// transcript (crates/loom_tests/fixtures/studio_overdue_transcript.json).
// It writes the plugin, recovers from a build error, tests and proposes it;
// approved in the desk, it's installed and the real scheduler runs it;
// disabled, it leaves nothing registered.
import { expect, test, type Page } from "@playwright/test";

const ADMIN = { email: "Administrator", password: process.env.LOOM_ADMIN_PASSWORD ?? "admin" };
const PROMPT =
  "Remind customers about unpaid invoices more than 30 days old: check every minute, email each customer at most once a day per invoice, and keep a record of every reminder.";

async function login(page: Page) {
  await page.goto("/login");
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password").fill(ADMIN.password);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/app/);
}

test("the overdue-invoices prompt becomes an installed plugin", async ({ page }) => {
  test.setTimeout(240_000);
  await login(page);

  // An invoice two months overdue, and one that's paid.
  const customer = await page.request.post("/api/resource/Demo Customer", { data: { customer_name: "Ann Agent", email: "ann.agent@example.com" } });
  expect(customer.ok(), await customer.text()).toBeTruthy();
  const ann = ((await customer.json()) as { data: { id: string } }).data.id;
  const old = new Date(Date.now() - 60 * 86_400_000).toISOString().slice(0, 10);
  for (const status of ["Unpaid", "Paid"]) {
    const res = await page.request.post("/api/resource/Demo Invoice", { data: { customer: ann, invoice_date: old, status } });
    expect(res.ok(), await res.text()).toBeTruthy();
  }

  await page.goto("/app/studio");
  await page.getByRole("button", { name: "New session" }).click();
  await page.getByLabel("Title").fill("Overdue reminders");
  await page.getByRole("button", { name: "Open session" }).click();
  await expect(page).toHaveURL(/\/app\/studio\/[0-9a-f]+$/, { timeout: 30_000 });
  const session = page.url().split("/").pop()!;

  // The prompt. The builder's steps stream in, the build error and its fix
  // among them, and it ends with a proposal.
  await page.getByLabel("Message to the builder").fill(PROMPT);
  await page.getByRole("button", { name: "Send" }).click();
  const chat = page.getByTestId("agent-chat");
  await expect(chat.getByTestId("agent-proposal")).toBeVisible({ timeout: 150_000 });
  await expect(chat).toContainText("Edited src/server.ts");
  await expect(chat).toContainText("for your approval");
  await expect(chat.getByTestId("agent-proposal")).toContainText("A week's dry run:");
  const files = page.getByRole("navigation", { name: "Files" });
  for (const f of ["plugin.json", "doctypes/overdue_reminder.json", "src/server.ts", "tests/remind.test.ts"]) {
    await expect(files.getByRole("button", { name: f })).toBeVisible();
  }

  // Reviewed in the desk: permissions, tests and the dry run; approved and
  // applied.
  await chat.getByRole("link", { name: /Review changeset/ }).click();
  await expect(page).toHaveURL(/\/app\/Changeset\//);
  await expect(page.getByTestId("studio-proposal")).toContainText("Proven in Plugin Studio: overdue-reminders 0.1.0");
  await expect(page.getByText("email:send").first()).toBeVisible();
  await page.getByRole("button", { name: "Run tests" }).click();
  await expect(page.getByRole("button", { name: "Approve" })).toBeEnabled({ timeout: 60_000 });
  await page.getByRole("button", { name: "Approve" }).click();
  await page.getByRole("button", { name: "Apply" }).click();
  await expect(page.getByText("Applied", { exact: true }).first()).toBeVisible({ timeout: 30_000 });

  // Installed and registered; the real scheduler runs it within a minute or
  // so, and the overdue invoice gets one reminder.
  type Detail = { state: string; here: { registrations: { kind: string; key: string }[] } | null };
  const detail = async () => (await (await page.request.get("/api/plugins/overdue-reminders")).json()) as Detail;
  await expect.poll(async () => (await detail()).here?.registrations ?? [], { timeout: 30_000 }).toContainEqual({ kind: "schedule", key: "remind" });
  const reminders = async () => {
    const res = await page.request.get(`/api/resource/OVERDUE Reminder?filters=${encodeURIComponent(JSON.stringify({ customer: ann }))}`);
    return ((await res.json()) as { data?: unknown[] }).data?.length ?? 0;
  };
  await expect.poll(reminders, { timeout: 150_000, intervals: [5_000] }).toBe(1);

  // Disabled from its page: nothing of it stays registered.
  await page.goto("/app/plugins/overdue-reminders");
  await page.getByRole("button", { name: "Disable now" }).click();
  await page.getByLabel("Reason").fill("acceptance test");
  await page.getByRole("alertdialog").getByRole("button", { name: "Disable now" }).click();
  await expect.poll(async () => (await detail()).state).toBe("disabled");
  await expect.poll(async () => (await detail()).here?.registrations ?? []).toEqual([]);

  await page.request.delete(`/api/studio/${session}`);
});
