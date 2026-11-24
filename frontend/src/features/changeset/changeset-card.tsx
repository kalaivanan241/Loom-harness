import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { AlertTriangle, CheckCircle2, ChevronUp, CopyPlus, ExternalLink, FlaskConical, Lock, Pencil, RotateCcw, ThumbsDown, ThumbsUp, Upload, XCircle } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { Spinner } from "@/components/shell/spinner";
import { changesetApi, changesetKeys, type ChangesetView } from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";
import { appKeys, metaKeys } from "@/lib/api/keys";
import { cn } from "@/lib/utils";
import { isSystemManager, useSession } from "@/stores/session";
import { lockNotices } from "./locks";
import { useUi } from "@/stores/ui";

export const STATUS_STYLE: Record<ChangesetView["status"], string> = {
  Draft: "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300",
  Approved: "bg-blue-100 text-blue-800 dark:bg-blue-500/15 dark:text-blue-300",
  Applied: "bg-emerald-100 text-emerald-800 dark:bg-emerald-500/15 dark:text-emerald-300",
  "Rolled Back": "bg-muted text-muted-foreground",
  Rejected: "bg-red-100 text-red-800 dark:bg-red-500/15 dark:text-red-300",
};

/** Review a changeset: diff, SQL, tests and operations, with the actions
 * its status allows. Used in the assistant panel and on its own page.
 * `onDrafted` gets a new draft made from this one (*Draft again*); without
 * it, the page moves to the draft. */
export function ChangesetCard({
  name,
  compact = false,
  onDrafted,
  onCollapse,
}: {
  name: string;
  compact?: boolean;
  onDrafted?: (name: string) => void;
  /** Shows a button that folds the card back into a line. */
  onCollapse?: () => void;
}) {
  const qc = useQueryClient();
  const { user, roles } = useSession();
  const manager = isSystemManager(roles, user);
  const setAssistantOpen = useUi((s) => s.setAssistantOpen);
  const q = useQuery({ queryKey: changesetKeys.one(name), queryFn: () => changesetApi.get(name), enabled: manager });
  const [confirmDestructive, setConfirmDestructive] = useState(false);
  const [editing, setEditing] = useState(false);
  const navigate = useNavigate();

  const again = useMutation({
    mutationFn: () => changesetApi.draftAgain(name),
    onSuccess: (draft) => {
      qc.setQueryData(changesetKeys.one(draft.name), draft);
      toast.success(`${draft.name} has ${name}'s changes: run its tests, approve and apply it`);
      if (onDrafted) onDrafted(draft.name);
      else void navigate({ to: "/app/Changeset/$name", params: { name: draft.name } });
    },
    onError: (e) => toast.error(errorMessage(e)),
  });

  const act = useMutation({
    mutationFn: async (kind: "test" | "approve" | "reject" | "apply" | "rollback") => {
      switch (kind) {
        case "test":
          return changesetApi.test(name);
        case "approve":
          return changesetApi.approve(name);
        case "reject":
          return changesetApi.reject(name);
        case "apply":
          return changesetApi.apply(name, confirmDestructive);
        case "rollback":
          return changesetApi.rollback(name, confirmDestructive);
      }
    },
    onSuccess: async (cs, kind) => {
      qc.setQueryData(changesetKeys.one(name), cs);
      if (kind === "apply" || kind === "rollback") {
        await Promise.all([
          qc.invalidateQueries({ queryKey: appKeys.apps }),
          qc.invalidateQueries({ queryKey: metaKeys.all }),
        ]);
      }
      toast.success(
        { test: "Tests finished", approve: "Approved", reject: "Rejected", apply: "Applied", rollback: "Rolled back" }[kind],
      );
    },
    onError: (e) => toast.error(errorMessage(e)),
  });

  if (!manager) {
    return <p className="text-sm text-muted-foreground">Changeset {name} is waiting for a System Manager's review.</p>;
  }
  if (q.isPending) return <Spinner className="h-24" />;
  if (q.error) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{errorMessage(q.error)}</AlertDescription>
      </Alert>
    );
  }
  const cs = q.data!;
  const failed = cs.test_results.filter((t) => !t.passed).length;
  const busy = act.isPending || again.isPending;
  const testsOk = !cs.has_tests || cs.tests_passed;

  return (
    <div className={cn("rounded-xl border bg-card", compact ? "text-sm" : "")} data-testid="changeset-card">
      <div className="flex flex-wrap items-center gap-2 border-b px-4 py-3">
        <div className="min-w-0 flex-1">
          <Link to="/app/Changeset/$name" params={{ name }} className="font-medium hover:underline">
            {cs.title}
          </Link>
          <p className="text-xs text-muted-foreground">
            {cs.name} · proposed by {cs.proposed_by}
            {cs.approved_by ? ` · approved by ${cs.approved_by}` : ""}
          </p>
        </div>
        <Badge variant="secondary" className={STATUS_STYLE[cs.status]} data-testid="changeset-status">
          {cs.status}
        </Badge>
        {onCollapse && (
          <Button variant="ghost" size="icon" className="size-7" aria-label="Fold the changeset" onClick={onCollapse}>
            <ChevronUp className="size-4" />
          </Button>
        )}
      </div>

      <div className="space-y-3 px-4 py-3">
        <div className="flex flex-wrap gap-2 text-xs">
          <Badge variant="outline">{cs.operations.length} changes</Badge>
          {cs.has_tests &&
            (cs.test_results.length === 0 ? (
              <Badge variant="outline">Tests not run</Badge>
            ) : failed === 0 ? (
              <Badge variant="outline" className="border-emerald-500/40 text-emerald-700 dark:text-emerald-300">
                <CheckCircle2 className="size-3" /> {cs.test_results.length} tests pass
              </Badge>
            ) : (
              <Badge variant="outline" className="border-destructive/40 text-destructive">
                <XCircle className="size-3" /> {failed} of {cs.test_results.length} tests fail
              </Badge>
            ))}
          {cs.destructive && (
            <Badge variant="outline" className="border-destructive/40 text-destructive">
              <AlertTriangle className="size-3" /> Destructive
            </Badge>
          )}
        </div>

        {(cs.status === "Draft" || cs.status === "Approved") && lockNotices(cs.diff).length > 0 && (
          <Alert data-testid="changeset-locks">
            <Lock className="size-4" />
            <AlertDescription>
              <ul className="space-y-0.5">
                {lockNotices(cs.diff).map((line) => (
                  <li key={line}>{line}.</li>
                ))}
              </ul>
              <span className="text-xs">Apply it when the site is quiet.</span>
            </AlertDescription>
          </Alert>
        )}

        <Tabs defaultValue="diff">
          <TabsList>
            <TabsTrigger value="diff">Changes</TabsTrigger>
            <TabsTrigger value="sql">SQL</TabsTrigger>
            {cs.has_tests && <TabsTrigger value="tests">Tests</TabsTrigger>}
          </TabsList>
          <TabsContent value="diff">
            <pre className={cn("overflow-auto rounded-md bg-muted p-3 font-mono text-xs leading-relaxed", compact ? "max-h-64" : "max-h-[60vh]")}>
              {cs.diff.split("\n").map((line, i) => (
                <span
                  key={i}
                  className={cn(
                    "block",
                    line.trimStart().startsWith("+") && "text-emerald-700 dark:text-emerald-400",
                    line.trimStart().startsWith("-") && "text-red-700 dark:text-red-400",
                    line.includes("DESTRUCTIVE") && "font-semibold",
                  )}
                >
                  {line || " "}
                </span>
              ))}
            </pre>
          </TabsContent>
          <TabsContent value="sql">
            <pre className={cn("overflow-auto rounded-md bg-muted p-3 font-mono text-xs", compact ? "max-h-64" : "max-h-[60vh]")}>
              {cs.migration_preview || "No schema changes"}
            </pre>
          </TabsContent>
          <TabsContent value="tests">
            <ul className="space-y-1.5">
              {cs.test_results.length === 0 && <li className="text-xs text-muted-foreground">Run the tests to see results.</li>}
              {cs.test_results.map((t, i) => (
                <li key={i} className="flex gap-2 text-xs">
                  {t.passed ? <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-emerald-600" /> : <XCircle className="mt-0.5 size-3.5 shrink-0 text-destructive" />}
                  <span>
                    <span className="font-medium">{t.script}</span>: {t.name}
                    {!t.passed && <span className="block text-muted-foreground">{t.message}</span>}
                  </span>
                </li>
              ))}
            </ul>
          </TabsContent>
        </Tabs>

        {cs.destructive && (cs.status === "Approved" || cs.status === "Applied") && (
          <label className="flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/5 p-2 text-xs">
            <Checkbox checked={confirmDestructive} onCheckedChange={(c) => setConfirmDestructive(c === true)} className="mt-0.5" />
            I understand this drops columns or tables and their data.
          </label>
        )}

        <div className="flex flex-wrap gap-2">
          {cs.status === "Draft" && (
            <>
              {cs.has_tests && (
                <Button size="sm" variant="outline" disabled={busy} onClick={() => act.mutate("test")}>
                  <FlaskConical className="size-4" /> Run tests
                </Button>
              )}
              <Button size="sm" variant="outline" disabled={busy} onClick={() => setEditing(true)}>
                <Pencil className="size-4" /> Edit
              </Button>
              <Button size="sm" variant="outline" disabled={busy} onClick={() => act.mutate("reject")}>
                <ThumbsDown className="size-4" /> Reject
              </Button>
              <Button size="sm" disabled={busy || !testsOk} onClick={() => act.mutate("approve")} title={testsOk ? undefined : "Run the tests first"}>
                <ThumbsUp className="size-4" /> Approve
              </Button>
            </>
          )}
          {cs.status === "Approved" && (
            <>
              <Button size="sm" variant="outline" disabled={busy} onClick={() => act.mutate("reject")}>
                <ThumbsDown className="size-4" /> Reject
              </Button>
              <Button size="sm" disabled={busy || (cs.destructive && !confirmDestructive)} onClick={() => act.mutate("apply")}>
                <Upload className="size-4" /> Apply
              </Button>
            </>
          )}
          {cs.status === "Applied" && (
            <>
              {cs.apps.map((app) => (
                <Button key={app} size="sm" asChild>
                  <Link to="/app/$doctype" params={{ doctype: app }} onClick={() => setAssistantOpen(false)}>
                    <ExternalLink className="size-4" /> Open {app}
                  </Link>
                </Button>
              ))}
              <Button size="sm" variant="outline" disabled={busy} onClick={() => act.mutate("rollback")}>
                <RotateCcw className="size-4" /> Roll back
              </Button>
            </>
          )}
          {(cs.status === "Rolled Back" || cs.status === "Rejected") && (
            <Button size="sm" variant="outline" disabled={busy} onClick={() => again.mutate()}>
              <CopyPlus className="size-4" /> Draft again
            </Button>
          )}
        </div>
        {cs.status === "Applied" && !confirmDestructive && (
          <p className="text-xs text-muted-foreground">Rolling back tables this changeset created drops them; tick the box above when shown.</p>
        )}
        {(cs.status === "Rolled Back" || cs.status === "Rejected") && (
          <p className="text-xs text-muted-foreground">
            {cs.status === "Rolled Back" ? "Rolled back" : "Rejected"} for good. Draft again copies its changes into a new changeset to test,
            approve and apply.
          </p>
        )}
      </div>

      {editing && <EditOperations cs={cs} onClose={() => setEditing(false)} />}
    </div>
  );
}

function EditOperations({ cs, onClose }: { cs: ChangesetView; onClose: () => void }) {
  const qc = useQueryClient();
  const [text, setText] = useState(JSON.stringify(cs.operations, null, 2));
  const [error, setError] = useState("");
  const save = useMutation({
    mutationFn: async () => {
      let ops: unknown;
      try {
        ops = JSON.parse(text);
      } catch (e) {
        throw new Error(`Not valid JSON: ${errorMessage(e)}`);
      }
      if (!Array.isArray(ops)) throw new Error("The operations must be a JSON array");
      return changesetApi.setOperations(cs.name, ops);
    },
    onSuccess: (next) => {
      qc.setQueryData(changesetKeys.one(cs.name), next);
      toast.success("Changeset updated; run the tests again before approving");
      onClose();
    },
    onError: (e) => setError(errorMessage(e)),
  });
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle>Edit {cs.name}</DialogTitle>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <Textarea aria-label="Operations" className="h-[55vh] font-mono text-xs" value={text} onChange={(e) => setText(e.target.value)} />
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button onClick={() => save.mutate()} disabled={save.isPending}>
            Save changes
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
