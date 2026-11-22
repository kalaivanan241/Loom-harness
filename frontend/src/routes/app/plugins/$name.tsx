import { createFileRoute } from "@tanstack/react-router";
import { PluginPage } from "@/features/plugins/plugin-page";

export const Route = createFileRoute("/app/plugins/$name")({
  component: function PluginRoute() {
    const { name } = Route.useParams();
    return <PluginPage key={name} name={name} />;
  },
});
