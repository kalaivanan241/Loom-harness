import { createFileRoute } from "@tanstack/react-router";
import { AppsGrid } from "@/features/workspace/apps-grid";

export const Route = createFileRoute("/app/")({
  component: AppsGrid,
});
