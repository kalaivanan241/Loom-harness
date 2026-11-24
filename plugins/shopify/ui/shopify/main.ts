// The Shopify page: orders to ship and their actions, stock, and the store's
// connection. Data comes through the desk as the person using it; changes
// go through the plugin's routes. Text is only ever set with textContent,
// and nothing here submits a form or navigates the frame.
import { connect, type Loom } from "@loom/plugin-ui";
import type { Doc, Filters } from "@loom/plugin-sdk";

type Order = Doc<"SHOPIFY Order">;
type Variant = Doc<"SHOPIFY Variant">;
type Shipment = Doc<"SHOPIFY Shipment">;

interface Status {
  store: string | null;
  connected: boolean;
  webhooks: boolean;
  webhook_path: string;
  shop?: string;
  currency?: string;
  location?: { id: string; name: string };
  last_orders_sync?: string;
  last_inventory_sync?: string;
  last_error?: string | null;
  last_error_at?: string;
  orders: number;
  variants: number;
}

type Child = Node | string;

function el<K extends keyof HTMLElementTagNameMap>(tag: K, props: { className?: string; text?: string } = {}, ...children: Child[]) {
  const node = document.createElement(tag);
  if (props.className) node.className = props.className;
  if (props.text !== undefined) node.textContent = props.text;
  node.append(...children);
  return node;
}

function button(label: string, onClick: () => void, className = ""): HTMLButtonElement {
  const b = el("button", { className, text: label });
  b.type = "button";
  b.addEventListener("click", onClick);
  return b;
}

function input(label: string, type = "text", value = ""): [HTMLLabelElement, HTMLInputElement] {
  const i = el("input");
  i.type = type;
  i.value = value;
  return [el("label", {}, label, i), i];
}

function checkbox(label: string, checked = false): [HTMLLabelElement, HTMLInputElement] {
  const i = el("input");
  i.type = "checkbox";
  i.checked = checked;
  return [el("label", { className: "check" }, i, label), i];
}

function select(label: string, options: [string, string][], value = ""): [HTMLLabelElement, HTMLSelectElement] {
  const s = el("select");
  for (const [v, text] of options) {
    const o = el("option", { text });
    o.value = v;
    s.append(o);
  }
  s.value = value || options[0][0];
  return [el("label", {}, label, s), s];
}

function when(value: string | null | undefined): string {
  if (!value) return "";
  const d = new Date(value.includes("T") ? value : `${value.replace(" ", "T")}Z`);
  return Number.isNaN(d.getTime()) ? value : d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** "PARTIALLY_FULFILLED" → "Partially fulfilled". */
function label(status: string | null | undefined): string {
  const s = String(status ?? "").toLowerCase().replace(/_/g, " ");
  return s ? s[0].toUpperCase() + s.slice(1) : "";
}

const ORDER_FILTERS: Record<string, Filters<"SHOPIFY Order">> = {
  to_ship: [["status", "=", "open"], ["unfulfilled_count", ">", 0]],
  unpaid: [["status", "=", "open"], ["financial_status", "in", ["PENDING", "AUTHORIZED", "PARTIALLY_PAID"]]],
  open: [["status", "=", "open"]],
  all: [],
  cancelled: [["status", "=", "cancelled"]],
};

const CANCEL_REASONS: [string, string][] = [
  ["CUSTOMER", "The customer asked"],
  ["INVENTORY", "Out of stock"],
  ["DECLINED", "Payment declined"],
  ["FRAUD", "Fraud"],
  ["STAFF", "Staff error"],
  ["OTHER", "Other"],
];

const STOCK_REASONS: [string, string][] = [
  ["received", "Received"],
  ["correction", "Correction"],
  ["cycle_count_available", "Stock count"],
  ["damaged", "Damaged"],
  ["shrinkage", "Shrinkage"],
  ["restock", "Restock"],
  ["other", "Other"],
];

async function start(loom: Loom) {
  const say = (e: unknown) => loom.toast(e instanceof Error ? e.message : String(e), { kind: "error" });

  /** Run a route, then refresh; buttons stay disabled while it runs. */
  async function act(b: HTMLButtonElement, path: string, body: unknown, done: string, after: () => Promise<void>) {
    b.disabled = true;
    try {
      await loom.api.post(path, body);
      loom.toast(done, { kind: "success" });
      await after();
    } catch (e) {
      say(e);
    } finally {
      b.disabled = false;
    }
  }

  // ---- Tabs ----

  const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-tab]"));
  const loaders: Record<string, () => Promise<void>> = {};
  function show(name: string) {
    for (const t of tabs) {
      const on = t.dataset.tab === name;
      t.setAttribute("aria-selected", String(on));
      document.getElementById(t.dataset.tab!)!.hidden = !on;
    }
    void loaders[name]?.().catch(say);
  }
  for (const t of tabs) t.addEventListener("click", () => show(t.dataset.tab!));

  // ---- Orders ----

  const orderList = document.getElementById("order-list")!;
  const orderPane = document.getElementById("order")!;
  const orderSearch = document.getElementById("order-search") as HTMLInputElement;
  const orderFilter = document.getElementById("order-filter") as HTMLSelectElement;
  let selected: string | null = null;

  async function loadOrders() {
    const filters = [...(ORDER_FILTERS[orderFilter.value] as [keyof Order & string, "=", unknown][])];
    const q = orderSearch.value.trim().replace(/^#/, "");
    let rows: Order[];
    if (q) {
      // Matches on the number, the customer or the email.
      const found = new Map<string, Order>();
      for (const field of ["order_number", "customer_name", "email"] as const) {
        const like: [keyof Order & string, "like", string] = [field, "like", `%${q}%`];
        for (const o of await loom.docs.list("SHOPIFY Order", { filters: [...filters, like] as Filters<"SHOPIFY Order">, orderBy: "ordered_at desc", limit: 50 })) {
          found.set(o.id, o);
        }
      }
      rows = [...found.values()].sort((a, b) => String(b.ordered_at).localeCompare(String(a.ordered_at)));
    } else {
      rows = await loom.docs.list("SHOPIFY Order", { filters: filters as Filters<"SHOPIFY Order">, orderBy: "ordered_at desc", limit: 100 });
    }
    orderList.replaceChildren(
      ...rows.map((o) => {
        const b = el(
          "button",
          {},
          el("span", { className: "row" }, el("strong", { text: o.order_number ?? "" }), el("span", { className: "small muted", text: when(o.ordered_at) })),
          el("span", { className: "row" }, el("span", { text: o.customer_name || o.email || "" }), el("span", { text: `${o.total ?? ""} ${o.currency ?? ""}` })),
          el("span", { className: "badges" }, ...orderBadges(o)),
        );
        b.type = "button";
        if (o.id === selected) b.setAttribute("aria-current", "true");
        b.addEventListener("click", () => {
          selected = o.id;
          void loadOrders();
          void loadOrder().catch(say);
        });
        return el("li", {}, b);
      }),
    );
    if (rows.length === 0) orderList.replaceChildren(el("li", { className: "empty", text: q ? "No orders match." : "No orders here." }));
  }

  function orderBadges(o: Order): HTMLElement[] {
    const out = [el("span", { className: "badge", text: label(o.fulfillment_status) })];
    if (o.financial_status) {
      const unpaid = ["PENDING", "AUTHORIZED", "PARTIALLY_PAID"].includes(o.financial_status);
      out.push(el("span", { className: unpaid ? "badge warn" : "badge", text: label(o.financial_status) }));
    }
    if (o.status !== "open") out.push(el("span", { className: o.status === "cancelled" ? "badge warn" : "badge", text: label(o.status) }));
    return out;
  }

  async function loadOrder() {
    if (!selected) return;
    const o = await loom.docs.get("SHOPIFY Order", selected);
    if (!o) {
      orderPane.replaceChildren(el("p", { className: "empty", text: "This order is gone." }));
      return;
    }
    const shipments: Shipment[] = await loom.docs.list("SHOPIFY Shipment", { filters: { shopify_order: o.id }, orderBy: "shipped_at desc", limit: 20 });
    const refresh = async () => {
      await loadOrders();
      await loadOrder();
    };
    const path = (a: string) => `/orders/${encodeURIComponent(o.id)}/${a}`;
    const forms = el("div");

    const actions = el("div", { className: "actions" });
    if (o.status === "open" && (o.unfulfilled_count ?? 0) > 0) {
      actions.append(button("Ship…", () => forms.replaceChildren(shipForm()), "primary"));
    }
    if (o.status !== "cancelled" && ["PENDING", "AUTHORIZED", "PARTIALLY_PAID"].includes(o.financial_status ?? "")) {
      const b = button("Mark as paid", () => void act(b, path("mark-paid"), {}, `${o.order_number} is marked as paid`, refresh));
      actions.append(b);
    }
    if (o.status === "open") {
      const b = button("Close", () => void act(b, path("close"), {}, `${o.order_number} is closed`, refresh));
      actions.append(b);
    }
    if (o.status === "closed") {
      const b = button("Reopen", () => void act(b, path("open"), {}, `${o.order_number} is open again`, refresh));
      actions.append(b);
    }
    actions.append(button("Note and tags…", () => forms.replaceChildren(noteForm())));
    if (o.status !== "cancelled" && o.status !== "deleted") {
      actions.append(button("Cancel order…", () => forms.replaceChildren(cancelForm()), "danger"));
    }

    function shipForm() {
      const [companyL, company] = input("Carrier");
      const [numberL, number] = input("Tracking number");
      const [urlL, url] = input("Tracking link (optional)", "url");
      const [notifyL, notify] = checkbox("Email the customer", true);
      const go = button(
        `Ship ${o!.unfulfilled_count} item${o!.unfulfilled_count === 1 ? "" : "s"}`,
        () =>
          void act(
            go,
            path("fulfill"),
            { tracking_company: company.value, tracking_number: number.value, tracking_url: url.value, notify_customer: notify.checked },
            `${o!.order_number} is shipped`,
            refresh,
          ),
        "primary",
      );
      return el("div", { className: "box" }, el("div", { className: "grid2" }, companyL, numberL), urlL, notifyL, el("div", { className: "actions" }, go, button("Cancel", () => forms.replaceChildren())));
    }

    function noteForm() {
      const note = el("textarea");
      note.rows = 3;
      note.value = o!.note ?? "";
      const [tagsL, tags] = input("Tags, separated by commas", "text", o!.tags ?? "");
      const save = button("Save", () => void act(save, path("note"), { note: note.value, tags: tags.value }, "Saved in Shopify", refresh), "primary");
      return el("div", { className: "box" }, el("label", {}, "Note", note), tagsL, el("div", { className: "actions" }, save, button("Cancel", () => forms.replaceChildren())));
    }

    function cancelForm() {
      const [reasonL, reason] = select("Reason", CANCEL_REASONS);
      const [restockL, restock] = checkbox("Put the items back in stock", true);
      const [refundL, refund] = checkbox("Refund the payment");
      const [notifyL, notify] = checkbox("Email the customer");
      const [noteL, note] = input("Staff note (optional)");
      const go = button(
        `Cancel ${o!.order_number}`,
        () =>
          void act(
            go,
            path("cancel"),
            { reason: reason.value, restock: restock.checked, refund: refund.checked, notify_customer: notify.checked, staff_note: note.value },
            `Shopify is cancelling ${o!.order_number}`,
            refresh,
          ),
        "danger",
      );
      return el("div", { className: "box" }, reasonL, restockL, refundL, notifyL, noteL, el("div", { className: "actions" }, go, button("Keep the order", () => forms.replaceChildren())));
    }

    const lines = el(
      "table",
      {},
      el("thead", {}, el("tr", {}, el("th", { text: "Item" }), el("th", { text: "SKU" }), el("th", { className: "num", text: "Qty" }), el("th", { className: "num", text: "To ship" }), el("th", { className: "num", text: "Price" }))),
      el(
        "tbody",
        {},
        ...(o.lines ?? []).map((l) =>
          el("tr", {}, el("td", { text: l.title ?? "" }), el("td", { text: l.sku ?? "" }), el("td", { className: "num", text: String(l.quantity ?? 0) }), el("td", { className: "num", text: String(l.unfulfilled ?? 0) }), el("td", { className: "num", text: String(l.price ?? "") })),
        ),
      ),
    );

    const shipList = el(
      "ul",
      {},
      ...shipments.map((s) => {
        const sForms = el("div");
        const spath = (a: string) => `/shipments/${encodeURIComponent(s.id)}/${a}`;
        const parts: Child[] = [
          el("span", { className: "row" }, el("span", { text: [s.tracking_company, s.tracking_number].filter(Boolean).join(" · ") || "No tracking yet" }), el("span", { className: "badge", text: label(s.status) })),
          el("span", { className: "small muted", text: when(s.shipped_at) }),
        ];
        if (s.status !== "CANCELLED") {
          const edit = button("Tracking…", () => {
            const [companyL, company] = input("Carrier", "text", s.tracking_company ?? "");
            const [numberL, number] = input("Tracking number", "text", s.tracking_number ?? "");
            const [urlL, url] = input("Tracking link", "url", s.tracking_url ?? "");
            const [notifyL, notify] = checkbox("Email the customer");
            const save = button(
              "Save",
              () =>
                void act(save, spath("tracking"), { tracking_company: company.value, tracking_number: number.value, tracking_url: url.value, notify_customer: notify.checked }, "Tracking updated", refresh),
              "primary",
            );
            sForms.replaceChildren(el("div", { className: "box" }, el("div", { className: "grid2" }, companyL, numberL), urlL, notifyL, el("div", { className: "actions" }, save, button("Cancel", () => sForms.replaceChildren()))));
          });
          const cancel = button("Cancel shipment", () => void act(cancel, spath("cancel"), {}, "Shipment cancelled", refresh), "danger");
          parts.push(el("div", { className: "actions" }, edit, cancel), sForms);
        }
        return el("li", { className: "box" }, ...parts);
      }),
    );

    orderPane.replaceChildren(
      el("div", { className: "head" }, el("h2", { text: o.order_number ?? "" }), el("span", { className: "badges" }, ...orderBadges(o))),
      el("p", { className: "muted", text: `${when(o.ordered_at)} · ${o.total ?? ""} ${o.currency ?? ""}${o.cancel_reason ? ` · cancelled: ${label(o.cancel_reason)}` : ""}` }),
      actions,
      forms,
      el("h3", { text: "Customer" }),
      el("p", { text: [o.customer_name, o.email, o.phone].filter(Boolean).join(" · ") || "No customer" }),
      ...(o.shipping_address ? [el("h3", { text: "Ship to" }), el("pre", { className: "address", text: o.shipping_address })] : []),
      el("h3", { text: "Items" }),
      lines,
      el("h3", { text: "Shipments" }),
      shipments.length ? shipList : el("p", { className: "muted", text: "Not shipped yet." }),
      ...(o.note || o.tags ? [el("h3", { text: "Note and tags" }), el("p", { text: [o.note, o.tags && `Tags: ${o.tags}`].filter(Boolean).join("\n") })] : []),
    );
  }

  orderFilter.addEventListener("change", () => void loadOrders().catch(say));
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  orderSearch.addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => void loadOrders().catch(say), 250);
  });
  loaders.orders = loadOrders;

  // ---- Inventory ----

  const stock = document.getElementById("stock")!;
  const stockSearch = document.getElementById("stock-search") as HTMLInputElement;
  const lowOnly = document.getElementById("low-only") as HTMLInputElement;
  stockSearch.value = loom.context.query.q ?? "";

  async function loadStock() {
    const base: [keyof Variant & string, "=" | "!=" | "like", unknown][] = [["product_status", "!=", "DELETED"]];
    if (lowOnly.checked) base.push(["low_stock", "=", 1]);
    const q = stockSearch.value.trim();
    const found = new Map<string, Variant>();
    for (const field of q ? (["title", "sku", "barcode"] as const) : ([null] as const)) {
      const filters = field ? [...base, [field, "like", `%${q}%`] as [keyof Variant & string, "like", string]] : base;
      for (const v of await loom.docs.list("SHOPIFY Variant", { filters: filters as Filters<"SHOPIFY Variant">, orderBy: lowOnly.checked ? "available asc" : "title asc", limit: 200 })) {
        found.set(v.id, v);
      }
    }
    const rows = [...found.values()];
    stock.replaceChildren(...rows.map(stockRow));
    if (rows.length === 0) {
      const td = el("td", { className: "empty", text: q || lowOnly.checked ? "Nothing matches." : "No products yet: sync the store from the Store tab." });
      td.colSpan = 6;
      stock.replaceChildren(el("tr", {}, td));
    }
  }

  function stockRow(v: Variant): HTMLTableRowElement {
    const cell = el("td");
    const available = el("td", { className: "num" }, el("span", { text: String(v.available ?? 0) }));
    if (v.low_stock) available.append(" ", el("span", { className: "badge warn", text: "Low" }));
    const row = el("tr", {}, el("td", { text: v.title ?? "" }), el("td", { text: v.sku ?? "" }), available, el("td", { className: "num", text: String(v.on_hand ?? 0) }), el("td", { className: "num", text: String(v.committed ?? 0) }), cell);
    if (!v.tracked) {
      cell.append(el("span", { className: "small muted", text: "Not tracked" }));
      return row;
    }
    cell.append(
      button("Change…", () => {
        const [modeL, mode] = select("", [["adjust", "Adjust by"], ["set", "Set available to"]]);
        const [amountL, amount] = input("", "number");
        amount.setAttribute("aria-label", "Amount");
        mode.setAttribute("aria-label", "Change");
        const [reasonL, reason] = select("Reason", STOCK_REASONS);
        const save = button(
          "Save",
          () => {
            if (amount.value === "") return say("Enter a number");
            const n = Number(amount.value);
            const [path, body] =
              mode.value === "set" ? [`/variants/${encodeURIComponent(v.id)}/set`, { available: n }] : [`/variants/${encodeURIComponent(v.id)}/adjust`, { delta: n, reason: reason.value }];
            void act(save, path, body, `${v.title}: stock updated in Shopify`, loadStock);
          },
          "primary",
        );
        mode.addEventListener("change", () => (reasonL.hidden = mode.value === "set"));
        cell.replaceChildren(el("div", { className: "box" }, el("div", { className: "grid2" }, modeL, amountL), reasonL, el("div", { className: "actions" }, save, button("Cancel", () => void loadStock()))));
        amount.focus();
      }),
    );
    return row;
  }

  stockSearch.addEventListener("input", () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => void loadStock().catch(say), 250);
  });
  lowOnly.addEventListener("change", () => void loadStock().catch(say));
  loaders.inventory = loadStock;

  // ---- Store ----

  const storePane = document.getElementById("store")!;
  async function loadStore() {
    const s = await loom.api.get<Status>("/status");
    document.getElementById("shop")!.textContent = s.shop ? `Shopify · ${s.shop}` : "Shopify";
    const sync = (what: string, full: boolean, b: HTMLButtonElement) =>
      void act(b, "/sync", { what, full }, full ? "A full sync has started" : "Syncing now", loadStore);
    const now = button("Sync now", () => sync("all", false, now), "primary");
    const full = button("Sync everything again", () => sync("all", true, full));
    if (!s.connected) now.disabled = full.disabled = true;

    const facts = el(
      "dl",
      {},
      el("dt", { text: "Store" }),
      el("dd", { text: s.store ?? "Not set" }),
      el("dt", { text: "Stock location" }),
      el("dd", { text: s.location?.name ?? "The store's primary location" }),
      el("dt", { text: "Orders" }),
      el("dd", { text: `${s.orders.toLocaleString()} · last synced ${when(s.last_orders_sync) || "never"}` }),
      el("dt", { text: "Products" }),
      el("dd", { text: `${s.variants.toLocaleString()} variants · last synced ${when(s.last_inventory_sync) || "never"}` }),
      el("dt", { text: "Webhooks" }),
      el("dd", {}, s.webhooks ? "Signed with your app's secret, sent to " : "Not set up: changes arrive with the next sync instead. Send them to ", el("code", { text: s.webhook_path }), " on this site."),
    );
    const parts: Child[] = [el("h2", { text: s.shop ?? "Your Shopify store" }), facts];
    if (s.last_error) parts.push(el("p", { className: "error", text: `Last problem (${when(s.last_error_at)}): ${s.last_error}` }));
    if (!s.connected) {
      parts.push(
        el(
          "p",
          { className: "muted" },
          "To connect, a System Manager sets the store's address in this plugin's Settings, and its Admin API access token (or the app's Client ID and client secret) under Secrets, on the plugin's page in Plugins.",
        ),
      );
    }
    parts.push(el("div", { className: "actions" }, now, full));
    storePane.replaceChildren(el("div", { className: "store" }, ...parts));
  }
  loaders.store = loadStore;

  const first = loom.context.query.tab;
  show(first === "inventory" || first === "store" ? first : "orders");
  void loadStore().catch(() => undefined);
}

void connect().then(start);
