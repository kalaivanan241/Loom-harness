import { Badge } from "@/components/ui/badge";
import type { Doc, DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { fieldLabel, isStatusField, statusTone, titleOf } from "@/lib/meta/fields";
import { formatValue } from "@/lib/meta/format";
import { cn } from "@/lib/utils";

export const TONES: Record<string, string> = {
  green: "bg-emerald-100 text-emerald-800 dark:bg-emerald-500/15 dark:text-emerald-300",
  blue: "bg-blue-100 text-blue-800 dark:bg-blue-500/15 dark:text-blue-300",
  red: "bg-red-100 text-red-800 dark:bg-red-500/15 dark:text-red-300",
  amber: "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300",
  gray: "bg-muted text-muted-foreground",
};

/** Colours for avatars and bars that aren't a status: a fixed order, picked
 * by the value, so one value always gets the same colour. */
const HUES = [
  "bg-sky-600",
  "bg-emerald-600",
  "bg-violet-600",
  "bg-amber-600",
  "bg-rose-600",
  "bg-teal-600",
  "bg-indigo-600",
  "bg-orange-600",
];

export function hueOf(value: string): string {
  let h = 0;
  for (const ch of value) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return HUES[h % HUES.length]!;
}

export function initials(value: string): string {
  const name = value.includes("@") ? value.split("@")[0]!.replace(/[._-]+/g, " ") : value;
  const words = name.split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  return ((words[0]?.[0] ?? "?") + (words[1]?.[0] ?? "")).toUpperCase();
}

export function Avatar({ value, className }: { value: string; className?: string }) {
  return (
    <span
      aria-hidden
      className={cn("flex size-6 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold text-white", hueOf(value), className)}
    >
      {initials(value)}
    </span>
  );
}

/** A value as a card shows it: status fields as a badge, the rest as text. */
export function FieldValue({ field, value }: { field: DocFieldMeta | undefined; value: unknown }) {
  if (value === null || value === undefined || value === "") return <span className="text-muted-foreground">—</span>;
  if (field && isStatusField(field)) {
    return (
      <Badge variant="secondary" className={TONES[statusTone(value)]}>
        {String(value)}
      </Badge>
    );
  }
  if (field?.fieldtype === "Select") {
    return (
      <Badge variant="outline" className="font-normal">
        {String(value)}
      </Badge>
    );
  }
  return <span className="break-words">{formatValue(value, field)}</span>;
}

/** The title and chosen fields of a record, as on a card. */
export function CardBody({ meta, doc, fields, compact }: { meta: DocTypeMeta; doc: Doc; fields: string[]; compact?: boolean }) {
  const byName = new Map(meta.fields.map((f) => [f.fieldname, f] as const));
  const shown = fields.filter((f) => f !== meta.title_field);
  return (
    <div className="min-w-0 space-y-2">
      <p className="text-sm leading-snug font-medium break-words">{titleOf(meta, doc)}</p>
      {shown.length > 0 && (
        <dl className={cn("grid gap-1.5 text-xs", compact ? "" : "gap-2")}>
          {shown.map((name) => {
            const f = byName.get(name);
            return (
              <div key={name} className="min-w-0">
                <dt className="text-muted-foreground">{f ? fieldLabel(f) : name}</dt>
                <dd className="mt-0.5">
                  <FieldValue field={f} value={doc[name]} />
                </dd>
              </div>
            );
          })}
        </dl>
      )}
    </div>
  );
}
