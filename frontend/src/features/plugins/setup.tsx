import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { clearSecret, pluginKeys, saveSettings, setSecret, type PluginDetail, type SettingsField } from "./api";

const LAYOUT = new Set(["SectionBreak", "ColumnBreak", "TabBreak"]);
const NUMBER = new Set(["Int", "Float", "Currency", "Percent"]);
const LONG = new Set(["Text", "SmallText", "LongText", "Code", "TextEditor", "HTMLEditor", "JSON"]);

/** Its settings form and secrets, when it has either. */
export function PluginSetup({ plugin }: { plugin: PluginDetail }) {
  const fields = plugin.settings_fields.filter((f) => !LAYOUT.has(f.fieldtype));
  if (fields.length === 0 && plugin.secrets.length === 0) return null;
  return (
    <div className="grid gap-4 lg:grid-cols-2">
      {/* Saved settings reset the form; a secret being typed is left alone. */}
      {fields.length > 0 && <SettingsCard key={`${plugin.version}:${JSON.stringify(plugin.settings)}`} plugin={plugin} fields={fields} />}
      {plugin.secrets.length > 0 && <SecretsCard plugin={plugin} />}
    </div>
  );
}

function initial(plugin: PluginDetail, fields: SettingsField[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const f of fields) out[f.fieldname] = plugin.settings[f.fieldname] ?? f.default ?? (f.fieldtype === "Check" ? false : "");
  return out;
}

function SettingsCard({ plugin, fields }: { plugin: PluginDetail; fields: SettingsField[] }) {
  const qc = useQueryClient();
  const [values, setValues] = useState(() => initial(plugin, fields));
  const save = useMutation({
    mutationFn: () => {
      // Empty fields are left out, so the plugin sees them as unset.
      const out: Record<string, unknown> = {};
      for (const f of fields) {
        const v = values[f.fieldname];
        if (v === "" || v === null || v === undefined) continue;
        out[f.fieldname] = NUMBER.has(f.fieldtype) ? Number(v) : v;
      }
      return saveSettings(plugin.name, out);
    },
    onSuccess: () => {
      toast.success(`${plugin.manifest.title}'s settings are saved`);
      void qc.invalidateQueries({ queryKey: pluginKeys.one(plugin.name) });
    },
    onError: (e) => toast.error(e.message),
  });
  const set = (name: string, v: unknown) => setValues((old) => ({ ...old, [name]: v }));

  return (
    <Card>
      <CardHeader>
        <CardTitle>Settings</CardTitle>
      </CardHeader>
      <CardContent>
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            save.mutate();
          }}
        >
          {fields.map((f) => (
            <SettingField key={f.fieldname} field={f} value={values[f.fieldname]} onChange={(v) => set(f.fieldname, v)} />
          ))}
          <Button type="submit" size="sm" className="self-start" disabled={save.isPending}>
            {save.isPending ? "Saving…" : "Save settings"}
          </Button>
        </form>
      </CardContent>
    </Card>
  );
}

function SettingField({ field: f, value, onChange }: { field: SettingsField; value: unknown; onChange: (v: unknown) => void }) {
  const id = `setting-${f.fieldname}`;
  const label = f.label || f.fieldname;
  const help = f.description && <p className="text-xs text-muted-foreground">{f.description}</p>;
  if (f.fieldtype === "Check") {
    return (
      <div className="flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <Switch id={id} checked={Boolean(value)} onCheckedChange={onChange} />
          <Label htmlFor={id}>{label}</Label>
        </div>
        {help}
      </div>
    );
  }
  let control;
  if (f.fieldtype === "Select") {
    const options = (f.options ?? "").split("\n").map((o) => o.trim());
    control = (
      <select
        id={id}
        value={String(value ?? "")}
        onChange={(e) => onChange(e.target.value)}
        className="h-9 rounded-md border border-input bg-transparent px-3 text-sm shadow-xs focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-none"
      >
        {!options.includes("") && <option value="" />}
        {options.map((o) => (
          <option key={o} value={o}>
            {o}
          </option>
        ))}
      </select>
    );
  } else if (LONG.has(f.fieldtype)) {
    control = <Textarea id={id} rows={3} value={String(value ?? "")} onChange={(e) => onChange(e.target.value)} />;
  } else {
    const type = NUMBER.has(f.fieldtype) ? "number" : f.fieldtype === "Password" ? "password" : "text";
    control = <Input id={id} type={type} value={String(value ?? "")} onChange={(e) => onChange(e.target.value)} />;
  }
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id}>
        {label}
        {f.reqd && <span className="text-destructive"> *</span>}
      </Label>
      {control}
      {help}
    </div>
  );
}

/** Secrets can be set, replaced and cleared here, never read back. */
function SecretsCard({ plugin }: { plugin: PluginDetail }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Secrets</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {plugin.secrets.map((s) => (
          <SecretRow key={s.name} plugin={plugin} secret={s} />
        ))}
        <p className="text-xs text-muted-foreground">Stored encrypted. Nobody can read a secret back here, only replace or clear it.</p>
      </CardContent>
    </Card>
  );
}

function SecretRow({ plugin, secret }: { plugin: PluginDetail; secret: { name: string; set: boolean } }) {
  const qc = useQueryClient();
  const [value, setValue] = useState("");
  const done = (message: string) => {
    setValue("");
    toast.success(message);
    void qc.invalidateQueries({ queryKey: pluginKeys.one(plugin.name) });
  };
  const save = useMutation({
    mutationFn: () => setSecret(plugin.name, secret.name, value),
    onSuccess: (r) => done(r.message),
    onError: (e) => toast.error(e.message),
  });
  const clear = useMutation({
    mutationFn: () => clearSecret(plugin.name, secret.name),
    onSuccess: (r) => done(r.message),
    onError: (e) => toast.error(e.message),
  });
  const id = `secret-${secret.name}`;
  return (
    <form
      className="flex flex-col gap-1.5"
      onSubmit={(e) => {
        e.preventDefault();
        if (value) save.mutate();
      }}
    >
      <div className="flex items-center gap-2">
        <Label htmlFor={id}>
          <code>{secret.name}</code>
        </Label>
        <Badge variant={secret.set ? "secondary" : "outline"} data-testid={`secret-${secret.name}-state`}>
          {secret.set ? "Set" : "Not set"}
        </Badge>
      </div>
      <div className="flex gap-2">
        <Input
          id={id}
          type="password"
          autoComplete="off"
          value={value}
          placeholder={secret.set ? "Enter a new value to replace it" : "Paste the value"}
          onChange={(e) => setValue(e.target.value)}
        />
        <Button type="submit" size="sm" disabled={!value || save.isPending}>
          {secret.set ? "Replace" : "Save"}
        </Button>
        {secret.set && (
          <Button type="button" size="sm" variant="ghost" disabled={clear.isPending} onClick={() => clear.mutate()}>
            Clear
          </Button>
        )}
      </div>
    </form>
  );
}
