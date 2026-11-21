import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { ArrowDown, ArrowUp, Columns2, GripVertical, Plus, Save, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { PageHeader } from "@/components/shell/page-header";
import { Spinner } from "@/components/shell/spinner";
import { errorMessage } from "@/lib/api/client";
import { metaKeys } from "@/lib/api/keys";
import { doctypesQuery, metaQuery } from "@/lib/api/queries";
import { api } from "@/lib/api/resource";
import type { DocFieldMeta, DocPermMeta, DocTypeMeta, FieldType, NamingRule } from "@/lib/api/types";
import { cn } from "@/lib/utils";
import { fieldnameError, toFieldname } from "./names";

type BField = Partial<DocFieldMeta> & { fieldname: string; label: string; fieldtype: FieldType; key: string };

interface BSection {
  key: string;
  label: string;
  isTab: boolean;
  collapsible: boolean;
  columns: BField[][];
}

const FIELD_TYPES: Array<{ value: FieldType; group: string }> = [
  { value: "Data", group: "Text" },
  { value: "Text", group: "Text" },
  { value: "SmallText", group: "Text" },
  { value: "LongText", group: "Text" },
  { value: "Code", group: "Text" },
  { value: "TextEditor", group: "Text" },
  { value: "Password", group: "Text" },
  { value: "Int", group: "Number" },
  { value: "Float", group: "Number" },
  { value: "Currency", group: "Number" },
  { value: "Percent", group: "Number" },
  { value: "Check", group: "Choice" },
  { value: "Select", group: "Choice" },
  { value: "Link", group: "Link" },
  { value: "Date", group: "Date" },
  { value: "Datetime", group: "Date" },
  { value: "Time", group: "Date" },
  { value: "Attach", group: "File" },
  { value: "AttachImage", group: "File" },
  { value: "Table", group: "Child table" },
  { value: "Color", group: "Other" },
  { value: "JSON", group: "Other" },
];

const NAMING: Array<{ value: NamingRule; label: string; hint?: string }> = [
  { value: "autoincrement", label: "Auto increment" },
  { value: "hash", label: "Random hash" },
  { value: "by_fieldname", label: "By field", hint: "Field name, e.g. email" },
  { value: "series", label: "Naming series", hint: "e.g. INV-#####" },
  { value: "prompt", label: "Set by the user" },
  { value: "expression", label: "Expression", hint: "e.g. {customer}-.YYYY." },
];

const PERM_COLS = ["read", "write", "create", "delete", "submit", "cancel", "amend"] as const;

let seq = 0;
const uid = () => `k${++seq}`;

function toSections(fields: DocFieldMeta[]): BSection[] {
  const out: BSection[] = [];
  let cur: BSection = { key: uid(), label: "", isTab: false, collapsible: false, columns: [[]] };
  out.push(cur);
  for (const f of fields) {
    if (f.fieldtype === "SectionBreak" || f.fieldtype === "TabBreak") {
      cur = { key: uid(), label: f.label ?? "", isTab: f.fieldtype === "TabBreak", collapsible: f.collapsible, columns: [[]] };
      out.push(cur);
    } else if (f.fieldtype === "ColumnBreak") {
      cur.columns.push([]);
    } else {
      cur.columns[cur.columns.length - 1]?.push({ ...f, label: f.label ?? "", key: uid() });
    }
  }
  if (out.length > 1 && out[0]?.columns.every((c) => c.length === 0) && !out[0].label) out.shift();
  return out;
}

function toFields(sections: BSection[]): Partial<DocFieldMeta>[] {
  const flat: Partial<DocFieldMeta>[] = [];
  sections.forEach((s, si) => {
    if (si > 0 || s.label || s.isTab) {
      flat.push({ fieldname: s.isTab ? `tab_${si}` : `sb_${si}`, label: s.label || null, fieldtype: s.isTab ? "TabBreak" : "SectionBreak", collapsible: !s.isTab && s.collapsible });
    }
    s.columns.forEach((col, ci) => {
      if (ci > 0) flat.push({ fieldname: `cb_${si}_${ci}`, fieldtype: "ColumnBreak" });
      for (const { key: _key, ...f } of col) flat.push({ ...f, label: f.label || null });
    });
  });
  return flat;
}

export function DocTypeBuilder({ doctype }: { doctype?: string }) {
  const isNew = !doctype;
  const navigate = useNavigate();
  const qc = useQueryClient();
  const existing = useQuery({ ...metaQuery(doctype ?? ""), enabled: !isNew });
  const doctypes = useQuery(doctypesQuery);

  const [name, setName] = useState("");
  const [module, setModule] = useState("Core");
  const [naming, setNaming] = useState<NamingRule>("hash");
  const [autoname, setAutoname] = useState("");
  const [titleField, setTitleField] = useState("");
  const [submittable, setSubmittable] = useState(false);
  const [childTable, setChildTable] = useState(false);
  const [sections, setSections] = useState<BSection[]>([{ key: uid(), label: "", isTab: false, collapsible: false, columns: [[]] }]);
  const [perms, setPerms] = useState<DocPermMeta[]>([permRow("System Manager", true)]);
  const [selected, setSelected] = useState<string | null>(null);
  const [drag, setDrag] = useState<{ si: number; ci: number; fi: number } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    const m = existing.data;
    if (!m) return;
    setName(m.name);
    setModule(m.module || "Core");
    setNaming(m.naming_rule);
    setAutoname(m.autoname ?? "");
    setTitleField(m.title_field ?? "");
    setSubmittable(m.is_submittable);
    setChildTable(m.is_child_table);
    setSections(toSections(m.fields));
    setPerms(m.permissions.length ? m.permissions.map((p) => ({ ...p })) : [permRow("System Manager", true)]);
  }, [existing.data]);

  const allFields = sections.flatMap((s) => s.columns.flat());
  const selectedField = allFields.find((f) => f.key === selected) ?? null;
  const problems = useMemo(() => {
    const list: string[] = [];
    if (!name.trim()) list.push("The DocType needs a name");
    if (allFields.length === 0) list.push("Add at least one field");
    const seen = new Set<string>();
    for (const f of allFields) {
      const err = fieldnameError(f.fieldname);
      if (err) list.push(`${f.label || "A field"}: ${err}`);
      if (seen.has(f.fieldname)) list.push(`Fieldname '${f.fieldname}' is used twice`);
      seen.add(f.fieldname);
      if ((f.fieldtype === "Link" || f.fieldtype === "Table") && !f.options) list.push(`${f.label || f.fieldname}: choose the ${f.fieldtype === "Link" ? "linked" : "child"} DocType`);
    }
    return list;
  }, [name, allFields]);

  const updateField = (key: string, patch: Partial<BField>) =>
    setSections((ss) => ss.map((s) => ({ ...s, columns: s.columns.map((c) => c.map((f) => (f.key === key ? { ...f, ...patch } : f))) })));

  function addField(si: number, ci: number) {
    const f: BField = { key: uid(), fieldname: "", label: "", fieldtype: "Data" };
    setSections((ss) => ss.map((s, i) => (i === si ? { ...s, columns: s.columns.map((c, j) => (j === ci ? [...c, f] : c)) } : s)));
    setSelected(f.key);
  }

  function removeField(key: string) {
    setSections((ss) => ss.map((s) => ({ ...s, columns: s.columns.map((c) => c.filter((f) => f.key !== key)) })));
    if (selected === key) setSelected(null);
  }

  function moveField(to: { si: number; ci: number; fi: number }) {
    if (!drag) return;
    setSections((ss) => {
      const next = ss.map((s) => ({ ...s, columns: s.columns.map((c) => [...c]) }));
      const [f] = next[drag.si]?.columns[drag.ci]?.splice(drag.fi, 1) ?? [];
      if (!f) return ss;
      let fi = to.fi;
      if (drag.si === to.si && drag.ci === to.ci && drag.fi < to.fi) fi--;
      next[to.si]?.columns[to.ci]?.splice(fi, 0, f);
      return next;
    });
    setDrag(null);
  }

  function setColumns(si: number, n: number) {
    setSections((ss) =>
      ss.map((s, i) => {
        if (i !== si) return s;
        const cols = s.columns.map((c) => [...c]);
        while (cols.length < n) cols.push([]);
        while (cols.length > n) cols[n - 1]?.push(...(cols.pop() ?? []));
        return { ...s, columns: cols };
      }),
    );
  }

  async function save() {
    if (problems.length) {
      setError(problems.join(". "));
      return;
    }
    setSaving(true);
    setError("");
    try {
      const body: Partial<DocTypeMeta> & { name: string } = {
        name: name.trim(),
        module,
        naming_rule: childTable ? "hash" : naming,
        autoname: !childTable && ["by_fieldname", "series", "expression"].includes(naming) ? autoname : null,
        title_field: titleField || null,
        is_submittable: !childTable && submittable,
        is_child_table: childTable,
        fields: toFields(sections) as DocFieldMeta[],
        permissions: childTable ? [] : perms,
      };
      await api.saveDocType(body, isNew);
      await qc.invalidateQueries({ queryKey: metaKeys.all });
      toast.success(isNew ? `DocType ${body.name} created` : "DocType saved");
      if (isNew) await navigate({ to: "/app/DocType/$doctype", params: { doctype: body.name } });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  }

  if (!isNew && existing.isPending) return <Spinner className="h-64" />;
  const namingHint = NAMING.find((n) => n.value === naming)?.hint;

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={isNew ? "New DocType" : `Edit ${doctype}`}
        breadcrumb={{ label: "DocType", to: "/app/$doctype", params: { doctype: "DocType" } }}
        actions={
          <>
            {!isNew && (
              <Button variant="outline" size="sm" onClick={() => void navigate({ to: "/app/$doctype", params: { doctype: doctype ?? "" } })}>
                Go to list
              </Button>
            )}
            <Button size="sm" onClick={() => void save()} disabled={saving}>
              <Save className="size-4" /> {isNew ? "Create" : "Save"}
            </Button>
          </>
        }
      />
      <div className="flex-1 overflow-y-auto p-4 md:p-6">
        {error && (
          <Alert variant="destructive" className="mb-4">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <Tabs defaultValue={isNew ? "settings" : "fields"}>
          <TabsList>
            <TabsTrigger value="settings">Settings</TabsTrigger>
            <TabsTrigger value="fields">
              Fields <Badge variant="secondary">{allFields.length}</Badge>
            </TabsTrigger>
            {!childTable && <TabsTrigger value="permissions">Permissions</TabsTrigger>}
          </TabsList>

          <TabsContent value="settings" className="max-w-2xl space-y-4 pt-2">
            <div className="grid gap-4 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="dt-name">Name</Label>
                <Input id="dt-name" value={name} disabled={!isNew} onChange={(e) => setName(e.target.value)} placeholder="e.g. Gym Member" />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="dt-module">Module</Label>
                <Input id="dt-module" value={module} onChange={(e) => setModule(e.target.value)} />
              </div>
              {!childTable && (
                <div className="space-y-1.5">
                  <Label htmlFor="dt-naming">Naming</Label>
                  <Select value={naming} onValueChange={(v) => setNaming(v as NamingRule)}>
                    <SelectTrigger id="dt-naming" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {NAMING.map((n) => (
                        <SelectItem key={n.value} value={n.value}>
                          {n.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              )}
              {!childTable && namingHint && (
                <div className="space-y-1.5">
                  <Label htmlFor="dt-autoname">Pattern</Label>
                  <Input id="dt-autoname" value={autoname} onChange={(e) => setAutoname(e.target.value)} placeholder={namingHint} />
                </div>
              )}
              <div className="space-y-1.5">
                <Label htmlFor="dt-title">Title field</Label>
                <Select value={titleField || "__none__"} onValueChange={(v) => setTitleField(v === "__none__" ? "" : v)}>
                  <SelectTrigger id="dt-title" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="__none__">None (use the ID)</SelectItem>
                    {allFields.filter((f) => f.fieldname && f.fieldtype !== "Table").map((f) => (
                      <SelectItem key={f.key} value={f.fieldname}>
                        {f.label || f.fieldname}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
            <div className="flex flex-wrap gap-6">
              <label className="flex items-center gap-2 text-sm">
                <Checkbox checked={childTable} onCheckedChange={(c) => setChildTable(c === true)} /> Child table (rows of another DocType)
              </label>
              {!childTable && (
                <label className="flex items-center gap-2 text-sm">
                  <Checkbox checked={submittable} onCheckedChange={(c) => setSubmittable(c === true)} /> Submittable (draft → submitted → cancelled)
                </label>
              )}
            </div>
          </TabsContent>

          <TabsContent value="fields" className="pt-2">
            <div className="grid gap-4 lg:grid-cols-[1fr_20rem]">
              <div className="space-y-3">
                {sections.map((s, si) => (
                  <div key={s.key} className={cn("rounded-lg border bg-card", s.isTab && "border-primary/40")}>
                    <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2">
                      {s.isTab && <Badge>Tab</Badge>}
                      <Input
                        aria-label="Section label"
                        className="h-7 w-48"
                        value={s.label}
                        placeholder={s.isTab ? "Tab label" : "Section label (optional)"}
                        onChange={(e) => setSections((ss) => ss.map((x, i) => (i === si ? { ...x, label: e.target.value } : x)))}
                      />
                      <Select value={String(s.columns.length)} onValueChange={(v) => setColumns(si, Number(v))}>
                        <SelectTrigger size="sm" className="w-28" aria-label="Columns">
                          <Columns2 className="size-3.5" />
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {[1, 2, 3].map((n) => (
                            <SelectItem key={n} value={String(n)}>
                              {n} column{n > 1 ? "s" : ""}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <div className="ml-auto flex gap-1">
                        <Button variant="ghost" size="icon" className="size-7" aria-label="Move section up" disabled={si === 0} onClick={() => setSections((ss) => swap(ss, si, si - 1))}>
                          <ArrowUp className="size-3.5" />
                        </Button>
                        <Button variant="ghost" size="icon" className="size-7" aria-label="Move section down" disabled={si === sections.length - 1} onClick={() => setSections((ss) => swap(ss, si, si + 1))}>
                          <ArrowDown className="size-3.5" />
                        </Button>
                        <Button variant="ghost" size="icon" className="size-7" aria-label="Remove section" disabled={sections.length === 1} onClick={() => setSections((ss) => ss.filter((_, i) => i !== si))}>
                          <Trash2 className="size-3.5" />
                        </Button>
                      </div>
                    </div>
                    <div className={cn("grid gap-3 p-3", s.columns.length === 2 && "md:grid-cols-2", s.columns.length === 3 && "md:grid-cols-3")}>
                      {s.columns.map((col, ci) => (
                        <div
                          key={ci}
                          className="min-h-16 space-y-1.5 rounded-md border border-dashed p-2"
                          onDragOver={(e) => e.preventDefault()}
                          onDrop={() => moveField({ si, ci, fi: col.length })}
                        >
                          {col.map((f, fi) => (
                            <div
                              key={f.key}
                              draggable
                              onDragStart={() => setDrag({ si, ci, fi })}
                              onDragOver={(e) => e.preventDefault()}
                              onDrop={(e) => {
                                e.stopPropagation();
                                moveField({ si, ci, fi });
                              }}
                              onClick={() => setSelected(f.key)}
                              onKeyDown={(e) => e.key === "Enter" && setSelected(f.key)}
                              role="button"
                              tabIndex={0}
                              className={cn(
                                "flex cursor-pointer items-center gap-2 rounded-md border bg-background px-2 py-1.5 text-sm",
                                selected === f.key && "border-primary ring-1 ring-primary",
                                fieldnameError(f.fieldname) && "border-destructive",
                              )}
                            >
                              <GripVertical className="size-3.5 cursor-grab text-muted-foreground" aria-hidden />
                              <span className="truncate font-medium">{f.label || f.fieldname || "Untitled"}</span>
                              <span className="ml-auto shrink-0 text-xs text-muted-foreground">{f.fieldtype}</span>
                              {f.reqd && <span className="text-destructive">*</span>}
                            </div>
                          ))}
                          <Button variant="ghost" size="sm" className="w-full justify-start text-muted-foreground" onClick={() => addField(si, ci)}>
                            <Plus className="size-3.5" /> Add field
                          </Button>
                        </div>
                      ))}
                    </div>
                  </div>
                ))}
                <div className="flex gap-2">
                  <Button variant="outline" size="sm" onClick={() => setSections((ss) => [...ss, { key: uid(), label: "", isTab: false, collapsible: false, columns: [[]] }])}>
                    <Plus className="size-4" /> Section
                  </Button>
                  <Button variant="outline" size="sm" onClick={() => setSections((ss) => [...ss, { key: uid(), label: "New tab", isTab: true, collapsible: false, columns: [[]] }])}>
                    <Plus className="size-4" /> Tab
                  </Button>
                </div>
              </div>

              <aside className="rounded-lg border bg-card p-3 lg:sticky lg:top-0 lg:self-start" aria-label="Field properties">
                {selectedField ? (
                  <FieldPanel
                    field={selectedField}
                    doctypes={(doctypes.data ?? []).map((d) => ({ name: d.name, child: d.isChildTable }))}
                    onChange={(patch) => updateField(selectedField.key, patch)}
                    onRemove={() => removeField(selectedField.key)}
                  />
                ) : (
                  <p className="py-8 text-center text-sm text-muted-foreground">Select a field to edit its properties</p>
                )}
              </aside>
            </div>
          </TabsContent>

          {!childTable && (
            <TabsContent value="permissions" className="space-y-3 pt-2">
              <div className="overflow-x-auto rounded-lg border">
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Role</TableHead>
                      <TableHead>Level</TableHead>
                      {PERM_COLS.filter((c) => submittable || !["submit", "cancel", "amend"].includes(c)).map((c) => (
                        <TableHead key={c} className="text-center capitalize">
                          {c}
                        </TableHead>
                      ))}
                      <TableHead className="text-center">Only own</TableHead>
                      <TableHead />
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {perms.map((p, i) => (
                      <TableRow key={i}>
                        <TableCell>
                          <Input aria-label="Role" className="h-8 w-44" value={p.role} onChange={(e) => setPerms(perms.map((x, j) => (j === i ? { ...x, role: e.target.value } : x)))} />
                        </TableCell>
                        <TableCell>
                          <Input aria-label="Permission level" type="number" min={0} max={9} className="h-8 w-16" value={p.permlevel} onChange={(e) => setPerms(perms.map((x, j) => (j === i ? { ...x, permlevel: Number(e.target.value) || 0 } : x)))} />
                        </TableCell>
                        {PERM_COLS.filter((c) => submittable || !["submit", "cancel", "amend"].includes(c)).map((c) => (
                          <TableCell key={c} className="text-center">
                            <Checkbox aria-label={`${p.role} ${c}`} checked={p[c]} onCheckedChange={(v) => setPerms(perms.map((x, j) => (j === i ? { ...x, [c]: v === true } : x)))} />
                          </TableCell>
                        ))}
                        <TableCell className="text-center">
                          <Checkbox aria-label={`${p.role} only own documents`} checked={p.if_owner} onCheckedChange={(v) => setPerms(perms.map((x, j) => (j === i ? { ...x, if_owner: v === true } : x)))} />
                        </TableCell>
                        <TableCell>
                          <Button variant="ghost" size="icon" className="size-7" aria-label="Remove rule" onClick={() => setPerms(perms.filter((_, j) => j !== i))}>
                            <Trash2 className="size-3.5" />
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
              <Button variant="outline" size="sm" onClick={() => setPerms([...perms, permRow("All", false)])}>
                <Plus className="size-4" /> Add rule
              </Button>
            </TabsContent>
          )}
        </Tabs>
      </div>
    </div>
  );
}

function swap<T>(arr: T[], a: number, b: number): T[] {
  const next = [...arr];
  const x = next[a];
  const y = next[b];
  if (x === undefined || y === undefined) return arr;
  next[a] = y;
  next[b] = x;
  return next;
}

function permRow(role: string, full: boolean): DocPermMeta {
  return {
    role,
    permlevel: 0,
    read: true,
    write: full,
    create: full,
    delete: full,
    submit: false,
    cancel: false,
    amend: false,
    report: full,
    export: full,
    print: true,
    email: false,
    share: false,
    if_owner: false,
  };
}

function FieldPanel({
  field,
  doctypes,
  onChange,
  onRemove,
}: {
  field: BField;
  doctypes: Array<{ name: string; child: boolean }>;
  onChange: (patch: Partial<BField>) => void;
  onRemove: () => void;
}) {
  const nameErr = fieldnameError(field.fieldname);
  const check = (key: keyof DocFieldMeta, label: string) => (
    <label className="flex items-center gap-2 text-sm">
      <Checkbox checked={Boolean(field[key])} onCheckedChange={(c) => onChange({ [key]: c === true })} /> {label}
    </label>
  );
  const text = (key: keyof DocFieldMeta, label: string, placeholder?: string) => (
    <div className="space-y-1.5">
      <Label htmlFor={`fp-${key}`}>{label}</Label>
      <Input id={`fp-${key}`} value={String(field[key] ?? "")} placeholder={placeholder} onChange={(e) => onChange({ [key]: e.target.value || null })} />
    </div>
  );

  return (
    <div className="space-y-3">
      <div className="space-y-1.5">
        <Label htmlFor="fp-label">Label</Label>
        <Input
          id="fp-label"
          value={field.label}
          autoFocus
          onChange={(e) => {
            const label = e.target.value;
            onChange({ label, ...(field.fieldname === "" || field.fieldname === toFieldname(field.label) ? { fieldname: toFieldname(label) } : {}) });
          }}
        />
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="fp-fieldname">Fieldname</Label>
        <Input id="fp-fieldname" value={field.fieldname} aria-invalid={Boolean(nameErr) || undefined} className="font-mono text-xs" onChange={(e) => onChange({ fieldname: e.target.value })} />
        {nameErr && <p className="text-xs text-destructive">{nameErr}</p>}
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="fp-type">Type</Label>
        <Select value={field.fieldtype} onValueChange={(v) => onChange({ fieldtype: v as FieldType, options: null })}>
          <SelectTrigger id="fp-type" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {FIELD_TYPES.map((t) => (
              <SelectItem key={t.value} value={t.value}>
                {t.value} <span className="text-xs text-muted-foreground">{t.group}</span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {(field.fieldtype === "Link" || field.fieldtype === "Table") && (
        <div className="space-y-1.5">
          <Label htmlFor="fp-options">{field.fieldtype === "Link" ? "Links to" : "Child DocType"}</Label>
          <Select value={field.options ?? ""} onValueChange={(v) => onChange({ options: v })}>
            <SelectTrigger id="fp-options" className="w-full">
              <SelectValue placeholder="Select a DocType" />
            </SelectTrigger>
            <SelectContent>
              {doctypes.filter((d) => (field.fieldtype === "Table" ? d.child : !d.child)).map((d) => (
                <SelectItem key={d.name} value={d.name}>
                  {d.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      )}
      {field.fieldtype === "Select" && (
        <div className="space-y-1.5">
          <Label htmlFor="fp-sel">Options (one per line)</Label>
          <Textarea id="fp-sel" rows={4} value={field.options ?? ""} onChange={(e) => onChange({ options: e.target.value })} />
        </div>
      )}
      {field.fieldtype === "Currency" && (
        <div className="grid grid-cols-2 gap-2">
          <div className="space-y-1.5">
            <Label htmlFor="fp-prec">Decimals</Label>
            <Input id="fp-prec" type="number" min={0} max={6} value={field.precision ?? 2} onChange={(e) => onChange({ precision: Math.min(6, Math.max(0, Number(e.target.value))) })} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="fp-round">Rounding</Label>
            <Select value={field.rounding ?? "half_up"} onValueChange={(v) => onChange({ rounding: v as "half_up" | "half_even" })}>
              <SelectTrigger id="fp-round" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="half_up">Half up</SelectItem>
                <SelectItem value="half_even">Half even</SelectItem>
              </SelectContent>
            </Select>
          </div>
        </div>
      )}
      {text("default", "Default")}
      {text("description", "Help text")}
      <div className="grid grid-cols-1 gap-2">
        {check("reqd", "Mandatory")}
        {check("unique", "Unique")}
        {check("read_only", "Read only")}
        {check("hidden", "Hidden")}
        {check("in_list_view", "Show in list")}
        {check("in_standard_filter", "Standard filter")}
        {check("allow_on_submit", "Editable after submit")}
      </div>
      {text("depends_on", "Show when", "e.g. eval:doc.status == \"Active\"")}
      {text("mandatory_depends_on", "Mandatory when")}
      {text("fetch_from", "Fetch from", "link_field.fieldname")}
      <div className="space-y-1.5">
        <Label htmlFor="fp-level">Permission level</Label>
        <Input id="fp-level" type="number" min={0} max={9} value={field.permlevel ?? 0} onChange={(e) => onChange({ permlevel: Number(e.target.value) || 0 })} />
      </div>
      <Button variant="outline" size="sm" className="w-full text-destructive" onClick={onRemove}>
        <Trash2 className="size-4" /> Remove field
      </Button>
    </div>
  );
}
