import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { Upload } from "lucide-react";
import { useRef, useState } from "react";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import {
  catalogQuery,
  installFromCatalog,
  installPackage,
  pluginKeys,
  uploadPackage,
  type CatalogEntry,
  type Drafted,
  type PackageInfo,
  type Uploaded,
} from "./api";

/** The plugins built into Loom, to install with one changeset each. */
export function AvailablePlugins() {
  const { data, isLoading, error } = useQuery(catalogQuery);
  const [chosen, setChosen] = useState<CatalogEntry | null>(null);

  if (error) return <p className="text-sm text-destructive">{error.message}</p>;
  if (isLoading || !data) return <Skeleton className="h-40 w-full" />;
  return (
    <>
      <ul className="grid gap-3 sm:grid-cols-2" aria-label="Available plugins">
        {data.map((p) => (
          <li key={p.name} className="flex flex-col gap-3 rounded-md border bg-card p-4" data-testid={`catalog-${p.name}`}>
            <div className="flex items-baseline justify-between gap-2">
              <h3 className="font-medium">{p.title}</h3>
              <span className="text-xs tabular-nums text-muted-foreground">{p.version}</span>
            </div>
            {p.description && <p className="flex-1 text-sm text-muted-foreground">{p.description}</p>}
            <div className="flex flex-wrap items-center gap-2">
              <CatalogAction entry={p} onChoose={() => setChosen(p)} />
            </div>
          </li>
        ))}
      </ul>
      <InstallDialog
        info={chosen}
        onClose={() => setChosen(null)}
        install={() => installFromCatalog(chosen!.name)}
        upgrades={chosen?.action === "upgrade" ? chosen.installed : null}
      />
    </>
  );
}

function CatalogAction({ entry, onChoose }: { entry: CatalogEntry; onChoose: () => void }) {
  if (entry.pending) {
    return (
      <>
        <Badge variant="secondary">Waiting for approval</Badge>
        <Button size="sm" variant="outline" asChild>
          <Link to="/app/Changeset/$name" params={{ name: entry.pending }}>
            Review changeset
          </Link>
        </Button>
      </>
    );
  }
  if (entry.action === "installed") {
    return (
      <>
        <Badge variant="secondary">Installed {entry.installed}</Badge>
        <Button size="sm" variant="ghost" asChild>
          <Link to="/app/plugins/$name" params={{ name: entry.name }}>
            Open
          </Link>
        </Button>
      </>
    );
  }
  return (
    <Button size="sm" onClick={onChoose}>
      {entry.action === "upgrade" ? `Upgrade from ${entry.installed}` : "Install"}
    </Button>
  );
}

/** Upload a .loomplugin file, then review and install it like a built-in one. */
export function UploadPackage() {
  const input = useRef<HTMLInputElement>(null);
  const [uploaded, setUploaded] = useState<Uploaded | null>(null);
  const upload = useMutation({
    mutationFn: uploadPackage,
    onSuccess: setUploaded,
    onError: (e) => toast.error(e.message),
  });
  return (
    <>
      <input
        ref={input}
        type="file"
        accept=".loomplugin"
        className="hidden"
        aria-label="Plugin package"
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file) upload.mutate(file);
        }}
      />
      <Button size="sm" variant="outline" disabled={upload.isPending} onClick={() => input.current?.click()}>
        <Upload className="size-4" /> {upload.isPending ? "Uploading…" : "Upload package"}
      </Button>
      <InstallDialog info={uploaded} onClose={() => setUploaded(null)} install={() => installPackage(uploaded!.sha256)} signature={uploaded?.signature} />
    </>
  );
}

function signatureLine(s: Uploaded["signature"]): string {
  switch (s.status) {
    case "signed":
      return `Signed by ${s.publisher}.`;
    case "untrusted":
      return `Signed with a key this site doesn't trust (${s.fingerprint}).`;
    default:
      return "Not signed: install it only if you trust where it came from.";
  }
}

/** What a package may do, before a changeset installs it. */
function InstallDialog({
  info,
  onClose,
  install,
  upgrades = null,
  signature,
}: {
  info: PackageInfo | null;
  onClose: () => void;
  install: () => Promise<Drafted>;
  upgrades?: string | null;
  signature?: Uploaded["signature"];
}) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const draft = useMutation({
    mutationFn: install,
    onSuccess: (d) => {
      void qc.invalidateQueries({ queryKey: pluginKeys.catalog });
      toast.success(`Drafted “${d.title}”. Run its tests and approve it to install.`);
      onClose();
      void navigate({ to: "/app/Changeset/$name", params: { name: d.changeset } });
    },
    onError: (e) => toast.error(e.message),
  });
  return (
    <Dialog open={info !== null} onOpenChange={(open) => !open && onClose()}>
      {info && (
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {upgrades ? `Upgrade ${info.title} from ${upgrades} to ${info.version}?` : `Install ${info.title} ${info.version}?`}
            </DialogTitle>
            <DialogDescription>
              {info.description ?? info.name} This drafts a changeset: its tests run on this site before you approve it.
            </DialogDescription>
          </DialogHeader>
          <section className="flex flex-col gap-2 text-sm">
            <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">It will be able to</h4>
            {info.permissions.length === 0 ? (
              <p className="text-muted-foreground">Nothing beyond its own data.</p>
            ) : (
              <ul className="flex flex-col gap-1.5">
                {info.permissions.map((p) => (
                  <li key={p.permission}>
                    {p.description}
                    <code className="ml-2 text-xs text-muted-foreground">{p.permission}</code>
                  </li>
                ))}
              </ul>
            )}
          </section>
          {info.doctypes.length > 0 && (
            <section className="flex flex-col gap-2 text-sm">
              <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">It adds</h4>
              <p>{info.doctypes.join(", ")}</p>
            </section>
          )}
          {signature && <p className="text-sm text-muted-foreground">{signatureLine(signature)}</p>}
          <DialogFooter>
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button disabled={draft.isPending} onClick={() => draft.mutate()}>
              {draft.isPending ? "Drafting…" : "Draft changeset"}
            </Button>
          </DialogFooter>
        </DialogContent>
      )}
    </Dialog>
  );
}
