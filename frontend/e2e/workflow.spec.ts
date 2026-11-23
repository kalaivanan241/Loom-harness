// Workflow actions on the form: the server says which transitions a user
// can take, and the desk shows only those.
import { expect, test, type Browser, type Page } from "@playwright/test";
import { login, unique, user } from "./support";

const CLAIM = "/app/Demo%20Expense%20Claim";

async function as(browser: Browser, email: string, roles: string[], admin: Page): Promise<Page> {
  const who = await user(admin.request, email, roles);
  const page = await browser.newPage();
  await login(page, who.email, who.password);
  return page;
}

/** Open the Actions menu and take `action`, with an optional comment. */
async function act(page: Page, action: string, comment?: string) {
  await page.getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: action }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText(`${action} `);
  if (comment) await dialog.getByLabel("Comment (optional)").fill(comment);
  await dialog.getByRole("button", { name: action, exact: true }).click();
  await expect(dialog).toBeHidden();
}

async function newClaim(page: Page, title: string) {
  await page.goto(`${CLAIM}/new`);
  await page.getByLabel("Title").fill(title);
  await page.getByLabel("Amount").fill("42.50");
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("Demo Expense Claim created")).toBeVisible();
  await expect(page).not.toHaveURL(/\/new$/);
  return decodeURIComponent(page.url().split("/").pop() ?? "");
}

test("an approver approves; the requester never sees Approve", async ({ page, browser }) => {
  await login(page);
  const requester = await as(browser, "requester@workflow.test", ["Demo Requester"], page);
  const title = unique("Taxi");
  const id = await newClaim(requester, title);

  // A draft: the state badge, Actions instead of Submit.
  await expect(requester.getByTestId("workflow-state")).toHaveText("Draft");
  await expect(requester.getByRole("button", { name: "Submit" })).toHaveCount(0);
  await expect(requester.getByLabel("Approval")).toBeDisabled();
  // Unsaved changes have to be saved before an action.
  await requester.getByLabel("Title").fill(`${title} (edited)`);
  await expect(requester.getByRole("button", { name: "Actions" })).toBeDisabled();
  await requester.getByRole("button", { name: "Save" }).click();
  await expect(requester.getByText("Saved", { exact: true })).toBeVisible();

  await requester.getByRole("button", { name: "Actions" }).click();
  await expect(requester.getByRole("menuitem")).toHaveText(["Send for approval"]);
  await requester.keyboard.press("Escape");
  await act(requester, "Send for approval", "Receipts attached");
  await expect(requester.getByTestId("workflow-state")).toHaveText("Pending Approval");
  const entry = requester.getByTestId("workflow-entry").first();
  await expect(entry).toContainText("Draft → Pending Approval");
  await expect(entry).toContainText("Receipts attached");
  await expect(requester.getByRole("region", { name: "Activity" })).toContainText("send for approval");

  // Waiting: nothing the requester can do, and the server agrees.
  await expect(requester.getByRole("button", { name: "Actions" })).toHaveCount(0);
  const status = await (await requester.request.get(`/api/resource/Demo Expense Claim/${id}/workflow`)).json();
  expect(status.data.state).toBe("Pending Approval");
  expect(status.data.transitions).toEqual([]);
  const refused = await requester.request.post(`/api/resource/Demo Expense Claim/${id}/workflow`, { data: { action: "Approve" } });
  expect(refused.status()).toBe(403);

  // The approver approves: it confirms that this submits, then it's submitted.
  const approver = await as(browser, "approver@workflow.test", ["Demo Approver"], page);
  await approver.goto(`${CLAIM}/${id}`);
  await expect(approver.getByTestId("workflow-state")).toHaveText("Pending Approval");
  await approver.getByRole("button", { name: "Actions" }).click();
  await expect(approver.getByRole("menuitem")).toHaveText(["Approve", "Reject"]);
  await approver.getByRole("menuitem", { name: "Approve" }).click();
  await expect(approver.getByRole("dialog")).toContainText("This submits");
  // Backing out does nothing.
  await approver.getByRole("dialog").getByRole("button", { name: "Back" }).click();
  await expect(approver.getByTestId("workflow-state")).toHaveText("Pending Approval");
  await act(approver, "Approve", "Within policy");
  await expect(approver.getByTestId("workflow-state")).toHaveText("Approved");
  await expect(approver.getByLabel("Title")).toBeDisabled();
  await expect(approver.getByTestId("workflow-entry").first()).toContainText("Pending Approval → Approved");
  await expect(approver.getByTestId("workflow-entry").first()).toContainText("Within policy");
  const doc = (await (await approver.request.get(`/api/resource/Demo Expense Claim/${id}`)).json()).data;
  expect([doc.workflow_state, doc.docstatus]).toEqual(["Approved", 1]);

  // Cancelling confirms too.
  await approver.getByRole("button", { name: "Actions" }).click();
  await approver.getByRole("menuitem", { name: "Cancel" }).click();
  await expect(approver.getByRole("dialog")).toContainText("This cancels");
  await approver.getByRole("dialog").getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(approver.getByTestId("workflow-state")).toHaveText("Cancelled");

  // The requester's open form caught up (realtime) and still has no actions.
  await expect(requester.getByTestId("workflow-state")).toHaveText("Cancelled", { timeout: 10_000 });
  await expect(requester.getByRole("button", { name: "Actions" })).toHaveCount(0);
  await requester.close();
  await approver.close();
});

test("a requester who is also an approver can't approve their own claim", async ({ page, browser }) => {
  await login(page);
  const both = await as(browser, "both@workflow.test", ["Demo Requester", "Demo Approver"], page);
  const id = await newClaim(both, unique("Own claim"));
  await act(both, "Send for approval");
  await expect(both.getByTestId("workflow-state")).toHaveText("Pending Approval");

  // Approve isn't offered; Reject still is.
  await both.getByRole("button", { name: "Actions" }).click();
  await expect(both.getByRole("menuitem")).toHaveText(["Reject"]);
  await both.keyboard.press("Escape");

  // Asking the server directly is refused.
  const res = await both.request.post(`/api/resource/Demo Expense Claim/${id}/workflow`, { data: { action: "Approve" } });
  expect(res.status()).toBe(403);
  expect(await res.text()).toContain("document's creator");
  const submit = await both.request.post(`/api/resource/Demo Expense Claim/${id}/submit`);
  expect(submit.ok()).toBe(false);
  const doc = (await (await both.request.get(`/api/resource/Demo Expense Claim/${id}`)).json()).data;
  expect([doc.workflow_state, doc.docstatus]).toEqual(["Pending Approval", 0]);

  // Another approver can.
  const approver = await as(browser, "approver@workflow.test", ["Demo Approver"], page);
  await approver.goto(`${CLAIM}/${id}`);
  await act(approver, "Approve");
  await expect(approver.getByTestId("workflow-state")).toHaveText("Approved");
  await both.close();
  await approver.close();
});
