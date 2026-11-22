import { createFileRoute } from "@tanstack/react-router";
import { PluginUiPage } from "@/features/plugins/plugin-ui-page";

export const Route = createFileRoute("/app/p/$namespace/$")({
  component: function PluginUiRoute() {
    const { namespace, _splat } = Route.useParams();
    return <PluginUiPage namespace={namespace} path={_splat ?? ""} />;
  },
});
