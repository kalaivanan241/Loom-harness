import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useForm, useStore, type AnyFieldApi } from "@tanstack/react-form";
import { useQueries, useQuery } from "@tanstack/react-query";
import { useBlocker, useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { ChevronDown, Copy, Loader2, RefreshCw, Save, Send, Trash2, XCircle } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PageHeader } from "@/components/shell/page-header";
import { Spinner } from "@/components/shell/spinner";
import { errorMessage } from "@/lib/api/client";
import { api } from "@/lib/api/resource";
import { docQuery, metaQuery, useDocMutations } from "@/lib/api/queries";
import type { DocFieldMeta, DocTypeMeta } from "@/lib/api/types";
import { newDoc } from "@/lib/meta/defaults";
import { evaluateCondition } from "@/lib/meta/depends";
import { fieldLabel, titleOf } from "@/lib/meta/fields";
import { buildLayout } from "@/lib/meta/layout";
import { can, readLevels, writeLevels } from "@/lib/meta/perms";
import { docSchema, validateField } from "@/lib/meta/schema";
import { cn } from "@/lib/utils";
import { useSession } from "@/stores/session";
import { useUi } from "@/stores/ui";
import { ActivityTimeline } from "./activity-timeline";
import { WorkflowActions, WorkflowStateBadge, useWorkflowStatus } from "./workflow-actions";
import { findFieldType, PluginMount, PluginSlot, usePluginUi } from "@/features/plugins/trusted";
import { ChildTableGrid } from "./child-table-grid";
import { loadClientScript, runOnChange, type ClientScript } from "./client-script";
import "./fields/controls";
import { getFieldControl } from "./fields/registry";

type Doc = Record<string, unknown>;

const STATUS = {
  0: { label: "Draft", className: "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300" },
  1: { label: "Submitted", className: "bg-blue-100 text-blue-800 dark:bg-blue-500/15 dark:text-blue-300" },
  2: { label: "Cancelled", className: "bg-red-100 text-red-800 dark:bg-red-500/15 dark:text-red-300" },
} as const;

function docstatusOf(doc: Doc): 0 | 1 | 2 {
  const d = Number(doc.docstatus ?? 0);
  return d === 1 || d === 2 ? d : 0;
}

/** Keys that changed between two documents (deep for child tables). */
function changedKeys(next: Doc, prev: Doc): string[] {
  return Object.keys(next).filter((k) => JSON.stringify(next[k] ?? null) !== JSON.stringify(prev[k] ?? null));
}

export interface DocFormProps {
  doctype: string;
  /** Document name, or `"new"` for a new document. */
  name: string;
}

/** Renders any DocType from its metadata: tabs, sections, columns, child
 * tables, depends_on rules, permissions, docstatus actions and activity. */
export function DocForm({ doctype, name }: DocFormProps) {
  const isNew = name === "new";
  const meta = useQuery(metaQuery(doctype));
  const doc = useQuery({ ...docQuery(doctype, name), enabled: !isNew });

  const tableDoctypes = useMemo(
    () => [...new Set((meta.data?.fields ?? []).filter((f) => f.fieldtype === "Table" && f.options).map((f) => f.options as string))],
    [meta.data],
  );
  const childQueries = useQueries({ queries: tableDoctypes.map((dt) => metaQuery(dt)) });
  const childMetas = useMemo(() => {
    const m = new Map<string, DocTypeMeta>();
    childQueries.forEach((q, i) => {
      const dt = tableDoctypes[i];
      if (q.data && dt) m.set(dt, q.data);
    });
    return m;
  }, [childQueries, tableDoctypes]);

  // A version saved elsewhere (realtime) replaces the form only while it
  // has no unsaved edits. With edits, the form keeps them and offers to
  // reload. This tab's own saves are always taken.
  const dirtyHere = useUi((s) => Boolean(s.dirty[`${doctype}/${name}`]));
  const [accepted, setAccepted] = useState<Doc | undefined>(undefined);
  const ownChange = useRef(false);
  const latest = isNew ? undefined : (doc.data as Doc | undefined);
  const held =
    latest && accepted && accepted.id === latest.id && accepted.modified !== latest.modified && dirtyHere && !ownChange.current
      ? accepted
      : undefined;
  const current = held ?? latest;
  useEffect(() => {
    if (!current || current === accepted) return;
    if (accepted && current.modified !== accepted.modified) ownChange.current = false;
    setAccepted(current);
  }, [current, accepted]);

  const error = meta.error ?? doc.error ?? childQueries.find((q) => q.error)?.error;
  if (error) {
    return (
      <div className="p-6">
        <Alert variant="destructive">
          <AlertDescription>{errorMessage(error)}</AlertDescription>
        </Alert>
      </div>
    );
  }
  if (!meta.data || (!isNew && !doc.data) || childQueries.some((q) => q.isPending)) {
    return <Spinner className="h-64" />;
  }

  const initial = isNew ? newDoc(meta.data) : (current as Doc);
  // Re-mount the form when the stored document changes (save, realtime).
  return (
    <DocFormInner
      key={`${name}:${String(initial.modified ?? "")}`}
      doctype={doctype}
      name={name}
      meta={meta.data}
      childMetas={childMetas}
      initial={initial}
      newer={held ? latest : undefined}
      onReload={() => setAccepted(latest)}
      expectChange={(yes) => {
        ownChange.current = yes;
      }}
    />
  );
}

interface InnerProps {
  doctype: string;
  name: string;
  meta: DocTypeMeta;
  childMetas: Map<string, DocTypeMeta>;
  initial: Doc;
  /** A newer version saved elsewhere while this form has unsaved edits. */
  newer: Doc | undefined;
  /** Drop the edits and show `newer`. */
  onReload: () => void;
  /** This form is about to change the stored document (or gave up). */
  expectChange: (yes: boolean) => void;
}

function DocFormInner({ doctype, name, meta, childMetas, initial, newer, onReload, expectChange }: InnerProps) {
  const isNew = name === "new";
  const navigate = useNavigate();
  const { user, roles } = useSession();
  const setDirty = useUi((s) => s.setDirty);
  const mutations = useDocMutations(doctype);
  const [serverError, setServerError] = useState("");
  const [confirm, setConfirm] = useState<null | "submit" | "cancel" | "delete">(null);
  const script = useMemo<ClientScript>(() => loadClientScript(meta.client_script), [meta.client_script]);

  const docstatus = docstatusOf(initial);
  const readOnlyDoc = docstatus !== 0;
  // Under an active workflow, its actions take the place of Submit and Cancel.
  const hasWorkflow = Boolean(meta.workflow?.is_active);
  const workflow = useWorkflowStatus(doctype, name, hasWorkflow && !isNew);
  const perms = meta.permissions;
  const rLevels = useMemo(() => readLevels(perms, roles, user), [perms, roles, user]);
  const wLevels = useMemo(() => writeLevels(perms, roles, user), [perms, roles, user]);

  const childSchemas = useMemo(() => {
    const m = new Map<string, ReturnType<typeof docSchema>>();
    for (const [dt, cm] of childMetas) m.set(dt, docSchema(cm));
    return m;
  }, [childMetas]);
  const schema = useMemo(() => docSchema(meta, childSchemas), [meta, childSchemas]);

  const form = useForm({
    defaultValues: initial as Doc,
    validators: {
      onSubmit: ({ value }) => {
        const r = schema.safeParse(value);
        if (r.success) return undefined;
        const fields: Record<string, string> = {};
        for (const issue of r.error.issues) {
          const path = issue.path
            .map((p, i) => (typeof p === "number" ? `[${p}]` : i === 0 ? String(p) : `.${String(p)}`))
            .join("");
          fields[path] ??= issue.message;
        }
        // Name them: a field may be in a closed section or another tab.
        const labels = [...new Set(r.error.issues.map((i) => String(i.path[0] ?? "")))]
          .map((fn) => meta.fields.find((f) => f.fieldname === fn))
          .map((f) => (f ? fieldLabel(f) : ""))
          .filter(Boolean);
        return { form: labels.length ? `Please fix: ${labels.join(", ")}` : "Please fix the highlighted fields", fields };
      },
    },
    onSubmit: async ({ value }) => {
      setServerError("");
      const message = script.validate?.(value);
      if (message) {
        setServerError(message);
        return;
      }
      try {
        if (isNew) {
          const saved = await mutations.insert.mutateAsync(value);
          toast.success(`${doctype} created`);
          setDirty(`${doctype}/${name}`, false);
          await navigate({ to: "/app/$doctype/$name", params: { doctype, name: String(saved.id) }, replace: true });
        } else {
          const changes: Doc = {};
          for (const k of changedKeys(value, initial)) changes[k] = value[k];
          if (Object.keys(changes).length === 0) {
            toast("No changes to save");
            return;
          }
          expectChange(true);
          await mutations.update.mutateAsync({ name, doc: changes });
          toast.success("Saved");
        }
      } catch (e) {
        expectChange(false);
        setServerError(errorMessage(e));
        toast.error(errorMessage(e));
      }
    },
  });

  const values = useStore(form.store, (s) => s.values);
  const fieldTypes = usePluginUi("fieldtype");
  // What trusted plugins' form slots see.
  const slotProps = useMemo(() => ({ doctype, name: isNew ? null : name, isNew, doc: values }), [doctype, name, isNew, values]);
  const isDirty = useStore(form.store, (s) => s.isDirty);
  const isSubmitting = useStore(form.store, (s) => s.isSubmitting);
  const formError = useStore(form.store, (s) => s.errorMap.onSubmit);
  // TanStack Form keeps a validator's `form` message as the form's error.
  const formMessage = typeof formError === "string" ? formError : "";
  const dirty = isNew ? isDirty : changedKeys(values, initial).length > 0;

  useEffect(() => {
    setDirty(`${doctype}/${name}`, dirty);
    return () => setDirty(`${doctype}/${name}`, false);
  }, [dirty, doctype, name, setDirty]);

  useBlocker({
    shouldBlockFn: () => dirty && !isSubmitting && !window.confirm("You have unsaved changes. Leave this page?"),
    enableBeforeUnload: () => dirty,
  });

  // Ctrl/Cmd+S saves.
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (!readOnlyDoc) void form.handleSubmit();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [form, readOnlyDoc]);

  /** Preview fetch_from values and run the client script's on_change. */
  const onFieldChanged = useCallback(
    async (f: DocFieldMeta, value: unknown) => {
      const doc = form.state.values;
      if (f.fieldtype === "Link" && f.options) {
        const fetchers = meta.fields.filter((x) => x.fetch_from?.startsWith(`${f.fieldname}.`));
        if (fetchers.length > 0) {
          let linked: Doc | null = null;
          if (value) {
            try {
              linked = await api.get(f.options, String(value));
            } catch {
              linked = null;
            }
          }
          for (const x of fetchers) {
            const src = x.fetch_from?.split(".").slice(1).join(".") ?? "";
            form.setFieldValue(x.fieldname, linked ? (linked[src] ?? null) : null);
          }
        }
      }
      const changes = runOnChange(script, f.fieldname, value, { ...doc, [f.fieldname]: value });
      for (const [k, v] of Object.entries(changes)) form.setFieldValue(k, v);
    },
    [form, meta.fields, script],
  );

  const visible = (f: DocFieldMeta, doc: Doc) =>
    !f.hidden && rLevels.has(f.permlevel) && (!f.depends_on || evaluateCondition(f.depends_on, doc));
  const fieldReadOnly = (f: DocFieldMeta, doc: Doc) =>
    (f.fieldname === "workflow_state" && hasWorkflow) ||
    (readOnlyDoc && !(docstatus === 1 && f.allow_on_submit)) ||
    f.read_only ||
    !wLevels.has(f.permlevel) ||
    (!isNew && f.set_only_once && initial[f.fieldname] !== null && initial[f.fieldname] !== undefined) ||
    (f.read_only_depends_on ? evaluateCondition(f.read_only_depends_on, doc) : false);
  const required = (f: DocFieldMeta, doc: Doc) =>
    f.reqd || (f.mandatory_depends_on ? evaluateCondition(f.mandatory_depends_on, doc) : false);

  const renderControl = (f: DocFieldMeta, fieldApi: AnyFieldApi, readOnly: boolean, compact: boolean) => {
    // A grid cell and the row editor show the same field: only the editor's
    // control has the id its label points at.
    const id = compact ? `f-${fieldApi.name}-cell` : `f-${fieldApi.name}`;
    const pluginType = findFieldType(fieldTypes.entries, f.widget);
    if (pluginType) {
      // A trusted plugin's editor for this field; the value is stored as the field's type says.
      return (
        <PluginMount
          entry={pluginType}
          origin={fieldTypes.origin}
          props={{ id, field: f, value: fieldApi.state.value, readOnly, compact, onChange: (v: unknown) => fieldApi.handleChange(v) }}
        />
      );
    }
    const Control = getFieldControl(f.fieldtype);
    if (!Control) return null;
    const errors = fieldApi.state.meta.errors.filter(Boolean);
    return (
      <Control
        id={id}
        field={f}
        value={fieldApi.state.value}
        onChange={(v) => fieldApi.handleChange(v)}
        onBlur={fieldApi.handleBlur}
        readOnly={readOnly}
        invalid={errors.length > 0}
        compact={compact}
      />
    );
  };

  const renderField = (f: DocFieldMeta): ReactNode => {
    if (!visible(f, values)) return null;
    const readOnly = fieldReadOnly(f, values);
    const isReq = required(f, values);

    if (f.fieldtype === "Table") {
      const childMeta = f.options ? childMetas.get(f.options) : undefined;
      if (!childMeta) return null;
      return (
        <form.Field key={f.fieldname} name={f.fieldname} mode="array">
          {(arr) => (
            <div className="space-y-1.5 md:col-span-full">
              <Label>
                {fieldLabel(f)}
                {isReq && <span className="text-destructive">*</span>}
              </Label>
              <ChildTableGrid
                field={f}
                childMeta={childMeta}
                rows={(arr.state.value as Doc[] | undefined) ?? []}
                readOnly={readOnly}
                error={arr.state.meta.errors.filter(Boolean).map(String)[0]}
                onAdd={(row) => arr.pushValue(row as never)}
                onRemove={(idx) => idx.forEach((i) => arr.removeValue(i))}
                onMove={(from, to) => arr.moveValue(from, to)}
                renderCell={(i, col, compact) => (
                  <form.Field
                    key={`${f.fieldname}[${i}].${col.fieldname}`}
                    name={`${f.fieldname}[${i}].${col.fieldname}`}
                    validators={{
                      onBlur: ({ value }) =>
                        validateField(col, value, ((form.state.values[f.fieldname] as Doc[] | undefined)?.[i] ?? {}) as Doc),
                    }}
                  >
                    {(cell) =>
                      compact ? (
                        <div title={cell.state.meta.errors.filter(Boolean).map(String)[0]}>
                          {renderControl(col, cell, readOnly || col.read_only, true)}
                        </div>
                      ) : (
                        <FieldShell field={col} fieldApi={cell} required={col.reqd}>
                          {renderControl(col, cell, readOnly || col.read_only, false)}
                        </FieldShell>
                      )
                    }
                  </form.Field>
                )}
              />
            </div>
          )}
        </form.Field>
      );
    }

    return (
      <form.Field
        key={f.fieldname}
        name={f.fieldname}
        validators={{ onBlur: ({ value }) => validateField(f, value, form.state.values) }}
        listeners={{ onChange: ({ value }) => void onFieldChanged(f, value) }}
      >
        {(fieldApi) => (
          <FieldShell field={f} fieldApi={fieldApi} required={isReq}>
            {renderControl(f, fieldApi, readOnly, false)}
          </FieldShell>
        )}
      </form.Field>
    );
  };

  const tabs = useMemo(() => buildLayout(meta.fields), [meta.fields]);
  const canSubmit = !hasWorkflow && meta.is_submittable && !isNew && docstatus === 0 && !dirty && can(perms, roles, user, "submit");
  const canCancel = !hasWorkflow && meta.is_submittable && docstatus === 1 && can(perms, roles, user, "cancel");
  const canAmend = meta.is_submittable && docstatus === 2 && can(perms, roles, user, "amend");
  const canDelete = !isNew && docstatus !== 1 && can(perms, roles, user, "delete");
  const canSave =
    can(perms, roles, user, isNew ? "create" : "write") &&
    (docstatus === 0 || (docstatus === 1 && meta.fields.some((f) => f.allow_on_submit)));
  const busy = isSubmitting || Object.values(mutations).some((m) => m.isPending);

  async function runAction(kind: "submit" | "cancel" | "delete" | "amend") {
    setConfirm(null);
    setServerError("");
    try {
      if (kind === "delete") {
        await mutations.remove.mutateAsync(name);
        toast.success(`${doctype} ${name} deleted`);
        setDirty(`${doctype}/${name}`, false);
        await navigate({ to: "/app/$doctype", params: { doctype } });
      } else if (kind === "amend") {
        const draft = await mutations.amend.mutateAsync(name);
        toast.success(`Amended as ${String(draft.id)}`);
        await navigate({ to: "/app/$doctype/$name", params: { doctype, name: String(draft.id) } });
      } else {
        expectChange(true);
        await (kind === "submit" ? mutations.submit : mutations.cancel).mutateAsync(name);
        toast.success(kind === "submit" ? "Submitted" : "Cancelled");
      }
    } catch (e) {
      expectChange(false);
      setServerError(errorMessage(e));
      toast.error(errorMessage(e));
    }
  }

  const title = isNew ? `New ${doctype}` : titleOf(meta, initial);
  const clientButtons = script.buttons.filter((b) => b.view !== "list");

  return (
    <form
      className="flex h-full flex-col"
      onSubmit={(e) => {
        e.preventDefault();
        void form.handleSubmit();
      }}
      noValidate
    >
      <PageHeader
        title={title}
        breadcrumb={{ label: doctype, to: "/app/$doctype", params: { doctype } }}
        badge={
          <>
            {hasWorkflow && !isNew && workflow.data && <WorkflowStateBadge state={workflow.data.state} docstatus={docstatus} />}
            {!hasWorkflow && meta.is_submittable && !isNew && (
              <Badge variant="secondary" className={STATUS[docstatus].className} data-testid="docstatus">
                {STATUS[docstatus].label}
              </Badge>
            )}
            {dirty && <Badge variant="outline">Not saved</Badge>}
          </>
        }
        actions={
          <>
            <PluginSlot name="form.header.actions" props={slotProps} className="flex items-center gap-2" />
            {clientButtons.map((b) => (
              <Button key={b.label} type="button" variant={b.variant} size="sm" onClick={() => b.action(form.state.values)}>
                {b.label}
              </Button>
            ))}
            {canDelete && (
              <Button type="button" variant="ghost" size="sm" onClick={() => setConfirm("delete")} disabled={busy}>
                <Trash2 className="size-4" /> Delete
              </Button>
            )}
            {canCancel && (
              <Button type="button" variant="outline" size="sm" onClick={() => setConfirm("cancel")} disabled={busy}>
                <XCircle className="size-4" /> Cancel
              </Button>
            )}
            {canAmend && (
              <Button type="button" size="sm" onClick={() => void runAction("amend")} disabled={busy}>
                <Copy className="size-4" /> Amend
              </Button>
            )}
            {hasWorkflow && !isNew && workflow.data && (
              <WorkflowActions
                doctype={doctype}
                name={name}
                docstatus={docstatus}
                transitions={workflow.data.transitions}
                disabledReason={dirty ? "Save your changes first" : busy ? "Busy" : undefined}
              />
            )}
            {canSubmit && (
              <Button type="button" size="sm" onClick={() => setConfirm("submit")} disabled={busy}>
                <Send className="size-4" /> Submit
              </Button>
            )}
            {canSave && (
              <Button type="submit" size="sm" disabled={busy || (!isNew && !dirty)}>
                {isSubmitting ? <Loader2 className="size-4 animate-spin" /> : <Save className="size-4" />}
                {isNew ? "Create" : "Save"}
              </Button>
            )}
          </>
        }
      />

      <div className="flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-6xl space-y-4 px-4 py-5 md:px-6">
          {(serverError || formMessage) && (
            <Alert variant="destructive">
              <AlertDescription>
                {serverError || formMessage}
              </AlertDescription>
            </Alert>
          )}
          {newer && (
            <Alert data-testid="newer-version">
              <AlertDescription className="flex flex-wrap items-center gap-3">
                <span>
                  {String(newer.modified_by ?? "Someone")} saved this document after you opened it. Your changes are kept: saving writes
                  only the fields you changed. Reload to see theirs and drop yours.
                </span>
                <Button type="button" variant="outline" size="sm" onClick={onReload}>
                  <RefreshCw className="size-4" /> Reload
                </Button>
              </AlertDescription>
            </Alert>
          )}
          {script.error && (
            <Alert>
              <AlertDescription>Client script error: {script.error}</AlertDescription>
            </Alert>
          )}
          {!isNew && (
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
              <span className="font-mono">{name}</span>
              {initial.owner ? <span>Created by {String(initial.owner)}</span> : null}
              {initial.modified ? <span>Modified {String(initial.modified).slice(0, 19)}</span> : null}
              {initial.amended_from ? <span>Amended from {String(initial.amended_from)}</span> : null}
            </div>
          )}

          {isNew && meta.naming_rule === "prompt" && (
            // Named by whoever creates it: ask for the name.
            <form.Field
              name="id"
              validators={{ onSubmit: ({ value }) => (String(value ?? "").trim() ? undefined : `${doctype} name is required`) }}
            >
              {(fieldApi) => {
                const error = fieldApi.state.meta.errors.filter(Boolean).map(String)[0];
                return (
                  <div className="max-w-md space-y-1.5" data-field="id">
                    <Label htmlFor="f-id">
                      {doctype} name<span className="text-destructive">*</span>
                    </Label>
                    <Input
                      id="f-id"
                      value={String(fieldApi.state.value ?? "")}
                      onChange={(e) => fieldApi.handleChange(e.target.value)}
                      onBlur={fieldApi.handleBlur}
                      aria-invalid={error ? true : undefined}
                    />
                    {error ? (
                      <p className="text-xs text-destructive">{error}</p>
                    ) : (
                      <p className="text-xs text-muted-foreground">Its name for good: it can't be changed later.</p>
                    )}
                  </div>
                );
              }}
            </form.Field>
          )}

          {tabs.length > 1 ? (
            <Tabs defaultValue={tabs[0]?.key}>
              <TabsList>
                {tabs.map((t) => (
                  <TabsTrigger key={t.key} value={t.key}>
                    {t.label}
                  </TabsTrigger>
                ))}
              </TabsList>
              {tabs.map((t) => (
                <TabsContent key={t.key} value={t.key} forceMount className="data-[state=inactive]:hidden">
                  <Sections tab={t} renderField={renderField} />
                </TabsContent>
              ))}
            </Tabs>
          ) : (
            tabs[0] && <Sections tab={tabs[0]} renderField={renderField} />
          )}

          <PluginSlot name="form.sidebar" props={slotProps} className="flex flex-col gap-3" />
          {!isNew && <ActivityTimeline doctype={doctype} name={name} />}
        </div>
      </div>

      <AlertDialog open={confirm !== null} onOpenChange={(o) => !o && setConfirm(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirm === "submit" ? `Submit ${doctype}?` : confirm === "cancel" ? `Cancel ${name}?` : `Delete ${name}?`}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {confirm === "submit"
                ? "A submitted document can no longer be edited, only cancelled and amended."
                : confirm === "cancel"
                  ? "The document stays on record as cancelled. You can amend it into a new draft."
                  : "This cannot be undone."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Back</AlertDialogCancel>
            <AlertDialogAction
              className={cn(confirm !== "submit" && "bg-destructive text-white hover:bg-destructive/90")}
              onClick={() => confirm && void runAction(confirm)}
            >
              {confirm === "submit" ? "Submit" : confirm === "cancel" ? "Cancel document" : "Delete"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </form>
  );
}

function Sections({ tab, renderField }: { tab: ReturnType<typeof buildLayout>[number]; renderField: (f: DocFieldMeta) => ReactNode }) {
  return (
    <div className="space-y-4">
      {tab.sections.map((s) => {
        const body = (
          <div
            className={cn(
              "grid gap-x-6 gap-y-4",
              s.columns.length === 2 && "md:grid-cols-2",
              s.columns.length >= 3 && "md:grid-cols-3",
            )}
          >
            {s.columns.map((c, ci) => (
              <div key={ci} className="space-y-4">
                {c.fields.map((f) => renderField(f))}
              </div>
            ))}
          </div>
        );
        if (s.collapsible) {
          return (
            <Collapsible key={s.key} className="rounded-lg border bg-card">
              <CollapsibleTrigger className="flex w-full items-center justify-between px-4 py-3 text-sm font-medium">
                {s.label || "More"}
                <ChevronDown className="size-4" />
              </CollapsibleTrigger>
              <CollapsibleContent className="px-4 pb-4">{body}</CollapsibleContent>
            </Collapsible>
          );
        }
        return (
          <section key={s.key} className="rounded-lg border bg-card p-4">
            {s.label && <h3 className="mb-3 text-sm font-semibold">{s.label}</h3>}
            {body}
          </section>
        );
      })}
    </div>
  );
}

function FieldShell({
  field,
  fieldApi,
  required,
  children,
}: {
  field: DocFieldMeta;
  fieldApi: AnyFieldApi;
  required: boolean;
  children: ReactNode;
}) {
  const errors = fieldApi.state.meta.errors.filter(Boolean).map(String);
  const id = `f-${fieldApi.name}`;
  return (
    <div className="space-y-1.5" data-field={field.fieldname}>
      {field.fieldtype !== "Check" ? (
        <Label htmlFor={id}>
          {fieldLabel(field)}
          {required && <span className="text-destructive">*</span>}
        </Label>
      ) : null}
      {field.fieldtype === "Check" ? (
        <div className="flex items-center gap-2">
          {children}
          <Label htmlFor={id} className="font-normal">
            {fieldLabel(field)}
            {required && <span className="text-destructive">*</span>}
          </Label>
        </div>
      ) : (
        children
      )}
      {field.description && <p className="text-xs text-muted-foreground">{field.description}</p>}
      {errors.length > 0 && (
        <p role="alert" className="text-xs text-destructive">
          {errors[0]}
        </p>
      )}
    </div>
  );
}
