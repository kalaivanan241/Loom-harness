/** A link a person can open from their inbox, or null. */
export function absolute(link: string | null, siteUrl: string | undefined): string | null {
  if (!link) return null;
  if (link.startsWith("https://")) return link;
  if (link.startsWith("/") && siteUrl?.startsWith("https://")) return siteUrl.replace(/\/+$/, "") + link;
  return null;
}

const ENTITIES: Record<string, string> = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };

export function escape(text: string): string {
  return text.replace(/[&<>"']/g, (c) => ENTITIES[c]);
}

export interface Rendered {
  text: string;
  html: string;
}

/** The email for a notification: plain text, and simple HTML. */
export function render(title: string, body: string | null, url: string | null): Rendered {
  const paragraphs = (body ?? "").split(/\n{2,}/).map((p) => p.trim()).filter(Boolean);
  const text = [title, ...paragraphs, url ? `Open: ${url}` : ""].filter(Boolean).join("\n\n");
  const html = [
    `<!doctype html><html><body style="font-family: system-ui, sans-serif; line-height: 1.5; color: #1f2328">`,
    `<h2 style="font-size: 18px; margin: 0 0 12px">${escape(title)}</h2>`,
    ...paragraphs.map((p) => `<p style="margin: 0 0 12px">${escape(p).replace(/\n/g, "<br>")}</p>`),
    url ? `<p><a href="${escape(url)}">Open in Loom</a></p>` : "",
    `</body></html>`,
  ].join("");
  return { text, html };
}
