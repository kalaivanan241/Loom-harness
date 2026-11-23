import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Download, RotateCcw, Save } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { PageHeader } from "@/components/shell/page-header";
import { Spinner } from "@/components/shell/spinner";
import { errorMessage } from "@/lib/api/client";
import { appKeys, metaKeys } from "@/lib/api/keys";
import { metaQuery } from "@/lib/api/queries";
import { api } from "@/lib/api/resource";
import type { Customization, DocFieldMeta } from "@/lib/api/types";
import { dataFields, fieldLabel } from "@/lib/meta/fields";

type Overrides = Customization["overrides"];

/** Site-level overrides on top of an app's DocType: hide/require fields,
 * defaults, and the client and server scripts. */
export function CustomizeForm({ doctype }: { doctype: string }) {
  const qc = useQueryClient();
  const meta = useQuery(metaQuery(doctype));
  const current = useQuery({ queryKey: appKeys.customization(doctype), queryFn: () => api.customization(doctype) });
  const [overrides, setOverrides] = useState<Overrides>({});
  const [clientScript, setClientScript] = useState("");
  const [serverScript, setServerScript] = useState("");

  useEffect(() => {
    if (!current.data) return;
    setOverrides(current.data.overrides ?? {});
    setClientScript(current.data.client_script ?? "");
    setServerScript(current.data.server_script ?? "");
  }, [current.data]);

  const save = useMutation({
    mutationFn: () => api.saveCustomization(doctype, { overrides, client_script: clientScript, server_script: serverScript }),
    onSuccess: async () => {
      toast.success("Customization saved");
      await qc.invalidateQueries({ queryKey: metaKeys.doctype(doctype) });
      await qc.invalidateQueries({ queryKey: appKeys.customization(doctype) });
    },
    onError: (e) => toast.error(errorMessage(e)),
  });
  const exportIt = useMutation({
    mutationFn: () => api.exportCustomization(doctype),
    onSuccess: (r) => toast.success(r.message),
    onError: (e) => toast.error(errorMessage(e)),
  });

  if (meta.isPending || current.isPending) return <Spinner className="h-64" />;
  if (meta.error) {
    return (
      <Alert variant="destructive" className="m-6">
        <AlertDescription>{errorMessage(meta.error)}</AlertDescription>
      </Alert>
    );
  }

  // The app's value, not the site's: the meta already has overrides applied.
  const appFields = new Map((current.data?.app_fields ?? []).map((f) => [f.fieldname, f as Record<string, unknown>]));
  const original = (f: DocFieldMeta, prop: "hidden" | "reqd" | "read_only" | "default") =>
    appFields.has(f.fieldname) ? appFields.get(f.fieldname)![prop] : f[prop];
  const get = (fieldname: string, prop: string, fallback: unknown) => overrides[fieldname]?.[prop] ?? fallback;
  const put = (fieldname: string, prop: string, value: unknown, original: unknown) =>
    setOverrides((o) => {
      const next = { ...o, [fieldname]: { ...(o[fieldname] ?? {}) } };
      if (value === original || value === "" || value === undefined) delete next[fieldname]![prop];
      else next[fieldname]![prop] = value;
      if (Object.keys(next[fieldname]!).length === 0) delete next[fieldname];
      return next;
    });

  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title={`Customize ${doctype}`}
        subtitle="Site-level changes. The app's DocType definition is not modified."
        breadcrumb={{ label: doctype, to: "/app/$doctype", params: { doctype } }}
        actions={
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                // Field overrides only: "__permissions" (the Role Permission Manager's) stays.
                setOverrides((o) => Object.fromEntries(Object.entries(o).filter(([k]) => k.startsWith("__"))));
                setClientScript("");
                setServerScript("");
              }}
            >
              <RotateCcw className="size-4" /> Reset
            </Button>
            <Button variant="outline" size="sm" onClick={() => exportIt.mutate()} disabled={exportIt.isPending}>
              <Download className="size-4" /> Export to app
            </Button>
            <Button size="sm" onClick={() => save.mutate()} disabled={save.isPending}>
              <Save className="size-4" /> Save
            </Button>
          </>
        }
      />
      <div className="flex-1 overflow-y-auto p-4 md:p-6">
        <Tabs defaultValue="fields">
          <TabsList>
            <TabsTrigger value="fields">Fields</TabsTrigger>
            <TabsTrigger value="client">Client script</TabsTrigger>
            <TabsTrigger value="server">Server script</TabsTrigger>
          </TabsList>
          <TabsContent value="fields">
            <div className="overflow-x-auto rounded-lg border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Field</TableHead>
                    <TableHead>Type</TableHead>
                    <TableHead className="text-center">Hidden</TableHead>
                    <TableHead className="text-center">Mandatory</TableHead>
                    <TableHead className="text-center">Read only</TableHead>
                    <TableHead>Default</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {dataFields(meta.data!).map((f) => (
                    <TableRow key={f.fieldname} className={overrides[f.fieldname] ? "bg-primary/5" : undefined}>
                      <TableCell>
                        <div className="font-medium">{fieldLabel(f)}</div>
                        <div className="font-mono text-xs text-muted-foreground">{f.fieldname}</div>
                      </TableCell>
                      <TableCell className="text-muted-foreground">{f.fieldtype}</TableCell>
                      {(["hidden", "reqd", "read_only"] as const).map((p) => (
                        <TableCell key={p} className="text-center">
                          <Checkbox
                            aria-label={`${f.fieldname} ${p}`}
                            checked={Boolean(get(f.fieldname, p, original(f, p)))}
                            onCheckedChange={(c) => put(f.fieldname, p, c === true, Boolean(original(f, p)))}
                          />
                        </TableCell>
                      ))}
                      <TableCell>
                        <Input
                          aria-label={`${f.fieldname} default`}
                          className="h-8"
                          value={String(get(f.fieldname, "default", original(f, "default") ?? "") ?? "")}
                          onChange={(e) => put(f.fieldname, "default", e.target.value, original(f, "default") ?? "")}
                        />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          </TabsContent>
          <TabsContent value="client" className="space-y-2">
            <Label htmlFor="cs">JavaScript run in the browser for this DocType's form and list</Label>
            <Textarea id="cs" rows={18} className="font-mono text-xs" value={clientScript} onChange={(e) => setClientScript(e.target.value)} placeholder={'loom.validate = function (doc) {\n  if (!doc.title) return "Title is required";\n};'} />
          </TabsContent>
          <TabsContent value="server" className="space-y-2">
            <Label htmlFor="ss">Rhai hooks run on the server (validate, before_save, on_submit, …). They always run with the user's permissions.</Label>
            <Textarea id="ss" rows={18} className="font-mono text-xs" value={serverScript} onChange={(e) => setServerScript(e.target.value)} placeholder={'fn validate(doc) {\n  if doc.amount < 0 { throw("Amount cannot be negative"); }\n}'} />
          </TabsContent>
        </Tabs>
      </div>
    </div>
  );
}
