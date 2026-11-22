import { createFileRoute } from "@tanstack/react-router";
import { PluginList } from "@/features/plugins/plugin-list";

export const Route = createFileRoute("/app/plugins/")({
  component: PluginList,
});
