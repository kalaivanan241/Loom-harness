// @loom/plugin-ui: see index.d.ts. Protocol (version 1): the page posts
// { type: "loom:ready" } to its parent; the desk answers once with
// { type: "loom:connect", version, context, theme } and a MessagePort.
// Requests go over the port as { id, op, ... } and are answered with
// { id, ok, data } or { id, ok: false, error: { name, message } }; the desk
// also sends { event: "theme", theme } and { event: "realtime", topic, payload }.

let handshake = null;
const waiting = [];

window.addEventListener("message", (e) => {
  if (e.source !== window.parent || handshake) return;
  const d = e.data;
  if (!d || d.type !== "loom:connect" || d.version !== 1 || !e.ports[0]) return;
  handshake = { port: e.ports[0], context: d.context, theme: d.theme };
  for (const w of waiting.splice(0)) w(handshake);
});
window.parent.postMessage({ type: "loom:ready", version: 1 }, "*");

const BASE_CSS = `
:root { color-scheme: light dark; }
html, body { margin: 0; }
body { background: var(--background); color: var(--foreground); font-family: var(--font-sans, ui-sans-serif, system-ui, sans-serif); font-size: 14px; line-height: 1.5; }
`;

function applyTheme(theme) {
  const root = document.documentElement;
  for (const [k, v] of Object.entries(theme.vars ?? {})) {
    if (/^--[a-z0-9-]+$/.test(k)) root.style.setProperty(k, String(v));
  }
  root.classList.toggle("dark", theme.mode === "dark");
  root.style.colorScheme = theme.mode;
}

class BridgeError extends Error {
  constructor(error) {
    super(error?.message ?? "the desk refused the request");
    this.name = error?.name ?? "Error";
  }
}

export function connect(options = {}) {
  const { applyTheme: apply = true, timeout = 10_000 } = options;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("no desk answered: open this page from the Loom desk")), timeout);
    const ready = (h) => {
      clearTimeout(timer);
      resolve(bridge(h, apply));
    };
    if (handshake) ready(handshake);
    else waiting.push(ready);
  });
}

function bridge({ port, context, theme }, apply) {
  let next = 1;
  const pending = new Map();
  const topics = new Map();
  const themeHandlers = new Set();
  let current = theme;
  if (apply) {
    const style = document.createElement("style");
    style.textContent = BASE_CSS;
    document.head.prepend(style);
    applyTheme(theme);
  }
  port.onmessage = (e) => {
    const m = e.data ?? {};
    if (m.event === "theme") {
      current = m.theme;
      if (apply) applyTheme(current);
      for (const h of themeHandlers) h(current);
    } else if (m.event === "realtime") {
      for (const h of topics.get(m.topic) ?? []) h(m.payload);
    } else if (pending.has(m.id)) {
      const { resolve, reject } = pending.get(m.id);
      pending.delete(m.id);
      m.ok ? resolve(m.data) : reject(new BridgeError(m.error));
    }
  };
  const request = (op, fields) =>
    new Promise((resolve, reject) => {
      const id = next++;
      pending.set(id, { resolve, reject });
      port.postMessage({ id, op, ...fields });
    });
  const call = (method, args) => request("call", { service: "docs", method, args });
  const api = (method) => (path, payload) =>
    request("api", { method, path, ...(method === "GET" ? { query: payload } : { body: payload }) });
  return {
    context,
    get theme() {
      return current;
    },
    docs: {
      get: (doctype, name) => call("get", [doctype, name]),
      list: (doctype, options) => call("list", [doctype, options ?? {}]),
      count: (doctype, filters) => call("count", filters === undefined ? [doctype] : [doctype, filters]),
      insert: (doc) => call("insert", [doc]),
      update: (doctype, name, changes) => call("update", [doctype, name, changes]),
    },
    api: { get: api("GET"), post: api("POST"), put: api("PUT"), patch: api("PATCH"), delete: api("DELETE") },
    listen(topic, handler) {
      let set = topics.get(topic);
      if (!set) {
        set = new Set();
        topics.set(topic, set);
        port.postMessage({ op: "listen", topic });
      }
      set.add(handler);
      return () => {
        set.delete(handler);
        if (set.size === 0 && topics.get(topic) === set) {
          topics.delete(topic);
          port.postMessage({ op: "unlisten", topic });
        }
      };
    },
    navigate: (href) => port.postMessage({ op: "navigate", href }),
    toast: (message, opts) => port.postMessage({ op: "toast", message: String(message), kind: opts?.kind ?? "info" }),
    onThemeChange(handler) {
      themeHandlers.add(handler);
      return () => themeHandlers.delete(handler);
    },
  };
}
