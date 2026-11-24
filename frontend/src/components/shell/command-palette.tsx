import { useEffect } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { FilePlus2, FlaskConical, LayoutGrid, List, Lock, Puzzle, Sparkles, Table2, Wrench } from "lucide-react";
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { pluginUiQuery } from "@/features/plugins/ui-api";
import { appsQuery, doctypesQuery } from "@/lib/api/queries";
import { useUi } from "@/stores/ui";
import { useSession, isSystemManager } from "@/stores/session";

/** Ctrl/Cmd+K: jump to an app, a DocType list, a new document or a tool. */
export function CommandPalette() {
  const open = useUi((s) => s.commandOpen);
  const setOpen = useUi((s) => s.setCommandOpen);
  const navigate = useNavigate();
  const { user, roles } = useSession();
  const apps = useQuery({ ...appsQuery, enabled: open });
  const doctypes = useQuery({ ...doctypesQuery, enabled: open });
  const pluginPages = useQuery({ ...pluginUiQuery, enabled: open });

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      // A code editor has Ctrl+K chords of its own (Monaco's show hover,
      // comment lines…): leave them to it.
      const inEditor = e.target instanceof Element && e.target.closest(".monaco-editor");
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k" && !inEditor) {
        e.preventDefault();
        setOpen(!useUi.getState().commandOpen);
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setOpen]);

  const go = (fn: () => Promise<void>) => {
    setOpen(false);
    void fn();
  };
  const lists = (doctypes.data ?? []).filter((d) => !d.isChildTable);

  return (
    <CommandDialog open={open} onOpenChange={setOpen} title="Go to" description="Search apps, lists and tools">
      <CommandInput placeholder="Search apps, DocTypes and tools…" />
      <CommandList>
        <CommandEmpty>Nothing found</CommandEmpty>
        <CommandGroup heading="Apps">
          {(apps.data ?? []).map((a) => (
            <CommandItem key={a.name} value={`app ${a.title} ${a.name}`} onSelect={() => go(() => navigate({ to: "/app/$doctype", params: { doctype: a.name } }))}>
              <LayoutGrid /> {a.title || a.name}
            </CommandItem>
          ))}
        </CommandGroup>
        {(pluginPages.data?.data ?? []).some((e) => e.kind === "page") && (
          <CommandGroup heading="Plugin pages">
            {(pluginPages.data?.data ?? [])
              .filter((e) => e.kind === "page")
              .map((e) => (
                <CommandItem
                  key={`${e.plugin}/${e.key}`}
                  value={`page ${e.title} ${e.plugin}`}
                  onSelect={() => go(() => navigate({ to: "/app/p/$namespace/$", params: { namespace: e.namespace, _splat: e.key } }))}
                >
                  <Puzzle /> {e.title}
                </CommandItem>
              ))}
          </CommandGroup>
        )}
        <CommandGroup heading="Lists">
          {lists.map((d) => (
            <CommandItem key={d.name} value={`list ${d.name}`} onSelect={() => go(() => navigate({ to: "/app/$doctype", params: { doctype: d.name } }))}>
              <List /> {d.name}
            </CommandItem>
          ))}
        </CommandGroup>
        <CommandGroup heading="New">
          {lists.map((d) => (
            <CommandItem key={d.name} value={`new ${d.name}`} onSelect={() => go(() => navigate({ to: "/app/$doctype/$name", params: { doctype: d.name, name: "new" } }))}>
              <FilePlus2 /> New {d.name}
            </CommandItem>
          ))}
        </CommandGroup>
        <CommandGroup heading="Tools">
          <CommandItem value="report builder" onSelect={() => go(() => navigate({ to: "/app/report-builder" }))}>
            <Table2 /> Report Builder
          </CommandItem>
          <CommandItem value="app builder conversations assistant history" onSelect={() => go(() => navigate({ to: "/app/builder/{-$session}", params: { session: undefined } }))}>
            <Sparkles /> App builder
          </CommandItem>
          {isSystemManager(roles, user) && (
            <>
              <CommandItem value="new doctype builder" onSelect={() => go(() => navigate({ to: "/app/DocType/new" }))}>
                <Wrench /> New DocType
              </CommandItem>
              <CommandItem value="role permission manager" onSelect={() => go(() => navigate({ to: "/app/role-permission-manager" }))}>
                <Lock /> Role Permission Manager
              </CommandItem>
              <CommandItem value="plugins" onSelect={() => go(() => navigate({ to: "/app/plugins" }))}>
                <Puzzle /> Plugins
              </CommandItem>
              <CommandItem value="plugin studio" onSelect={() => go(() => navigate({ to: "/app/studio" }))}>
                <FlaskConical /> Plugin Studio
              </CommandItem>
            </>
          )}
        </CommandGroup>
      </CommandList>
    </CommandDialog>
  );
}
