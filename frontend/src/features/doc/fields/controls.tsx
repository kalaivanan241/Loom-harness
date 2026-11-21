import { useState } from "react";
import { Paperclip, X } from "lucide-react";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api/resource";
import { errorMessage } from "@/lib/api/client";
import { selectOptions } from "@/lib/meta/fields";
import { cn } from "@/lib/utils";
import { LinkControl } from "./link-control";
import { registerFieldControl } from "./registry";
import type { ControlProps } from "./types";

const str = (v: unknown) => (v === null || v === undefined ? "" : String(v));

function TextControl({ id, value, onChange, onBlur, readOnly, invalid, field, compact }: ControlProps) {
  return (
    <Input
      id={id}
      value={str(value)}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      maxLength={field.length ?? undefined}
      type={field.fieldtype === "Password" ? "password" : "text"}
      autoComplete={field.fieldtype === "Password" ? "new-password" : undefined}
      className={cn(compact && "h-8 border-transparent shadow-none focus-visible:border-ring")}
    />
  );
}

function LongTextControl({ id, value, onChange, onBlur, readOnly, invalid, field, compact }: ControlProps) {
  const mono = field.fieldtype === "Code" || field.fieldtype === "JSON";
  const text = field.fieldtype === "JSON" && value !== null && typeof value === "object" ? JSON.stringify(value, null, 2) : str(value);
  return (
    <Textarea
      id={id}
      value={text}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      rows={compact ? 1 : field.fieldtype === "SmallText" ? 2 : 4}
      className={cn(mono && "font-mono text-xs", compact && "min-h-8")}
    />
  );
}

function IntControl({ id, value, onChange, onBlur, readOnly, invalid, compact }: ControlProps) {
  return (
    <Input
      id={id}
      inputMode="numeric"
      value={str(value)}
      onChange={(e) => {
        const v = e.target.value.trim();
        onChange(v === "" ? null : /^-?\d+$/.test(v) ? Number(v) : v);
      }}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      className={cn("text-right tabular-nums", compact && "h-8 border-transparent shadow-none")}
    />
  );
}

function FloatControl({ id, value, onChange, onBlur, readOnly, invalid, compact }: ControlProps) {
  return (
    <Input
      id={id}
      inputMode="decimal"
      value={str(value)}
      onChange={(e) => {
        const v = e.target.value.trim();
        onChange(v === "" ? null : Number.isNaN(Number(v)) ? v : Number(v));
      }}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      className={cn("text-right tabular-nums", compact && "h-8 border-transparent shadow-none")}
    />
  );
}

/** Currency stays a decimal string end to end; the server rounds it. */
function CurrencyControl({ id, value, onChange, onBlur, readOnly, invalid, compact }: ControlProps) {
  return (
    <Input
      id={id}
      inputMode="decimal"
      value={str(value)}
      onChange={(e) => onChange(e.target.value.trim() === "" ? null : e.target.value.trim())}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      className={cn("text-right tabular-nums", compact && "h-8 border-transparent shadow-none")}
    />
  );
}

function CheckControl({ id, value, onChange, readOnly, field, compact }: ControlProps) {
  const checked = value === true || value === 1 || value === "1" || value === "true";
  return (
    <div className={cn("flex items-center gap-2", compact ? "h-8 justify-center" : "h-9")}>
      <Checkbox id={id} checked={checked} disabled={readOnly} onCheckedChange={(c) => onChange(c === true)} aria-label={field.label ?? field.fieldname} />
    </div>
  );
}

function SelectControl({ id, value, onChange, readOnly, invalid, field, compact }: ControlProps) {
  const options = selectOptions(field);
  const NONE = "__none__";
  return (
    <Select value={str(value) || NONE} onValueChange={(v) => onChange(v === NONE ? null : v)} disabled={readOnly}>
      <SelectTrigger id={id} aria-invalid={invalid || undefined} className={cn("w-full", compact && "h-8 border-transparent shadow-none")}>
        <SelectValue placeholder="Select…" />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={NONE}>
          <span className="text-muted-foreground">—</span>
        </SelectItem>
        {options.map((o) => (
          <SelectItem key={o} value={o}>
            {o}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function DateControl({ id, value, onChange, onBlur, readOnly, invalid, field, compact }: ControlProps) {
  const type = field.fieldtype === "Date" ? "date" : field.fieldtype === "Time" ? "time" : "datetime-local";
  let v = str(value);
  if (type === "datetime-local") v = v.replace(" ", "T").slice(0, 16);
  if (type === "time") v = v.slice(0, 8);
  return (
    <Input
      id={id}
      type={type}
      value={v}
      onChange={(e) => onChange(e.target.value || null)}
      onBlur={onBlur}
      disabled={readOnly}
      aria-invalid={invalid || undefined}
      className={cn(compact && "h-8 border-transparent shadow-none")}
    />
  );
}

function ColorControl({ id, value, onChange, readOnly, compact }: ControlProps) {
  return (
    <div className="flex items-center gap-2">
      <input
        type="color"
        aria-label="Pick a colour"
        value={str(value) || "#000000"}
        onChange={(e) => onChange(e.target.value)}
        disabled={readOnly}
        className="h-9 w-10 cursor-pointer rounded-md border bg-transparent p-1"
      />
      <Input id={id} value={str(value)} onChange={(e) => onChange(e.target.value)} disabled={readOnly} className={cn(compact && "h-8")} />
    </div>
  );
}

function AttachControl({ id, value, onChange, readOnly, field }: ControlProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const url = str(value);
  const isImage = field.fieldtype === "AttachImage";

  async function upload(file: File) {
    setBusy(true);
    setError("");
    try {
      const res = await api.upload(file);
      onChange(res.file_url);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-2">
      {url ? (
        <div className="flex items-center gap-2 rounded-md border px-3 py-2 text-sm">
          {isImage ? <img src={url} alt="" className="h-10 w-10 rounded object-cover" /> : <Paperclip className="size-4" />}
          <a href={url} target="_blank" rel="noreferrer" className="truncate text-primary underline-offset-4 hover:underline">
            {url.split("/").pop()}
          </a>
          {!readOnly && (
            <Button type="button" variant="ghost" size="icon" className="ml-auto size-7" onClick={() => onChange(null)} aria-label="Remove file">
              <X className="size-4" />
            </Button>
          )}
        </div>
      ) : (
        !readOnly && (
          <Input
            id={id}
            type="file"
            accept={isImage ? "image/*" : undefined}
            disabled={busy}
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) void upload(f);
            }}
          />
        )
      )}
      {busy && <p className="text-xs text-muted-foreground">Uploading…</p>}
      {error && <p className="text-xs text-destructive">{error}</p>}
    </div>
  );
}

registerFieldControl("Data", TextControl);
registerFieldControl("Password", TextControl);
registerFieldControl("DynamicLink", TextControl);
for (const t of ["Text", "SmallText", "LongText", "Code", "TextEditor", "HTMLEditor", "JSON", "Geolocation"]) {
  registerFieldControl(t, LongTextControl);
}
registerFieldControl("Int", IntControl);
registerFieldControl("Float", FloatControl);
registerFieldControl("Percent", FloatControl);
registerFieldControl("Currency", CurrencyControl);
registerFieldControl("Check", CheckControl);
registerFieldControl("Select", SelectControl);
registerFieldControl("Date", DateControl);
registerFieldControl("Datetime", DateControl);
registerFieldControl("Time", DateControl);
registerFieldControl("Color", ColorControl);
registerFieldControl("Attach", AttachControl);
registerFieldControl("AttachImage", AttachControl);
registerFieldControl("Link", LinkControl);
