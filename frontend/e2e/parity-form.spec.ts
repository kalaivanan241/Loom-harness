// Parity with the Vue desk: the form. See docs/fork/FRONTEND_PARITY.md.
import { expect, test, type Page } from "@playwright/test";
import { chooseLink, create, login, unique, user } from "./support";

const SINK = "/app/Demo%20Kitchen%20Sink";
const sinkApi = (id = "") => `/api/resource/Demo Kitchen Sink${id ? `/${id}` : ""}`;

/** The id at the end of the current form's URL. */
const idOf = (page: Page) => decodeURIComponent(page.url().split("/").pop() ?? "");

test("every field type has its control, laid out in tabs and sections, and round-trips", async ({ page }) => {
  await login(page);
  const customer = await create(page.request, "Demo Customer", { customer_name: unique("Sink Co"), email: "sink@parity.test" });
  await page.goto(`${SINK}/new`);

  await page.getByLabel("Title").fill("Everything");
  await page.getByRole("combobox", { name: "Priority" }).click();
  await page.getByRole("option", { name: "High" }).click();
  await page.getByRole("checkbox", { name: "Urgent" }).click();
  await page.getByLabel("Urgent reason").fill("Board meeting");
  await chooseLink(page, "Customer", customer);
  await page.getByLabel("Code (set once)").fill("SET-1");
  await page.getByLabel("Status note").fill("Fresh");

  // Numbers section
  await page.getByLabel("Quantity").fill("7");
  await page.getByLabel("Ratio").fill("0.25");
  await page.getByLabel("Discount").fill("12.5");
  await page.getByLabel("Amount").fill("1999.99");

  // A collapsible section starts closed.
  await expect(page.getByLabel("Description")).toHaveCount(0);
  await page.getByRole("button", { name: "More" }).click();
  await page.getByLabel("Description").fill("Long text\nover two lines");
  await page.getByLabel("Snippet").fill("let x = 1;");
  await page.getByLabel("Settings").fill('{"a": 1}');

  // Another tab
  await expect(page.getByLabel("Due date")).toBeHidden();
  await page.getByRole("tab", { name: "When and where" }).click();
  await page.getByLabel("Due date").fill("2026-12-24");
  await page.getByLabel("Starts at").fill("2026-12-24T09:30");
  await page.getByLabel("Alarm").fill("07:15");
  await page.getByLabel("Colour", { exact: true }).fill("#336699");
  await expect(page.getByLabel("Pick a colour")).toHaveValue("#336699");
  await expect(page.getByLabel("Secret word")).toHaveAttribute("type", "password");
  await page.getByLabel("Secret word").fill("swordfish");
  await page.getByLabel("Attachment").setInputFiles({ name: "note.txt", mimeType: "text/plain", buffer: Buffer.from("hello") });
  await expect(page.getByRole("link", { name: /note.*\.txt/ })).toBeVisible();
  await page.getByLabel("Picture").setInputFiles({
    name: "dot.png",
    mimeType: "image/png",
    buffer: Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==", "base64"),
  });
  await expect(page.getByRole("link", { name: /dot.*\.png/ })).toBeVisible();
  await page.getByLabel("Reference type").fill("Demo Customer");
  await page.getByLabel("Reference", { exact: true }).fill(customer);

  await page.keyboard.press("Control+s");
  await expect(page.getByText("Demo Kitchen Sink created")).toBeVisible();
  await expect(page).not.toHaveURL(/\/new$/);

  const saved = (await (await page.request.get(sinkApi(idOf(page)))).json()).data;
  expect(saved).toMatchObject({
    title: "Everything",
    priority: "High",
    urgent_reason: "Board meeting",
    customer,
    customer_email: "sink@parity.test",
    code_once: "SET-1",
    qty: 7,
    due_date: "2026-12-24",
    colour: "#336699",
    ref_doctype: "Demo Customer",
    ref_name: customer,
  });
  expect(Number(saved.ratio)).toBe(0.25);
  expect(Number(saved.discount)).toBe(12.5);
  expect(String(saved.amount)).toMatch(/^1999\.99/);
  expect(saved.description).toBe("Long text\nover two lines");
  expect(String(saved.starts_at)).toContain("09:30");
  expect(String(saved.alarm)).toContain("07:15");
  expect(saved.attachment).toMatch(/\/uploads\/.*note.*\.txt$/);
  expect(saved.picture).toMatch(/\.png$/);
  expect(saved.is_urgent === 1 || saved.is_urgent === true).toBe(true);

  // Reloaded, the form shows what was stored.
  await page.reload();
  await expect(page.getByLabel("Quantity")).toHaveValue("7");
  await expect(page.getByLabel("Customer email")).toHaveValue("sink@parity.test");
  await expect(page.getByRole("combobox", { name: "Priority" })).toHaveText("High");
  await page.getByRole("tab", { name: "When and where" }).click();
  await expect(page.getByLabel("Due date")).toHaveValue("2026-12-24");
  await expect(page.getByLabel("Attachment").or(page.getByRole("link", { name: /note.*\.txt/ }))).toBeVisible();
});

test("depends_on, read_only_depends_on, set_only_once and the fetch_from preview", async ({ page }) => {
  await login(page);
  const customer = await create(page.request, "Demo Customer", { customer_name: unique("Fetch Co"), email: "fetch@parity.test" });
  await page.goto(`${SINK}/new`);

  // Shown only when Urgent is ticked.
  await expect(page.getByLabel("Urgent reason")).toHaveCount(0);
  await page.getByRole("checkbox", { name: "Urgent" }).click();
  await expect(page.getByLabel("Urgent reason")).toBeVisible();
  await page.getByRole("checkbox", { name: "Urgent" }).click();
  await expect(page.getByLabel("Urgent reason")).toHaveCount(0);

  // Read only while priority is High.
  await expect(page.getByLabel("Notes")).toBeEnabled();
  await page.getByRole("combobox", { name: "Priority" }).click();
  await page.getByRole("option", { name: "High" }).click();
  await expect(page.getByLabel("Notes")).toBeDisabled();
  await page.getByRole("combobox", { name: "Priority" }).click();
  await page.getByRole("option", { name: "Low" }).click();
  await expect(page.getByLabel("Notes")).toBeEnabled();

  // The linked customer's email shows as soon as the link is picked.
  await expect(page.getByLabel("Customer email")).toHaveValue("");
  await chooseLink(page, "Customer", customer);
  await expect(page.getByLabel("Customer email")).toHaveValue("fetch@parity.test");
  await expect(page.getByLabel("Customer email")).toBeDisabled();

  // Set once: editable on a new document, fixed after the first save.
  await page.getByLabel("Title").fill("Once");
  await page.getByLabel("Code (set once)").fill("ONCE-1");
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page.getByText("Demo Kitchen Sink created")).toBeVisible();
  await expect(page.getByLabel("Code (set once)")).toBeDisabled();
  await expect(page.getByLabel("Code (set once)")).toHaveValue("ONCE-1");
  await expect(page.getByLabel("Title")).toBeEnabled();
});

test("field-level permissions: a clerk reads the permlevel 1 field, a viewer doesn't see it", async ({ page, browser }) => {
  await login(page);
  const id = await create(page.request, "Demo Kitchen Sink", { title: "Levels", internal_note: "Only managers write this" });
  const clerk = await user(page.request, "clerk@parity.test", ["Demo Clerk"]);
  const viewer = await user(page.request, "viewer@parity.test", ["Demo Viewer"]);

  // Admin: both levels, writable.
  await page.goto(`${SINK}/${id}`);
  await expect(page.getByLabel("Internal note")).toBeEnabled();

  const asClerk = await browser.newPage();
  await login(asClerk, clerk.email, clerk.password);
  await asClerk.goto(`${SINK}/${id}`);
  await expect(asClerk.getByLabel("Title")).toBeEnabled();
  await expect(asClerk.getByLabel("Internal note")).toHaveValue("Only managers write this");
  await expect(asClerk.getByLabel("Internal note")).toBeDisabled();
  await asClerk.close();

  const asViewer = await browser.newPage();
  await login(asViewer, viewer.email, viewer.password);
  await asViewer.goto(`${SINK}/${id}`);
  await expect(asViewer.getByLabel("Title")).toBeDisabled();
  await expect(asViewer.getByLabel("Internal note")).toHaveCount(0);
  await expect(asViewer.getByRole("button", { name: "Save" })).toHaveCount(0);
  await expect(asViewer.getByRole("button", { name: "Delete" })).toHaveCount(0);
  // The server agrees: the field isn't in what the viewer can read.
  const read = (await (await asViewer.request.get(sinkApi(id))).json()).data;
  expect(read.title).toBe("Levels");
  expect(read.internal_note).toBeUndefined();
  await asViewer.close();
});

test("after submit only allow_on_submit fields stay editable", async ({ page }) => {
  await login(page);
  const id = await create(page.request, "Demo Kitchen Sink", { title: "To submit", status_note: "Draft note" });
  await page.goto(`${SINK}/${id}`);
  await page.getByRole("button", { name: "Submit" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Submit" }).click();
  await expect(page.getByTestId("docstatus")).toHaveText("Submitted");

  await expect(page.getByLabel("Title")).toBeDisabled();
  await expect(page.getByLabel("Quantity")).toBeDisabled();
  await expect(page.getByLabel("Status note")).toBeEnabled();
  await page.getByLabel("Status note").fill("Shipped");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  const saved = (await (await page.request.get(sinkApi(id))).json()).data;
  expect(saved.status_note).toBe("Shipped");
  expect(saved.docstatus).toBe(1);
});

test("client scripts: validate blocks a save, on_change sets fields, buttons on the form and the list", async ({ page }) => {
  await login(page);
  const url = "/api/customize/Demo Kitchen Sink";
  const before = ((await (await page.request.get(url)).json()).data ?? null) as Record<string, unknown> | null;
  const script = `
loom.validate = (doc) => (doc.title === "forbidden" ? "That title is not allowed" : undefined);
loom.on_change = (fieldname, value, doc) => {
  if (fieldname === "qty") doc.amount = String(Number(value) * 10);
};
loom.add_button("Shout", (doc) => { window.__shout = doc.title; }, { view: "form" });
loom.add_button("Count selected", (rows) => { window.__count = rows.length; }, { view: "list" });
`;
  const put = await page.request.put(url, { data: { overrides: before?.overrides ?? {}, client_script: script, server_script: before?.server_script ?? "" } });
  expect(put.ok(), await put.text()).toBeTruthy();
  try {
    await page.goto(`${SINK}/new`);
    await page.getByLabel("Title").fill("forbidden");
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page.getByText("That title is not allowed")).toBeVisible();
    await expect(page).toHaveURL(/\/new$/);

    await page.getByLabel("Quantity").fill("4");
    await page.getByLabel("Quantity").blur();
    await expect(page.getByLabel("Amount")).toHaveValue("40");

    await expect(page.getByRole("button", { name: "Count selected" })).toHaveCount(0);
    await page.getByLabel("Title").fill("Allowed");
    await page.getByRole("button", { name: "Shout" }).click();
    expect(await page.evaluate(() => (window as unknown as { __shout?: string }).__shout)).toBe("Allowed");
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page.getByText("Demo Kitchen Sink created")).toBeVisible();

    await page.goto(SINK);
    await expect(page.getByRole("button", { name: "Shout" })).toHaveCount(0);
    await page.locator("tbody tr").first().getByRole("checkbox").click();
    await page.getByRole("button", { name: "Count selected" }).click();
    expect(await page.evaluate(() => (window as unknown as { __count?: number }).__count)).toBe(1);
  } finally {
    await page.request.put(url, {
      data: { overrides: before?.overrides ?? {}, client_script: before?.client_script ?? "", server_script: before?.server_script ?? "" },
    });
  }
});

test("unsaved changes: leaving asks first, Ctrl+S saves, nothing to save says so", async ({ page }) => {
  await login(page);
  const id = await create(page.request, "Demo Kitchen Sink", { title: "Guarded" });
  await page.goto(`${SINK}/${id}`);
  await page.getByLabel("Title").fill("Guarded, edited");
  await expect(page.getByText("Not saved")).toBeVisible();

  // Staying keeps the edit.
  page.once("dialog", (d) => {
    expect(d.message()).toBe("You have unsaved changes. Leave this page?");
    void d.dismiss();
  });
  await page.getByRole("link", { name: "Home" }).click();
  await expect(page).toHaveURL(new RegExp(`/Demo%20Kitchen%20Sink/${id}$`));
  await expect(page.getByLabel("Title")).toHaveValue("Guarded, edited");

  await page.keyboard.press("Control+s");
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  await expect(page.getByText("Not saved")).toHaveCount(0);
  // Save is disabled with nothing to save; the shortcut says so.
  await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
  await page.keyboard.press("Control+s");
  await expect(page.getByText("No changes to save")).toBeVisible();
  // With nothing unsaved, leaving doesn't ask.
  await page.getByRole("link", { name: "Home" }).click();
  await expect(page).toHaveURL(/\/app$/);
});

test("realtime: an unedited form reloads; an edited one keeps the edits and offers Reload", async ({ page, browser }) => {
  await login(page);
  const id = await create(page.request, "Demo Kitchen Sink", { title: "Live", qty: 1 });
  await page.goto(`${SINK}/${id}`);
  await expect(page.getByLabel("Title")).toHaveValue("Live");

  const other = await browser.newPage();
  await login(other);
  const update = async (doc: Record<string, unknown>) => {
    const res = await other.request.put(sinkApi(id), { data: doc });
    expect(res.ok(), await res.text()).toBeTruthy();
  };

  await update({ title: "Live, from elsewhere" });
  await expect(page.getByLabel("Title")).toHaveValue("Live, from elsewhere", { timeout: 10_000 });
  await expect(page.getByTestId("newer-version")).toHaveCount(0);

  // With an unsaved edit, the edit stays and the newer version waits.
  await page.getByLabel("Quantity").fill("5");
  await update({ title: "Live, again" });
  await expect(page.getByTestId("newer-version")).toBeVisible({ timeout: 10_000 });
  await expect(page.getByLabel("Quantity")).toHaveValue("5");
  await expect(page.getByLabel("Title")).toHaveValue("Live, from elsewhere");

  // Saving writes only the edited field.
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  await expect(page.getByTestId("newer-version")).toHaveCount(0);
  await expect(page.getByLabel("Title")).toHaveValue("Live, again");
  await expect(page.getByLabel("Quantity")).toHaveValue("5");

  // Reload drops the edit.
  await page.getByLabel("Quantity").fill("9");
  await update({ title: "Live, third" });
  await expect(page.getByTestId("newer-version")).toBeVisible({ timeout: 10_000 });
  await page.getByTestId("newer-version").getByRole("button", { name: "Reload" }).click();
  await expect(page.getByLabel("Title")).toHaveValue("Live, third");
  await expect(page.getByLabel("Quantity")).toHaveValue("5");
  await expect(page.getByText("Not saved")).toHaveCount(0);
  await other.close();
});

test("delete asks for confirmation, then returns to the list", async ({ page }) => {
  await login(page);
  const id = await create(page.request, "Demo Kitchen Sink", { title: unique("Doomed") });
  await page.goto(`${SINK}/${id}`);
  await page.getByRole("button", { name: "Delete" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  // Backing out keeps it.
  await dialog.getByRole("button", { name: "Back" }).click();
  await expect(page).toHaveURL(new RegExp(`/${id}$`));
  await page.getByRole("button", { name: "Delete" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click();
  await expect(page.getByText(`Demo Kitchen Sink ${id} deleted`)).toBeVisible();
  await expect(page).toHaveURL(/\/app\/Demo%20Kitchen%20Sink$/);
  expect((await page.request.get(sinkApi(id))).status()).toBe(404);
});

test("child table: keyboard moves between cells, rows reorder by dragging, a row opens in its editor", async ({ page }) => {
  await login(page);
  const customer = await create(page.request, "Demo Customer", { customer_name: unique("Grid Co") });
  const id = await create(page.request, "Demo Invoice", {
    customer,
    items: ["Alpha", "Bravo", "Charlie"].map((item, i) => ({ item, qty: i + 1, rate: "1.00" })),
  });
  await page.goto(`/app/Demo%20Invoice/${id}`);
  const rows = page.locator("tbody tr");
  const cell = (r: number, c: number) => rows.nth(r).locator("td").nth(c).locator("input");
  await expect(cell(0, 2)).toHaveValue("Alpha");

  // Arrow keys move down and up a column; Alt+arrows move across a row.
  await cell(0, 2).focus();
  await page.keyboard.press("ArrowDown");
  await expect(cell(1, 2)).toBeFocused();
  await page.keyboard.press("Alt+ArrowRight");
  await expect(cell(1, 3)).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(cell(0, 3)).toBeFocused();
  await page.keyboard.press("Alt+ArrowLeft");
  await expect(cell(0, 2)).toBeFocused();
  // Enter in a text cell goes to the next row.
  await page.keyboard.press("Enter");
  await expect(cell(1, 2)).toBeFocused();

  // Drag Charlie to the top; the order is saved.
  await rows.nth(2).dragTo(rows.nth(0));
  await expect(cell(0, 2)).toHaveValue("Charlie");
  await expect(cell(1, 2)).toHaveValue("Alpha");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  const saved = (await (await page.request.get(`/api/resource/Demo Invoice/${id}`)).json()).data;
  const items = [...(saved.items as { item: string; idx: number }[])].sort((a, b) => a.idx - b.idx).map((r) => r.item);
  expect(items).toEqual(["Charlie", "Alpha", "Bravo"]);

  // The row editor shows every field of a row.
  await page.getByRole("button", { name: "Edit row 2" }).click();
  const editor = page.getByRole("dialog");
  await expect(editor).toContainText("row 2");
  await expect(editor.getByLabel("Item")).toHaveValue("Alpha");
  await page.keyboard.press("Escape");

  // Selected rows can be removed.
  await page.getByRole("checkbox", { name: "Select row 3" }).click();
  await page.getByRole("button", { name: "Delete 1" }).click();
  await expect(rows).toHaveCount(2);
});
