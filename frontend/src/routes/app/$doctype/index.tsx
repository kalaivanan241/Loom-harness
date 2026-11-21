import { createFileRoute } from "@tanstack/react-router";
import { Spinner } from "@/components/shell/spinner";
import { DocList } from "@/features/list/doc-list";
import { listSearchSchema } from "@/features/list/search";
import { AppWorkspace, useAppByName } from "@/features/workspace/app-workspace";
import { PluginPage, usePluginPage } from "@/features/workspace/plugin-page";

export const Route = createFileRoute("/app/$doctype/")({
  validateSearch: listSearchSchema,
  component: DoctypeOrApp,
});

/** `/app/:name` is an app's workspace, a plugin page or a DocType list. */
function DoctypeOrApp() {
  const { doctype } = Route.useParams();
  const search = Route.useSearch();
  const navigate = Route.useNavigate();
  const { isPending, app } = useAppByName(doctype);
  const plugin = usePluginPage(`/app/${doctype}`);
  if (isPending || plugin.isPending) return <Spinner className="h-64" />;
  if (app) return <AppWorkspace app={app} />;
  if (plugin.page) return <PluginPage page={plugin.page} />;
  return <DocList doctype={doctype} search={search} onSearchChange={(next) => void navigate({ search: next, replace: true })} />;
}
