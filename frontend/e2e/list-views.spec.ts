// A DocType's list views, in Chromium: a shared board made from the ＋
// menu, cards moved between columns (menu and drag), a gallery and a
// timeline, another person seeing the shared view but not changing it,
// editing and deleting views.
import { expect, test, type Page } from "@playwright/test";
import { create, login, unique, user } from "./support";

const SINK = "Demo Kitchen Sink";

async function newView(page: Page, kind: string, name: string, opts: { share?: boolean } = {}) {
  await page.getByRole("button", { name: "New view" }).click();
  await page.getByRole("menuitem", { name: new RegExp(`^${kind}`) }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill(name);
  return {
    dialog,
    create: async () => {
      if (opts.share) await dialog.getByText("Share with everyone").click();
      await dialog.getByRole("button", { name: "Create view" }).click();
      await expect(page.getByText(`Made the view “${name}”`)).toBeVisible();
      await expect(page.getByRole("tab", { name, selected: true })).toBeVisible();
    },
  };
}

test("boards, galleries and timelines, shared and personal", async ({ page, browser }) => {
  test.setTimeout(90_000);
  await login(page);
  const tag = unique("Views");
  const today = new Date().toISOString().slice(0, 10);
  const later = new Date(Date.now() + 5 * 86_400_000).toISOString().slice(0, 10);
  const a = await create(page.request, SINK, { title: `${tag} A`, priority: "Low", due_date: today, starts_at: `${today} 09:00:00` });
  await create(page.request, SINK, { title: `${tag} B`, priority: "High", starts_at: `${today} 10:00:00`, due_date: later });
  await create(page.request, SINK, { title: `${tag} C`, priority: "High" });

  // The list narrowed to these three; a new board keeps that filter.
  const filters = encodeURIComponent(JSON.stringify([["title", "like", `%${tag}%`]]));
  await page.goto(`/app/${encodeURIComponent(SINK)}?filters=${filters}`);
  const board = await newView(page, "Board", `${tag} board`, { share: true });
  await expect(board.dialog.getByLabel("Columns by")).toContainText("Priority");
  await board.create();
  await expect(page).toHaveURL(/[?&]view=[0-9a-f]{32}/);

  const column = (name: string) => page.getByRole("listitem", { name, exact: true });
  await expect(column("Low").getByTestId("board-card")).toHaveText(new RegExp(`${tag} A`));
  await expect(column("High").getByTestId("board-card")).toHaveCount(2);

  // Move a card from its menu: the record changes.
  const cardA = column("Low").getByTestId("board-card");
  await cardA.hover();
  await cardA.getByRole("button", { name: `Move ${a}` }).click();
  await page.getByRole("menuitem", { name: "High" }).click();
  await expect(column("High").getByTestId("board-card")).toHaveCount(3);
  await expect
    .poll(async () => ((await (await page.request.get(`/api/resource/${SINK}/${a}`)).json()) as { data: { priority: string } }).data.priority)
    .toBe("High");
  // And by dragging it back.
  await column("High").getByTestId("board-card").filter({ hasText: `${tag} A` }).dragTo(column("Low"));
  await expect(column("Low").getByTestId("board-card")).toHaveText(new RegExp(`${tag} A`));
  await expect
    .poll(async () => ((await (await page.request.get(`/api/resource/${SINK}/${a}`)).json()) as { data: { priority: string } }).data.priority)
    .toBe("Low");

  // A gallery and a timeline, kept to oneself.
  const gallery = await newView(page, "Gallery", `${tag} gallery`);
  await gallery.create();
  await expect(page.getByTestId("gallery-card")).toHaveCount(3);
  const timeline = await newView(page, "Timeline", `${tag} timeline`);
  await expect(timeline.dialog.getByLabel("Starts on")).toContainText("Starts at");
  await expect(timeline.dialog.getByLabel("Ends on")).toContainText("Due date");
  await timeline.create();
  await expect(page.getByTestId("timeline-bar")).toHaveCount(2);
  await expect(page.getByText("1 record has no Starts at, so it isn't shown")).toBeVisible();
  await page.getByTestId("timeline-bar").first().click();
  await expect(page).toHaveURL(new RegExp(`/app/Demo%20Kitchen%20Sink/${a}$`));

  // Someone else sees the shared board, not the personal views, and can't change it.
  const clerkPage = await browser.newPage();
  await user(page.request, "views-clerk@parity.test", ["Demo Clerk"]);
  await login(clerkPage, "views-clerk@parity.test", "parity-pass-1");
  await clerkPage.goto(`/app/${encodeURIComponent(SINK)}`);
  const tabs = clerkPage.getByRole("tablist", { name: "Views" });
  await expect(tabs.getByRole("tab", { name: `${tag} board` })).toBeVisible();
  await expect(tabs.getByRole("tab", { name: `${tag} gallery` })).toHaveCount(0);
  await tabs.getByRole("button", { name: `Options for ${tag} board` }).click();
  await expect(clerkPage.getByRole("menuitem", { name: "Duplicate as my own…" })).toBeVisible();
  await expect(clerkPage.getByRole("menuitem", { name: "Edit view…" })).toHaveCount(0);
  await clerkPage.close();

  // Edit the board: rename it; then delete the views.
  await page.goto(`/app/${encodeURIComponent(SINK)}`);
  const views = page.getByRole("tablist", { name: "Views" });
  await views.getByRole("button", { name: `Options for ${tag} board` }).click();
  await page.getByRole("menuitem", { name: "Edit view…" }).click();
  await page.getByRole("dialog").getByLabel("Name", { exact: true }).fill(`${tag} priorities`);
  await page.getByRole("dialog").getByRole("button", { name: "Save" }).click();
  await expect(views.getByRole("tab", { name: `${tag} priorities` })).toBeVisible();
  for (const name of [`${tag} priorities`, `${tag} gallery`, `${tag} timeline`]) {
    await views.getByRole("button", { name: `Options for ${name}` }).click();
    await page.getByRole("menuitem", { name: "Delete view" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete view" }).click();
    await expect(views.getByRole("tab", { name })).toHaveCount(0);
  }
});
