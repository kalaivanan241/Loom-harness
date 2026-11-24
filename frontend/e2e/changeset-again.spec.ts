// A rejected (or rolled-back) changeset is final, so its card offers
// "Draft again": a new draft with the same changes, to test, approve and
// apply. The old one stays as it was.
import { expect, test } from "@playwright/test";
import { login } from "./support";

test("a rejected changeset is drafted again", async ({ page }) => {
  await login(page);
  const drafted = await page.request.post("/api/plugins/catalog/email-channel/install");
  expect(drafted.ok(), await drafted.text()).toBeTruthy();
  const { changeset } = (await drafted.json()) as { changeset: string };

  await page.goto(`/app/Changeset/${changeset}`);
  const status = page.getByTestId("changeset-status");
  await expect(status).toHaveText("Draft");
  await expect(page.getByRole("button", { name: "Draft again" })).toHaveCount(0);
  await page.getByRole("button", { name: "Reject" }).click();
  await expect(status).toHaveText("Rejected");
  await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);

  await page.getByRole("button", { name: "Draft again" }).click();
  await expect(page.getByText(`has ${changeset}'s changes`)).toBeVisible();
  await expect(page).not.toHaveURL(new RegExp(`/${changeset}$`));
  await expect(status).toHaveText("Draft");
  await expect(page.getByRole("button", { name: "Run tests" })).toBeVisible();
  const again = decodeURIComponent(page.url().split("/").pop()!);

  const [old, next] = await Promise.all(
    [changeset, again].map(async (n) => ((await (await page.request.get(`/api/changeset/${n}`)).json()) as { data: { status: string; operations: unknown[] } }).data),
  );
  expect(old!.status).toBe("Rejected");
  expect(next!.operations).toEqual(old!.operations);

  // Leave nothing pending for other tests.
  expect((await page.request.post(`/api/changeset/${again}/reject`)).ok()).toBeTruthy();
});
