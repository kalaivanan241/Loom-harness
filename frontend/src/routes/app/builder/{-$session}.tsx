import { createFileRoute } from "@tanstack/react-router";
import { BuilderPage } from "@/features/assistant/builder-page";

// One route for the list and a conversation, so starting a conversation
// here doesn't remount the page while its first reply streams in.
export const Route = createFileRoute("/app/builder/{-$session}")({
  component: function BuilderRoute() {
    const { session } = Route.useParams();
    return <BuilderPage session={session ?? null} />;
  },
});
