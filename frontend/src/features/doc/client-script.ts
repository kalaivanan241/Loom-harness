/**
 * Client scripts (Customize Form → Client Script, or `<doctype>.client.js`
 * in an app). They are JavaScript written by System Managers and run in the
 * page, like Frappe's client scripts, so only System Managers can save them
 * (enforced by the server).
 *
 *   loom.validate = (doc) => "message to block the save" | undefined
 *   loom.on_change = (fieldname, value, doc) => { doc.amount = ... }
 *   loom.add_button(label, (docOrRows) => {...}, { variant, view: "form" | "list" | "both" })
 */

export type Row = Record<string, unknown>;

export interface ClientButton {
  label: string;
  action: (arg: Row | Row[]) => void;
  variant: "default" | "secondary" | "outline" | "destructive";
  view: "form" | "list" | "both";
}

export interface ClientScript {
  validate?: (doc: Row) => string | undefined | void;
  onChange?: (fieldname: string, value: unknown, doc: Row) => void;
  buttons: ClientButton[];
  error?: string;
}

export function loadClientScript(source: string | null | undefined): ClientScript {
  const result: ClientScript = { buttons: [] };
  if (!source || !source.trim()) return result;
  const loom: Record<string, unknown> = {
    add_button(label: string, action: ClientButton["action"], options?: { variant?: string; view?: string }) {
      const variant = options?.variant === "primary" ? "default" : (options?.variant ?? "secondary");
      result.buttons.push({
        label,
        action,
        variant: (["default", "secondary", "outline", "destructive"].includes(variant) ? variant : "secondary") as ClientButton["variant"],
        view: (options?.view as ClientButton["view"]) ?? "both",
      });
    },
  };
  try {
    // Deliberate: client scripts are trusted code authored by System Managers.
    new Function("loom", source)(loom);
    if (typeof loom.validate === "function") result.validate = loom.validate as ClientScript["validate"];
    if (typeof loom.on_change === "function") result.onChange = loom.on_change as ClientScript["onChange"];
  } catch (e) {
    result.error = e instanceof Error ? e.message : String(e);
  }
  return result;
}

/** Run on_change on a copy of the document and return the fields it set. */
export function runOnChange(script: ClientScript, fieldname: string, value: unknown, doc: Row): Row {
  if (!script.onChange) return {};
  const copy: Row = { ...doc };
  try {
    script.onChange(fieldname, value, copy);
  } catch (e) {
    console.error("on_change error:", e);
    return {};
  }
  const changes: Row = {};
  for (const [k, v] of Object.entries(copy)) {
    if (k !== fieldname && v !== doc[k]) changes[k] = v;
  }
  return changes;
}
