import { createFileRoute } from "@tanstack/react-router";
import { Workbench } from "@/features/studio/workbench";

export const Route = createFileRoute("/app/studio/$session")({
  component: function StudioRoute() {
    const { session } = Route.useParams();
    return <Workbench key={session} session={session} />;
  },
});
