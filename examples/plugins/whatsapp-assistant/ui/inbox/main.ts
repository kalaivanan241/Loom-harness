// The inbox: conversations on the left, the selected one on the right.
// Data comes through the desk, as the person using it; changes go through
// the plugin's routes. Text is only ever set with textContent.
import { connect, type Loom } from "@loom/plugin-ui";
import type { Doc } from "@loom/plugin-sdk";

type Conversation = Doc<"WA Conversation">;
type Message = Doc<"WA Message">;

const MODE_LABEL: Record<string, string> = { bot: "Assistant", human: "Person", closed: "Closed" };

function el<K extends keyof HTMLElementTagNameMap>(tag: K, props: { className?: string; text?: string } = {}, ...children: Node[]) {
  const node = document.createElement(tag);
  if (props.className) node.className = props.className;
  if (props.text !== undefined) node.textContent = props.text;
  node.append(...children);
  return node;
}

function time(value: string | null | undefined): string {
  if (!value) return "";
  const d = new Date(`${value.replace(" ", "T")}Z`);
  return Number.isNaN(d.getTime()) ? value : d.toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" });
}

function windowOpen(c: Conversation): boolean {
  return Boolean(c.window_expires_at) && Date.now() < Date.parse(`${String(c.window_expires_at).replace(" ", "T")}Z`);
}

async function start(loom: Loom) {
  const list = document.getElementById("conversations")!;
  const thread = document.getElementById("thread")!;
  const mode = document.getElementById("mode") as HTMLSelectElement;
  let selected: string | null = loom.context.query.c ?? null;

  async function loadList() {
    const filters = mode.value ? { mode: mode.value as Conversation["mode"] } : undefined;
    const rows = await loom.docs.list("WA Conversation", { filters, orderBy: "last_message_at desc", limit: 100 });
    list.replaceChildren(
      ...rows.map((c) => {
        const name = el("span", { className: "name" }, el("span", { text: c.contact_name || c.phone }));
        name.append(el("span", { className: `badge ${c.mode ?? ""}`, text: MODE_LABEL[c.mode ?? ""] ?? "" }));
        const button = el("button", {}, name, el("span", { className: "preview", text: c.last_message ?? "" }));
        button.type = "button";
        if (c.id === selected) button.setAttribute("aria-current", "true");
        button.addEventListener("click", () => {
          selected = c.id;
          void loadList();
          void loadThread();
        });
        return el("li", {}, button);
      }),
    );
    if (rows.length === 0) list.replaceChildren(el("li", { className: "empty", text: "No conversations yet." }));
  }

  async function act(path: string, body?: unknown) {
    try {
      await loom.api.post(`/conversations/${encodeURIComponent(selected ?? "")}/${path}`, body ?? {});
      await Promise.all([loadList(), loadThread()]);
    } catch (e) {
      loom.toast(e instanceof Error ? e.message : String(e), { kind: "error" });
    }
  }

  async function loadThread() {
    if (!selected) return;
    const c = await loom.docs.get("WA Conversation", selected);
    if (!c) {
      thread.replaceChildren(el("p", { className: "empty", text: "This conversation is gone." }));
      return;
    }
    const messages: Message[] = await loom.docs.list("WA Message", { filters: { conversation: c.id }, orderBy: "sent_at asc, creation asc", limit: 200 });

    const head = el("div", { className: "thread-head" }, el("span", { className: "who", text: `${c.contact_name || c.phone} · +${c.phone}` }));
    if (c.customer) {
      const link = el("button", { className: "link", text: "Customer" });
      link.type = "button";
      link.addEventListener("click", () => loom.navigate(`/app/Customer/${encodeURIComponent(c.customer!)}`));
      head.append(link);
    }
    head.append(el("span", { className: `badge ${c.mode ?? ""}`, text: MODE_LABEL[c.mode ?? ""] ?? "" }));
    if (c.needs_template) head.append(el("span", { className: "badge warn", text: "Needs a template" }));
    const actions = el("div", { className: "actions" });
    const button = (label: string, path: string) => {
      const b = el("button", { className: "act", text: label });
      b.type = "button";
      b.addEventListener("click", () => void act(path));
      actions.append(b);
    };
    if (c.mode !== "human") button("Take over", "takeover");
    if (c.mode === "human") button("Hand back to assistant", "handback");
    if (c.mode !== "closed") button("Close", "close");
    head.append(actions);
    if (c.mode === "human" && c.handoff_reason) head.append(el("span", { className: "notice", text: `Handed over: ${c.handoff_reason}` }));

    const log = el(
      "div",
      { className: "messages" },
      ...messages.map((m) => {
        const who = m.sender === "staff" ? m.sent_by ?? "Staff" : m.sender === "bot" ? "Assistant" : m.sender === "customer" ? "" : "";
        const meta = [who, time(m.sent_at), m.direction === "out" ? m.status ?? "" : ""].filter(Boolean).join(" · ");
        const bubble = el("div", { className: `msg ${m.sender === "system" ? "system" : m.direction} ${m.status === "failed" ? "failed" : ""}` }, document.createTextNode(m.body ?? ""));
        bubble.append(el("span", { className: "meta", text: m.error ? `${meta} · ${m.error}` : meta }));
        return bubble;
      }),
    );

    const composer = el("form", { className: "composer" });
    if (windowOpen(c)) {
      const text = el("textarea");
      text.placeholder = c.mode === "human" ? "Reply…" : "Reply (this takes the conversation over)…";
      text.setAttribute("aria-label", "Reply");
      const send = el("button", { className: "act primary", text: "Send" });
      send.type = "submit";
      composer.append(el("div", { className: "row" }, text, send));
      composer.addEventListener("submit", (e) => {
        e.preventDefault();
        if (text.value.trim()) void act("reply", { text: text.value });
      });
    } else {
      const template = el("input");
      template.placeholder = "Template name, e.g. order_update";
      template.setAttribute("aria-label", "Template name");
      const send = el("button", { className: "act primary", text: "Send template" });
      send.type = "submit";
      composer.append(
        el("p", { className: "notice", text: "More than 24 hours since the customer's last message: WhatsApp only allows an approved template." }),
        el("div", { className: "row" }, template, send),
      );
      composer.addEventListener("submit", (e) => {
        e.preventDefault();
        if (template.value.trim()) void act("template", { template: template.value.trim() });
      });
    }

    thread.replaceChildren(head, log, composer);
    log.scrollTop = log.scrollHeight;
  }

  mode.addEventListener("change", () => void loadList());
  // Live: the plugin says which conversation changed; read it again.
  loom.listen("inbox", (payload) => {
    void loadList();
    if ((payload as { conversation?: string } | null)?.conversation === selected) void loadThread();
  });
  await loadList();
  await loadThread();
}

void connect().then(start);
