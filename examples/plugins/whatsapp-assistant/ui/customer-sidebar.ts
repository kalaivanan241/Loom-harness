// The customer form's sidebar (ctx.ui.slot "form.sidebar"): the customer's
// latest WhatsApp conversation, with a link to the inbox. It runs in the
// desk itself, so only when a System Manager has marked the plugin trusted.

interface Props {
  doctype: string;
  name: string | null;
  isNew: boolean;
  navigate(href: string): void;
  request(path: string): Promise<unknown>;
}

interface Summary {
  id: string;
  mode: string;
  last_message: string | null;
  last_message_at: string | null;
  window_open: boolean;
  needs_template: boolean;
}

const MODE: Record<string, string> = { bot: "with the assistant", human: "with a person", closed: "closed" };

export function mount(element: HTMLElement, initial: Props) {
  let props = initial;
  let current = 0;

  async function render() {
    const run = ++current;
    element.replaceChildren();
    if (props.doctype !== "Customer" || props.isNew || !props.name) return;
    let summary: Summary | null = null;
    try {
      summary = (await props.request(`/api/p/wa/customers/${encodeURIComponent(props.name)}/conversation`)) as Summary | null;
    } catch {
      return; // no access to the inbox: show nothing
    }
    if (run !== current) return;

    const box = document.createElement("section");
    box.style.cssText = "border:1px solid var(--border);border-radius:var(--radius);padding:12px;display:grid;gap:6px;font-size:13px";
    const title = document.createElement("strong");
    title.textContent = "WhatsApp";
    box.append(title);
    const line = (text: string, muted = false) => {
      const p = document.createElement("p");
      p.style.margin = "0";
      if (muted) p.style.color = "var(--muted-foreground)";
      p.textContent = text;
      box.append(p);
    };
    if (!summary) {
      line("No conversation yet.", true);
    } else {
      line(`Conversation ${MODE[summary.mode] ?? summary.mode}`);
      if (summary.last_message) line(`“${summary.last_message}”`, true);
      line(summary.window_open ? "You can reply now." : "Only a template message can be sent now.", true);
      const open = document.createElement("button");
      open.type = "button";
      open.textContent = "Open in inbox";
      open.style.cssText = "justify-self:start;background:none;border:0;padding:0;color:var(--primary);cursor:pointer;text-decoration:underline";
      const id = summary.id;
      open.addEventListener("click", () => props.navigate(`/app/p/wa/inbox?c=${encodeURIComponent(id)}`));
      box.append(open);
    }
    element.append(box);
  }

  void render();
  return {
    update(next: Props) {
      const changed = next.name !== props.name || next.doctype !== props.doctype;
      props = next;
      if (changed) void render();
    },
    unmount() {
      current++;
      element.replaceChildren();
    },
  };
}
