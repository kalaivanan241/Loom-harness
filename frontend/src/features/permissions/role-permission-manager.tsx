import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Plus, RotateCcw, Save, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { PageHeader } from "@/components/shell/page-header";
import { Spinner } from "@/components/shell/spinner";
import { errorMessage } from "@/lib/api/client";
import { appKeys, metaKeys } from "@/lib/api/keys";
import { doctypesQuery } from "@/lib/api/queries";
import { api } from "@/lib/api/resource";
import type { DocPermMeta, RolePermEntry } from "@/lib/api/types";

const BASE = ["read", "write", "create", "delete"] as const;
const SUBMIT = ["submit", "cancel", "amend"] as const;

function rule(role: string): DocPermMeta {
  return { role, permlevel: 0, read: true, write: false, create: false, delete: false, submit: false, cancel: false, amend: false, report: false, export: false, print: false, email: false, share: false, if_owner: false };
}

export function RolePermissionManager({ doctype }: { doctype?: string }) {
  const navigate = useNavigate();
  const doctypes = useQuery(doctypesQuery);
  return (
    <div className="flex h-full flex-col">
      <PageHeader title="Role Permission Manager" subtitle="Site-level permission rules; reset returns to the app's defaults" />
      <div className="flex-1 overflow-y-auto p-4 md:p-6">
        <Tabs defaultValue="doctype">
          <TabsList>
            <TabsTrigger value="doctype">By DocType</TabsTrigger>
            <TabsTrigger value="role">By role</TabsTrigger>
          </TabsList>
          <TabsContent value="doctype" className="space-y-4">
            <Select value={doctype ?? ""} onValueChange={(v) => void navigate({ to: "/app/role-permission-manager/$doctype", params: { doctype: v } })}>
              <SelectTrigger className="w-72" aria-label="DocType">
                <SelectValue placeholder="Select a DocType" />
              </SelectTrigger>
              <SelectContent>
                {(doctypes.data ?? []).filter((d) => !d.isChildTable && d.name !== "DocType").map((d) => (
                  <SelectItem key={d.name} value={d.name}>
                    {d.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {doctype && <ByDoctype key={doctype} doctype={doctype} />}
          </TabsContent>
          <TabsContent value="role">
            <ByRole />
          </TabsContent>
        </Tabs>
      </div>
    </div>
  );
}

function RuleTable({ rules, setRules, submittable, roles, showDoctype }: {
  rules: Array<DocPermMeta & { doctype?: string }>;
  setRules: (r: Array<DocPermMeta & { doctype?: string }>) => void;
  submittable: (r: DocPermMeta & { doctype?: string }) => boolean;
  roles: string[];
  showDoctype?: boolean;
}) {
  const cols = [...BASE, ...SUBMIT];
  const update = (i: number, patch: Partial<DocPermMeta>) => setRules(rules.map((r, j) => (j === i ? { ...r, ...patch } : r)));
  return (
    <div className="overflow-x-auto rounded-lg border">
      <Table>
        <TableHeader>
          <TableRow>
            {showDoctype ? <TableHead>DocType</TableHead> : <TableHead>Role</TableHead>}
            <TableHead>Level</TableHead>
            {cols.map((c) => (
              <TableHead key={c} className="text-center capitalize">
                {c}
              </TableHead>
            ))}
            <TableHead className="text-center">Only own</TableHead>
            <TableHead />
          </TableRow>
        </TableHeader>
        <TableBody>
          {rules.length === 0 ? (
            <TableRow>
              <TableCell colSpan={cols.length + 4} className="h-16 text-center text-sm text-muted-foreground">
                No rules
              </TableCell>
            </TableRow>
          ) : (
            rules.map((r, i) => (
              <TableRow key={i}>
                <TableCell>
                  {showDoctype ? (
                    <span className="font-medium">{r.doctype}</span>
                  ) : (
                    <Select value={r.role} onValueChange={(v) => update(i, { role: v })}>
                      <SelectTrigger size="sm" className="w-44" aria-label="Role">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {[...new Set([r.role, ...roles])].map((x) => (
                          <SelectItem key={x} value={x}>
                            {x}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </TableCell>
                <TableCell>
                  <Input aria-label="Level" type="number" min={0} max={9} className="h-8 w-16" value={r.permlevel} onChange={(e) => update(i, { permlevel: Number(e.target.value) || 0 })} />
                </TableCell>
                {cols.map((c) => (
                  <TableCell key={c} className="text-center">
                    {(SUBMIT as readonly string[]).includes(c) && !submittable(r) ? (
                      <span className="text-muted-foreground">–</span>
                    ) : (
                      <Checkbox aria-label={c} checked={r[c]} onCheckedChange={(v) => update(i, { [c]: v === true })} />
                    )}
                  </TableCell>
                ))}
                <TableCell className="text-center">
                  <Checkbox aria-label="Only own documents" checked={r.if_owner} onCheckedChange={(v) => update(i, { if_owner: v === true })} />
                </TableCell>
                <TableCell>
                  <Button variant="ghost" size="icon" className="size-7" aria-label="Remove rule" onClick={() => setRules(rules.filter((_, j) => j !== i))}>
                    <Trash2 className="size-3.5" />
                  </Button>
                </TableCell>
              </TableRow>
            ))
          )}
        </TableBody>
      </Table>
    </div>
  );
}

function ByDoctype({ doctype }: { doctype: string }) {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: appKeys.rolePermissions(doctype), queryFn: () => api.rolePermissions(doctype) });
  const [rules, setRules] = useState<DocPermMeta[]>([]);
  useEffect(() => {
    if (q.data) setRules((q.data.override_permissions ?? q.data.default_permissions).map((r) => ({ ...rule(r.role), ...r })));
  }, [q.data]);
  const refresh = () => Promise.all([qc.invalidateQueries({ queryKey: appKeys.rolePermissions(doctype) }), qc.invalidateQueries({ queryKey: metaKeys.doctype(doctype) })]);
  const save = useMutation({ mutationFn: () => api.saveRolePermissions(doctype, rules), onSuccess: async () => { toast.success("Permissions saved"); await refresh(); }, onError: (e) => toast.error(errorMessage(e)) });
  const reset = useMutation({ mutationFn: () => api.resetRolePermissions(doctype), onSuccess: async () => { toast.success("Reset to the app's defaults"); await refresh(); }, onError: (e) => toast.error(errorMessage(e)) });

  if (q.isPending) return <Spinner className="h-32" />;
  const d = q.data!;
  return (
    <div className="space-y-3">
      <div className="flex items-center gap-2">
        {d.override_permissions ? <Badge>Customized</Badge> : <Badge variant="secondary">App defaults</Badge>}
        <div className="ml-auto flex gap-2">
          {d.override_permissions && (
            <Button variant="outline" size="sm" onClick={() => reset.mutate()} disabled={reset.isPending}>
              <RotateCcw className="size-4" /> Reset to defaults
            </Button>
          )}
          <Button size="sm" onClick={() => save.mutate()} disabled={save.isPending}>
            <Save className="size-4" /> Save
          </Button>
        </div>
      </div>
      <RuleTable rules={rules} setRules={setRules} submittable={() => d.is_submittable} roles={d.roles} />
      <Button variant="outline" size="sm" onClick={() => setRules([...rules, rule(d.roles[0] ?? "All")])}>
        <Plus className="size-4" /> Add rule
      </Button>
    </div>
  );
}

function ByRole() {
  const [role, setRole] = useState("");
  const [roleInput, setRoleInput] = useState("");
  const q = useQuery({ queryKey: appKeys.roleView(role), queryFn: () => api.permissionsByRole(role), enabled: Boolean(role) });
  const [rules, setRules] = useState<RolePermEntry[]>([]);
  useEffect(() => {
    if (q.data) setRules(q.data.permissions.map((p) => ({ ...p })));
  }, [q.data]);

  const save = useMutation({
    mutationFn: async () => {
      // Each DocType's rule list = its rules for other roles + the edited rules for this role.
      for (const dt of new Set(rules.map((r) => r.doctype))) {
        const cur = await api.rolePermissions(dt);
        const others = (cur.override_permissions ?? cur.default_permissions).filter((p) => p.role !== role);
        const mine = rules.filter((r) => r.doctype === dt).map(({ doctype: _d, is_submittable: _s, ...p }) => p);
        await api.saveRolePermissions(dt, [...others, ...mine]);
      }
    },
    onSuccess: () => toast.success(`Permissions for ${role} saved`),
    onError: (e) => toast.error(errorMessage(e)),
  });

  return (
    <div className="space-y-3">
      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          setRole(roleInput.trim());
        }}
      >
        <Input aria-label="Role" className="w-72" value={roleInput} onChange={(e) => setRoleInput(e.target.value)} placeholder="Role name, e.g. Accounts User" list="known-roles" />
        <datalist id="known-roles">
          {(q.data?.roles ?? []).map((r) => (
            <option key={r} value={r} />
          ))}
        </datalist>
        <Button type="submit" variant="outline" size="sm">
          Load
        </Button>
        {role && (
          <Button type="button" size="sm" className="ml-auto" onClick={() => save.mutate()} disabled={save.isPending}>
            <Save className="size-4" /> Save
          </Button>
        )}
      </form>
      {q.isFetching ? (
        <Spinner className="h-32" />
      ) : role ? (
        <RuleTable rules={rules} setRules={(r) => setRules(r as RolePermEntry[])} submittable={(r) => Boolean((r as RolePermEntry).is_submittable)} roles={[]} showDoctype />
      ) : (
        <p className="text-sm text-muted-foreground">Enter a role to see every DocType it has access to</p>
      )}
    </div>
  );
}
