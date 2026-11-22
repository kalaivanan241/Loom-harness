import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { FlaskConical, Plus } from "lucide-react";
import { PageHeader } from "@/components/shell/page-header";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { pluginsQuery } from "@/features/plugins/api";
import { sessionsQuery, studioApi, studioKeys, type StudioSessionRow } from "./api";

const NEW = "__new__";

export function SessionList() {
  const sessions = useQuery(sessionsQuery);
  const [open, setOpen] = useState(false);
  const active = sessions.data?.filter((s) => s.status === "open") ?? [];
  const past = sessions.data?.filter((s) => s.status !== "open") ?? [];
  return (
    <div className="flex h-full flex-col">
      <PageHeader
        title="Plugin Studio"
        breadcrumb={{ label: "Plugins", to: "/app/plugins" }}
        subtitle="Build a plugin in a sandbox with sample data, test it, and propose it as a changeset."
        actions={
          <Button size="sm" onClick={() => setOpen(true)}>
            <Plus className="size-4" /> New session
          </Button>
        }
      />
      <div className="mx-auto w-full max-w-5xl flex-1 space-y-6 overflow-y-auto p-4 md:p-6">
        {sessions.error && <p className="text-sm text-destructive">{sessions.error.message}</p>}
        {sessions.isLoading && <Skeleton className="h-32 w-full" />}
        {sessions.data && active.length === 0 && (
          <div className="rounded-md border border-dashed p-8 text-center text-sm text-muted-foreground">
            <FlaskConical className="mx-auto mb-2 size-8" />
            No open sessions. A site has room for three at a time; a session closes itself after a day idle.
          </div>
        )}
        {active.length > 0 && <Sessions title="Open" rows={active} />}
        {past.length > 0 && <Sessions title="Closed" rows={past} />}
      </div>
      <NewSession open={open} onOpenChange={setOpen} />
    </div>
  );
}

function Sessions({ title, rows }: { title: string; rows: StudioSessionRow[] }) {
  return (
    <section>
      <h2 className="mb-2 text-xs font-medium tracking-wide text-muted-foreground uppercase">{title}</h2>
      <div className="overflow-x-auto rounded-md border">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Session</TableHead>
              <TableHead>Plugin</TableHead>
              <TableHead>Sample</TableHead>
              <TableHead>Last active</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((s) => (
              <TableRow key={s.id}>
                <TableCell>
                  {s.status === "open" ? (
                    <Link to="/app/studio/$session" params={{ session: s.id }} className="font-medium hover:text-primary hover:underline">
                      {s.title}
                    </Link>
                  ) : (
                    <span className="text-muted-foreground">{s.title}</span>
                  )}
                  {s.status === "failed" && (
                    <Badge variant="destructive" className="ml-2">
                      failed
                    </Badge>
                  )}
                </TableCell>
                <TableCell>{s.plugin ?? <span className="text-muted-foreground">new</span>}</TableCell>
                <TableCell>{s.real_sample ? "anonymised site rows" : "generated"}</TableCell>
                <TableCell className="tabular-nums">{new Date(s.last_active).toLocaleString()}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </section>
  );
}

function NewSession({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const plugins = useQuery({ ...pluginsQuery, enabled: open });
  const [title, setTitle] = useState("");
  const [plugin, setPlugin] = useState(NEW);
  const [realSample, setRealSample] = useState(false);
  const qc = useQueryClient();
  const navigate = useNavigate();
  const create = useMutation({
    mutationFn: () =>
      studioApi.open({
        title: title.trim() || (plugin === NEW ? "New plugin" : `${plugin}, next version`),
        plugin: plugin === NEW ? null : plugin,
        real_sample: realSample,
      }),
    onSuccess: (id) => {
      void qc.invalidateQueries({ queryKey: studioKeys.sessions });
      onOpenChange(false);
      void navigate({ to: "/app/studio/$session", params: { session: id } });
    },
  });
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>New Studio session</DialogTitle>
          <DialogDescription>A private sandbox: a copy of the site's DocTypes with sample rows, fake secrets, and HTTP mocked.</DialogDescription>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            create.mutate();
          }}
        >
          <div className="grid gap-1">
            <Label htmlFor="studio-title">Title</Label>
            <Input id="studio-title" placeholder="Overdue invoice reminders" value={title} onChange={(e) => setTitle(e.target.value)} />
          </div>
          <div className="grid gap-1">
            <Label>Start from</Label>
            <Select value={plugin} onValueChange={setPlugin}>
              <SelectTrigger aria-label="Start from">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NEW}>A new plugin</SelectItem>
                {plugins.data?.map((p) => (
                  <SelectItem key={p.name} value={p.name}>
                    {p.name} {p.version} (a new version)
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="flex items-start gap-3">
            <Switch id="studio-real" checked={realSample} onCheckedChange={setRealSample} />
            <Label htmlFor="studio-real" className="grid gap-0.5 font-normal">
              <span>Use an anonymised sample of the site's rows</span>
              <span className="text-xs text-muted-foreground">
                The newest rows of each DocType, with every text field (names, emails, phone numbers) replaced. Numbers, dates and links stay real, and the builder can read them.
              </span>
            </Label>
          </div>
          {create.error && <p className="text-sm text-destructive">{create.error.message}</p>}
          <DialogFooter>
            <Button type="submit" disabled={create.isPending}>
              {create.isPending ? "Making the sandbox…" : "Open session"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
