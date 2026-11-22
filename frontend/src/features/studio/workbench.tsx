import { lazy, Suspense, useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { FileCode2, FilePlus2, GitCompare, Hammer, Loader2, PackageCheck, Play, Save, Send, Trash2, Upload, X } from "lucide-react";
import { toast } from "sonner";
import { PageHeader } from "@/components/shell/page-header";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { assistantApi } from "@/lib/api/assistant";
import { errorMessage } from "@/lib/api/client";
import { cn } from "@/lib/utils";
import { studioApi, studioKeys, type BuildResult, type Proposed } from "./api";
import { AgentChat } from "./agent-chat";
import { Inspector } from "./inspector";
import { DryRunReport } from "./proposal";
import { Simulators } from "./simulators";

const CodeEditor = lazy(() => import("./code-editor"));

function useAction<T>(fn: () => Promise<T>, done?: (out: T) => void) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: fn,
    onSuccess: (out) => done?.(out),
    onError: (e) => toast.error(errorMessage(e)),
    onSettled: () => void qc.invalidateQueries({ queryKey: ["studio"] }),
  });
}

export function Workbench({ session }: { session: string }) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const info = useQuery({ queryKey: studioKeys.session(session), queryFn: () => studioApi.session(session), retry: false });
  const files = useQuery({ queryKey: studioKeys.files(session), queryFn: () => studioApi.files(session) });
  const types = useQuery({ queryKey: studioKeys.types(session), queryFn: () => studioApi.types(session), staleTime: 60_000 });
  const installed = useQuery({ queryKey: studioKeys.installed(session), queryFn: () => studioApi.installed(session), retry: false });
  const assistant = useQuery({ queryKey: ["assistant-status"], queryFn: assistantApi.status, staleTime: 60_000 });

  const [path, setPath] = useState<string | null>(null);
  const [draft, setDraft] = useState<string | null>(null);
  const [compare, setCompare] = useState(false);
  const [build, setBuild] = useState<BuildResult | null>(null);
  const [proposed, setProposed] = useState<Proposed | null>(null);
  const [newFile, setNewFile] = useState<string | null>(null);
  const [panel, setPanel] = useState("builder");

  // Open plugin.json, or the first file, when the workspace loads.
  useEffect(() => {
    if (path || !files.data?.length) return;
    setPath(files.data.find((f) => f.path === "src/server.ts")?.path ?? files.data[0]!.path);
  }, [files.data, path]);

  const content = useQuery({
    queryKey: studioKeys.file(session, path ?? ""),
    queryFn: () => studioApi.read(session, path!),
    enabled: Boolean(path),
  });
  useEffect(() => setDraft(null), [path]);
  const value = draft ?? content.data ?? "";
  const dirty = draft !== null && draft !== content.data;

  const save = useAction(
    () => studioApi.write(session, path!, value),
    () => {
      qc.setQueryData(studioKeys.file(session, path!), value);
      setDraft(null);
    },
  );
  const remove = useAction(
    () => studioApi.remove(session, path!),
    () => setPath(null),
  );
  const create = useAction(
    () => studioApi.write(session, newFile!.trim(), ""),
    () => {
      setPath(newFile!.trim());
      setNewFile(null);
    },
  );
  const doBuild = useAction(
    async () => {
      if (dirty) await studioApi.write(session, path!, value);
      return studioApi.build(session);
    },
    (out) => {
      setBuild(out);
      if (out.ok) toast.success(`Built in ${out.ms} ms`);
      else setPanel("problems");
    },
  );
  const load = useAction(
    () => studioApi.load(session),
    (out) => {
      if (out.loaded) toast.success(`Loaded ${out.plugin} into the sandbox`);
      else toast.error(out.error ?? "It didn't load");
      setPanel("inspector");
    },
  );
  const tests = useAction(
    () => studioApi.tests(session),
    (r) => {
      const failed = r.tests.filter((t) => !t.passed).length;
      if (r.error) toast.error(r.error);
      else if (failed) toast.error(`${failed} of ${r.tests.length} tests failed`);
      else if (r.not_covered.length) toast.warning(`Passed, but nothing tests ${r.not_covered.join(", ")}`);
      else toast.success(`All ${r.tests.length} tests passed`);
      setPanel("inspector");
    },
  );
  const propose = useAction(
    () => studioApi.propose(session),
    (p) => setProposed(p),
  );
  const close = useAction(
    () => studioApi.close(session),
    () => void navigate({ to: "/app/studio" }),
  );

  if (info.error) {
    return (
      <div className="p-6 text-sm">
        <p className="text-destructive">{info.error.message}</p>
        <Link to="/app/studio" className="text-primary hover:underline">
          Back to Plugin Studio
        </Link>
      </div>
    );
  }

  const original = compare && path ? (installed.data?.files[path] ?? "") : null;
  const busy = doBuild.isPending || load.isPending || tests.isPending || propose.isPending;
  const errors = build?.errors ?? [];

  return (
    <div className="flex h-full min-h-0 flex-col">
      <PageHeader
        title={info.data?.title ?? "…"}
        breadcrumb={{ label: "Plugin Studio", to: "/app/studio" }}
        subtitle={
          installed.data
            ? `A new version of ${installed.data.plugin} ${installed.data.version}. Nothing here touches the site until you approve a changeset.`
            : "A sandbox with sample data and fake secrets. Nothing here touches the site until you approve a changeset."
        }
        badge={build && <Badge variant={build.ok ? "secondary" : "destructive"}>{build.ok ? "built" : `${build.errors.length} errors`}</Badge>}
        actions={
          <>
            <Button size="sm" variant="outline" onClick={() => doBuild.mutate()} disabled={busy}>
              {doBuild.isPending ? <Loader2 className="size-4 animate-spin" /> : <Hammer className="size-4" />} Build
            </Button>
            <Button size="sm" variant="outline" onClick={() => load.mutate()} disabled={busy}>
              <Upload className="size-4" /> Load
            </Button>
            <Button size="sm" variant="outline" onClick={() => tests.mutate()} disabled={busy}>
              {tests.isPending ? <Loader2 className="size-4 animate-spin" /> : <Play className="size-4" />} Run tests
            </Button>
            <Button size="sm" onClick={() => propose.mutate()} disabled={busy}>
              {propose.isPending ? <Loader2 className="size-4 animate-spin" /> : <PackageCheck className="size-4" />} Propose
            </Button>
            <Button size="sm" variant="ghost" onClick={() => close.mutate()} aria-label="Close the session">
              <X className="size-4" />
            </Button>
          </>
        }
      />

      {propose.error && (
        <Alert variant="destructive" className="rounded-none border-x-0 border-t-0" data-testid="propose-error">
          <AlertDescription>Not proposed: {propose.error.message}</AlertDescription>
        </Alert>
      )}

      <div className="flex min-h-0 flex-1 flex-col lg:flex-row">
        <nav className="flex shrink-0 flex-col border-b lg:w-56 lg:border-r lg:border-b-0" aria-label="Files">
          <div className="flex items-center justify-between px-3 py-2">
            <span className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Files</span>
            <Button size="icon" variant="ghost" className="size-7" onClick={() => setNewFile("src/")} aria-label="New file">
              <FilePlus2 className="size-4" />
            </Button>
          </div>
          <ul className="max-h-40 overflow-y-auto pb-2 lg:max-h-none lg:flex-1">
            {files.isLoading && <Skeleton className="mx-3 h-24" />}
            {files.data?.length === 0 && <li className="px-3 text-xs text-muted-foreground">No files yet. Ask the builder, or add one.</li>}
            {files.data?.map((f) => {
              const errs = errors.filter((e) => e.file === f.path).length;
              return (
                <li key={f.path}>
                  <button
                    type="button"
                    onClick={() => setPath(f.path)}
                    className={cn(
                      "flex w-full items-center gap-2 px-3 py-1 text-left font-mono text-xs hover:bg-muted",
                      f.path === path && "bg-muted font-medium",
                    )}
                  >
                    <FileCode2 className="size-3.5 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate">{f.path}</span>
                    {errs > 0 && <span className="text-destructive tabular-nums">{errs}</span>}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>

        <section className="flex min-h-[24rem] min-w-0 flex-1 flex-col" aria-label="Editor">
          {path ? (
            <>
              <div className="flex items-center gap-2 border-b px-3 py-1.5">
                <span className="min-w-0 flex-1 truncate font-mono text-xs">
                  {path}
                  {dirty && <span className="text-muted-foreground"> (unsaved)</span>}
                </span>
                {installed.data && (
                  <Button size="sm" variant={compare ? "secondary" : "ghost"} onClick={() => setCompare((c) => !c)}>
                    <GitCompare className="size-4" /> {installed.data.version}
                  </Button>
                )}
                <Button size="sm" variant="ghost" onClick={() => save.mutate()} disabled={!dirty || save.isPending}>
                  <Save className="size-4" /> Save
                </Button>
                <Button size="sm" variant="ghost" onClick={() => remove.mutate()} aria-label={`Delete ${path}`}>
                  <Trash2 className="size-4" />
                </Button>
              </div>
              <div className="min-h-0 flex-1">
                <Suspense fallback={<Skeleton className="m-3 h-64" />}>
                  <CodeEditor
                    path={path}
                    value={content.data ?? ""}
                    types={types.data}
                    errors={errors}
                    original={original}
                    onChange={(v) => setDraft(v)}
                    onSave={() => save.mutate()}
                  />
                </Suspense>
              </div>
            </>
          ) : (
            <p className="m-auto p-6 text-sm text-muted-foreground">Pick a file, or ask the builder to write the plugin.</p>
          )}
        </section>

        <aside className="flex min-h-[28rem] shrink-0 flex-col border-t lg:w-[28rem] lg:border-t-0 lg:border-l" aria-label="Builder and inspector">
          <Tabs value={panel} onValueChange={setPanel} className="flex min-h-0 flex-1 flex-col gap-0">
            <TabsList className="mx-2 mt-2">
              <TabsTrigger value="builder">
                <Send className="size-3.5" /> Builder
              </TabsTrigger>
              <TabsTrigger value="inspector">Inspector</TabsTrigger>
              <TabsTrigger value="simulate">Simulate</TabsTrigger>
              <TabsTrigger value="problems">
                Problems{errors.length > 0 && <span className="ml-1 text-destructive tabular-nums">{errors.length}</span>}
              </TabsTrigger>
              <TabsTrigger value="sandbox">Sandbox</TabsTrigger>
            </TabsList>
            <TabsContent value="builder" className="min-h-0 flex-1">
              <AgentChat session={session} enabled={assistant.data?.enabled ?? false} />
            </TabsContent>
            <TabsContent value="inspector" className="min-h-0 flex-1">
              <Inspector session={session} />
            </TabsContent>
            <TabsContent value="simulate" className="min-h-0 flex-1 overflow-y-auto">
              <Simulators session={session} info={info.data} />
            </TabsContent>
            <TabsContent value="problems" className="min-h-0 flex-1 overflow-y-auto">
              {!build && <p className="p-4 text-sm text-muted-foreground">Build to see problems.</p>}
              {build?.ok && <p className="p-4 text-sm">The last build passed: {build.outputs.join(", ")}.</p>}
              <ul className="divide-y text-sm" data-testid="problems">
                {errors.map((e, i) => (
                  <li key={i}>
                    <button
                      type="button"
                      className="w-full px-3 py-2 text-left hover:bg-muted"
                      onClick={() => e.file && files.data?.some((f) => f.path === e.file) && setPath(e.file)}
                    >
                      <span className="font-mono text-xs text-muted-foreground">
                        {e.file}
                        {e.line ? `:${e.line}:${e.col ?? 1}` : ""} {e.code}
                      </span>
                      <span className="block whitespace-pre-wrap">{e.message}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </TabsContent>
            <TabsContent value="sandbox" className="min-h-0 flex-1 overflow-y-auto">
              <SandboxPanel session={session} />
            </TabsContent>
          </Tabs>
        </aside>
      </div>

      <Dialog open={newFile !== null} onOpenChange={(o) => !o && setNewFile(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New file</DialogTitle>
            <DialogDescription>In plugin.json, README.md, src/, tests/, ui/, doctypes/, migrations/ or assets/.</DialogDescription>
          </DialogHeader>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              create.mutate();
            }}
          >
            <Input aria-label="Path" autoFocus value={newFile ?? ""} onChange={(e) => setNewFile(e.target.value)} />
            <DialogFooter className="mt-4">
              <Button type="submit" disabled={!newFile?.trim() || create.isPending}>
                Create
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog open={proposed !== null} onOpenChange={(o) => !o && setProposed(null)}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Proposed: {proposed?.title}</DialogTitle>
            <DialogDescription>
              Built, {proposed?.tests} tests passed and every registration tested. Review the changeset's permissions, then approve it to install.
            </DialogDescription>
          </DialogHeader>
          {proposed && <DryRunReport report={proposed.dry_run} />}
          <DialogFooter>
            {proposed && (
              <Button asChild>
                <Link to="/app/Changeset/$name" params={{ name: proposed.changeset }}>
                  Review changeset
                </Link>
              </Button>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/** The sandbox: its DocTypes and sample rows, fake secrets, and the hosts a
 * person approved for real HTTP. */
function SandboxPanel({ session }: { session: string }) {
  const info = useQuery({ queryKey: studioKeys.session(session), queryFn: () => studioApi.session(session) });
  const [host, setHost] = useState("");
  const approve = useAction(
    () => studioApi.approveHost(session, host),
    (out) => {
      toast.success(`Requests to ${out.approved} now leave the sandbox`);
      setHost("");
    },
  );
  const d = info.data;
  if (!d) return <Skeleton className="m-3 h-32" />;
  return (
    <div className="space-y-4 p-3 text-sm">
      <div>
        <h4 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Real HTTP</h4>
        <p className="text-xs text-muted-foreground">
          Every request is answered by a mock unless you approve its host here. Approving sends the plugin's requests, with its fake secrets, to that host.
        </p>
        <ul className="my-2 flex flex-wrap gap-1">
          {d.approved_hosts.length === 0 && <li className="text-xs">None approved.</li>}
          {d.approved_hosts.map((h) => (
            <li key={h}>
              <Badge variant="outline">{h}</Badge>
            </li>
          ))}
        </ul>
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            approve.mutate();
          }}
        >
          <Input placeholder="api.example.com" value={host} onChange={(e) => setHost(e.target.value)} aria-label="Host to approve" />
          <Button type="submit" size="sm" variant="outline" disabled={!host.trim() || approve.isPending}>
            Approve
          </Button>
        </form>
      </div>
      <div>
        <h4 className="text-xs font-medium tracking-wide text-muted-foreground uppercase">Sample data</h4>
        <p className="text-xs text-muted-foreground">
          {d.real_sample ? "An anonymised sample of the site's rows." : "Generated rows; nothing from the site."} {d.fake_secrets} fake secrets.
        </p>
        <ul className="mt-1 grid grid-cols-2 gap-x-4 text-xs">
          {d.doctypes.map((t) => (
            <li key={t.name} className="flex justify-between gap-2">
              <span className="truncate">{t.name}</span>
              <span className="text-muted-foreground tabular-nums">{t.rows}</span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
