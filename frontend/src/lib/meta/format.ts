import type { DocFieldMeta } from "@/lib/api/types";

/** Display a value in a list or read-only cell. Currency keeps its exact
 * decimal string and only adds digit grouping. */
export function formatValue(value: unknown, field?: Pick<DocFieldMeta, "fieldtype" | "precision">): string {
  if (value === null || value === undefined || value === "") return "—";
  switch (field?.fieldtype) {
    case "Check":
      return value === true || value === 1 || value === "1" || value === "true" ? "Yes" : "No";
    case "Currency":
      return groupDigits(String(value));
    case "Float":
    case "Percent": {
      const n = Number(value);
      return Number.isNaN(n) ? String(value) : n.toLocaleString();
    }
    case "Int":
      return String(value);
    case "Datetime":
      return String(value).replace("T", " ").slice(0, 19);
    case "JSON":
    case "Geolocation":
      return typeof value === "string" ? value : JSON.stringify(value);
    default:
      return typeof value === "object" ? JSON.stringify(value) : String(value);
  }
}

/** "1234567.50" → "1,234,567.50" without converting to a float. */
export function groupDigits(decimal: string): string {
  const m = /^(-?)(\d+)(\.\d+)?$/.exec(decimal.trim());
  if (!m) return decimal;
  const [, sign, int = "", frac = ""] = m;
  return `${sign}${int.replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${frac}`;
}

export function relativeTime(timestamp: string | null): string {
  if (!timestamp) return "";
  const then = new Date(timestamp.replace(" ", "T") + (timestamp.includes("Z") ? "" : "Z")).getTime();
  const diff = Math.floor((Date.now() - then) / 1000);
  if (Number.isNaN(diff)) return timestamp;
  if (diff < 60) return "just now";
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
  if (diff < 604800) return `${Math.floor(diff / 86400)}d ago`;
  return timestamp.slice(0, 10);
}
